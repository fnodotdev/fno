//! Every config key a Rust reader looks up must exist in
//! `crates/fno/config_schema.json`.
//!
//! `config_lookup`, `config_lookup_global`, `config_string`, `config_bool`,
//! `config_value_deep` and `config_table_merged` read raw TOML with no schema
//! check when given a `&["a", "b"]` key array.
//! The readers' own tests write temp TOML directly, so none of them ever ran
//! `fno config set`. A key the schema lacks reads fine in a test and
//! is refused (or warned as unknown) in the real CLI. This gate scans the
//! crate sources for literal key paths and fails when one has no leaf.
//!
//! A segment that names a parameter of the enclosing `fn` or of a
//! `let name = |..|` closure reads the string literals the same file passes
//! in that position, so a `config_text("name")` wrapper is checked as
//! `fleet.name`. Any other non-literal segment (a loop variable, a `format!`,
//! a wrapper no caller passes a literal) matches any schema segment. A path
//! below a `dict[...]` leaf matches that leaf. A path shorter than a leaf (a
//! section read) matches any leaf under it.
//!
//! `config_reader_schema_debt.txt` lists the paths kept out of the schema on
//! purpose, each under its reason. A new miss fails, and a listed path the
//! schema now covers fails until it is deleted from the list.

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
    doc.get("leaves")
        .and_then(serde_json::Value::as_array)
        .expect("schema carries a leaves array")
        .iter()
        .map(|leaf| {
            let ty = leaf.get("type").and_then(|t| t.as_str()).unwrap_or("");
            Leaf {
                path: leaf
                    .get("path")
                    .and_then(|p| p.as_str())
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
        let agree = leaf.path.iter().zip(path).all(|(a, b)| a == b || b == "*");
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

fn literal(seg: &str) -> Option<String> {
    seg.strip_prefix('"')?.strip_suffix('"').map(str::to_string)
}

fn is_ident(seg: &str) -> bool {
    seg.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && seg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The string literals the file passes as `var` to the nearest `fn` or
/// `let name = |..|` closure that opens before `at`. Empty when `var` is not
/// one of its parameters or no caller passes a literal.
fn wrapper_literals(binder: &Regex, src: &str, at: usize, var: &str) -> Vec<String> {
    let Some(bind) = src
        .get(..at)
        .and_then(|head| binder.captures_iter(head).last())
    else {
        return Vec::new();
    };
    let (name, params) = match (bind.get(1), bind.get(2), bind.get(3)) {
        (Some(name), _, _) => {
            let open = bind.get(0).map_or(0, |whole| whole.end() - 1);
            (name.as_str(), balanced(src, open).unwrap_or(""))
        }
        (None, Some(name), Some(params)) => (name.as_str(), params.as_str()),
        _ => return Vec::new(),
    };
    let Some(pos) = split_top_level(params)
        .iter()
        .position(|param| param.split(':').next().map(str::trim) == Some(var))
    else {
        return Vec::new();
    };
    let call = Regex::new(&format!(r"\b{}\s*\(", regex::escape(name))).unwrap();
    call.find_iter(src)
        .filter(|hit| {
            !src.get(..hit.start())
                .unwrap_or("")
                .trim_end()
                .ends_with("fn")
        })
        .filter_map(|hit| balanced(src, hit.end() - 1))
        .filter_map(|args| split_top_level(args).get(pos).and_then(|arg| literal(arg)))
        .collect()
}

/// Every dotted path one `&[..]` key array reads: one segment list per
/// literal a wrapper parameter resolves to, `*` where none does.
fn key_paths(binder: &Regex, src: &str, at: usize, keys: &str) -> Vec<String> {
    let options: Vec<Vec<String>> = split_top_level(keys)
        .into_iter()
        .map(|seg| {
            let bound = match literal(seg) {
                Some(lit) => vec![lit],
                None if is_ident(seg) => wrapper_literals(binder, src, at, seg),
                None => Vec::new(),
            };
            if bound.is_empty() {
                vec!["*".to_string()]
            } else {
                bound
            }
        })
        .collect();
    if options.iter().flatten().all(|seg| seg == "*") {
        return Vec::new();
    }
    let mut paths: Vec<Vec<String>> = vec![Vec::new()];
    for opts in &options {
        paths = paths
            .iter()
            .flat_map(|head| {
                opts.iter().map(move |seg| {
                    let mut path = head.clone();
                    path.push(seg.clone());
                    path
                })
            })
            .collect();
    }
    paths.into_iter().map(|path| path.join(".")).collect()
}

fn scanned_paths(root: &Path) -> (usize, BTreeSet<String>) {
    let call =
        Regex::new(r"config_(?:lookup(?:_global)?|string|bool|value_deep|table_merged)\s*\(")
            .unwrap();
    let binder =
        Regex::new(r"\bfn\s+(\w+)\s*(?:<[^>]*>)?\s*\(|\blet\s+(\w+)\s*=\s*(?:move\s+)?\|([^|]*)\|")
            .unwrap();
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
            let read = key_paths(&binder, src, hit.start(), keys);
            if read.is_empty() {
                continue;
            }
            sites += 1;
            paths.extend(read);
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

#[test]
fn a_wrapper_parameter_reads_the_literals_its_callers_pass() {
    let src = r#"
fn config_text(key: &str) -> Option<String> {
    config_lookup_global(&["fleet", key])
}
fn row() { config_text("name"); config_text("role"); }
"#;
    let binder =
        Regex::new(r"\bfn\s+(\w+)\s*(?:<[^>]*>)?\s*\(|\blet\s+(\w+)\s*=\s*(?:move\s+)?\|([^|]*)\|")
            .unwrap();
    let at = src
        .find("config_lookup_global")
        .expect("fixture has the read");
    assert_eq!(
        key_paths(&binder, src, at, r#""fleet", key"#),
        vec!["fleet.name".to_string(), "fleet.role".to_string()]
    );
}
