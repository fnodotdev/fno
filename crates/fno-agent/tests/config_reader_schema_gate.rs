//! Every config key a Rust reader looks up must exist in
//! `crates/fno/config_schema.json`.
//!
//! `config_lookup`, `config_lookup_global`, `config_string` and `config_bool`
//! read raw TOML with no schema check when given a `&["a", "b"]` key array, and the readers' own tests write temp TOML directly, so none of them
//! ever ran `fno config set`. A key the schema lacks reads fine in a test and
//! is refused (or warned as unknown) in the real CLI. This gate scans the
//! crate sources for literal key paths and fails when one has no leaf.
//!
//! A path segment that is not a string literal (a loop variable, a `format!`)
//! matches any schema segment. A path below a `dict[...]` leaf matches that
//! leaf. A path shorter than a leaf (a section read) matches any leaf under it.
//!
//! `config_reader_schema_debt.txt` lists the paths that were already missing
//! when the gate landed. It only shrinks: a new miss fails, and a listed path
//! the schema now covers fails until it is deleted from the list.

use regex::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repo root resolves")
}

struct Leaf {
    path: Vec<String>,
    is_dict: bool,
}

fn schema_leaves(root: &Path) -> Vec<Leaf> {
    let raw = std::fs::read_to_string(root.join("crates/fno/config_schema.json"))
        .expect("config_schema.json reads");
    let doc: serde_json::Value = serde_json::from_str(&raw).expect("config_schema.json parses");
    doc["leaves"]
        .as_array()
        .expect("schema carries a leaves array")
        .iter()
        .map(|leaf| {
            let ty = leaf["type"].as_str().unwrap_or("");
            Leaf {
                path: leaf["path"]
                    .as_str()
                    .expect("leaf has a path")
                    .split('.')
                    .map(str::to_string)
                    .collect(),
                is_dict: ty.contains("dict[") && !ty.starts_with("list["),
            }
        })
        .collect()
}

fn covered(leaves: &[Leaf], path: &[String]) -> bool {
    leaves.iter().any(|leaf| {
        let shared = leaf.path.len().min(path.len());
        let agree = leaf.path[..shared]
            .iter()
            .zip(&path[..shared])
            .all(|(a, b)| a == b || b == "*");
        agree && (path.len() <= leaf.path.len() || leaf.is_dict)
    })
}

fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if name != "tests" && name != "target" {
                rust_sources(&path, out);
            }
        } else if name.ends_with(".rs") && name != "tests.rs" && !name.ends_with("_tests.rs") {
            out.push(path);
        }
    }
}

/// The text between the bracket at `open` and its match, bracket included on
/// neither side. `open` indexes an opening `(` or `[`.
fn balanced(src: &str, open: usize) -> Option<&str> {
    let mut depth = 0usize;
    for (offset, ch) in src[open..].char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&src[open + 1..open + offset]);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level(list: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0i32, 0usize);
    for (i, ch) in list.char_indices() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&list[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&list[start..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect()
}

fn scanned_paths(root: &Path) -> (usize, BTreeSet<String>) {
    let call = Regex::new(r"config_(?:lookup(?:_global)?|string|bool)\s*\(").unwrap();
    let mut files = Vec::new();
    for krate in std::fs::read_dir(root.join("crates"))
        .expect("crates dir reads")
        .flatten()
    {
        rust_sources(&krate.path().join("src"), &mut files);
    }
    let (mut sites, mut paths) = (0, BTreeSet::new());
    for file in files {
        let Ok(full) = std::fs::read_to_string(&file) else {
            continue;
        };
        let src = full
            .find("#[cfg(test)]")
            .map_or(&full[..], |at| &full[..at]);
        for hit in call.find_iter(src) {
            if src[..hit.start()].trim_end().ends_with("fn") {
                continue;
            }
            let Some(args) = balanced(src, hit.end() - 1) else {
                continue;
            };
            let Some(slice_at) = args.find("&[") else {
                continue;
            };
            let Some(keys) = balanced(args, slice_at + 1) else {
                continue;
            };
            let segments: Vec<String> = split_top_level(keys)
                .into_iter()
                .map(
                    |seg| match seg.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                        Some(lit) => lit.to_string(),
                        None => "*".to_string(),
                    },
                )
                .collect();
            if segments.iter().all(|s| s == "*") {
                continue;
            }
            sites += 1;
            paths.insert(segments.join("."));
        }
    }
    (sites, paths)
}

fn debt(root: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(root.join("crates/fno-agent/tests/config_reader_schema_debt.txt"))
        .expect("debt list reads")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(str::to_string)
        .collect()
}

#[test]
fn every_literal_reader_key_exists_in_the_schema() {
    let root = repo();
    let leaves = schema_leaves(&root);
    let (sites, paths) = scanned_paths(&root);
    assert!(
        sites >= 50,
        "the scan found only {sites} lookup sites; the pattern no longer matches the readers"
    );
    let missing: BTreeSet<String> = paths
        .into_iter()
        .filter(|p| {
            !covered(
                &leaves,
                &p.split('.').map(str::to_string).collect::<Vec<_>>(),
            )
        })
        .collect();
    let owed = debt(&root);
    let fresh: Vec<_> = missing.difference(&owed).collect();
    assert!(
        fresh.is_empty(),
        "a Rust reader looks up config keys that crates/fno/config_schema.json lacks: {fresh:?}. \
         Add each key to config_schema.json and fields.json, so `fno config set` accepts it."
    );
    let stale: Vec<_> = owed.difference(&missing).collect();
    assert!(
        stale.is_empty(),
        "config_reader_schema_debt.txt lists keys the schema now covers: {stale:?}. Delete those lines."
    );
}
