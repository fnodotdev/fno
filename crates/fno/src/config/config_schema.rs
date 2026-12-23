//! `fno doctor schema`: every config artifact, rendered from the committed
//! schema table. `fno config setup plan` (setup_cmds) prints its wizard plan
//! through [`wizard_plan`].
//!
//! `config_schema.json` is hand-edited source (the pydantic `schema_gen`
//! generator and its drift gate are gone with the config family; the
//! fields.json agreement test in config_cli/model holds the two tables
//! together). This module only renders: the JSON Schema, the Markdown
//! reference, the example TOML, and the wizard plan, byte for byte as the
//! Python generators printed them.

use crate::process_admission::{OutputBounded, LOCAL_SECS};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const TABLE: &str = include_str!("../../config_schema.json");

/// Claim `doctor schema ...` lexically, before clap. Every other argv
/// forwards untouched.
pub fn classify(args: &[OsString]) -> Option<Vec<String>> {
    let words: Vec<&str> = args.iter().filter_map(|a| a.to_str()).collect();
    if words.len() != args.len() {
        return None;
    }
    match words.as_slice() {
        ["doctor", "schema", rest @ ..] => Some(rest.iter().map(|w| w.to_string()).collect()),
        _ => None,
    }
}

/// The wizard question plan as `json.dumps(..., indent=2)` printed it: the
/// `always` tier, or every asked field with `advanced`.
pub fn wizard_plan(advanced: bool) -> String {
    let plan = wizard_fields(&table(), |tier| advanced || tier == "always");
    py_dumps(&plan, Some(2), false)
}

/// One leaf row of the committed table.
struct Leaf<'a> {
    path: &'a str,
    type_str: &'a str,
    default: &'a Value,
    wizard: &'a str,
    question: &'a str,
    default_source: &'a str,
    doc: &'a str,
}

pub(crate) fn schema_table() -> Value {
    table()
}

fn table() -> Value {
    serde_json::from_str(TABLE).expect("config_schema.json is generated valid JSON")
}

fn leaves(table: &Value) -> Vec<Leaf<'_>> {
    table["leaves"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .map(|row| Leaf {
                    path: row["path"].as_str().unwrap_or(""),
                    type_str: row["type"].as_str().unwrap_or(""),
                    default: &row["default"],
                    wizard: row["wizard"].as_str().unwrap_or("never"),
                    question: row["question"].as_str().unwrap_or(""),
                    default_source: row["default_source"].as_str().unwrap_or(""),
                    doc: row["doc"].as_str().unwrap_or(""),
                })
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Python json.dumps, byte for byte
// ---------------------------------------------------------------------------

/// A JSON string as `json.dumps` writes it under its default
/// `ensure_ascii=True`: serde's escapes for ASCII, `\uXXXX` (surrogate pairs
/// above the BMP) for the rest, and DEL escaped as Python escapes it.
fn py_str(s: &str) -> String {
    let compact = serde_json::to_string(s).unwrap_or_default();
    let mut out = String::with_capacity(compact.len());
    for c in compact.chars() {
        match c {
            '\u{7f}' => out.push_str("\\u007f"),
            c if (c as u32) < 0x80 => out.push(c),
            c if (c as u32) <= 0xFFFF => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => {
                let cp = c as u32 - 0x10000;
                let _ = write!(
                    out,
                    "\\u{:04x}\\u{:04x}",
                    0xD800 + (cp >> 10),
                    0xDC00 + (cp & 0x3FF)
                );
            }
        }
    }
    out
}

/// `json.dumps(v, indent=indent, sort_keys=sort)` with Python's separators:
/// `", "` and `": "` inline, `","` and `": "` once an indent is set.
pub(crate) fn py_dumps(v: &Value, indent: Option<usize>, sort: bool) -> String {
    let mut out = String::new();
    dump(v, indent, sort, 0, &mut out);
    out
}

fn dump(v: &Value, indent: Option<usize>, sort: bool, level: usize, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&n.to_string()),
        Value::String(s) => out.push_str(&py_str(s)),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                separate(i, indent, level + 1, out);
                dump(item, indent, sort, level + 1, out);
            }
            close(indent, level, out);
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            let mut keys: Vec<&String> = map.keys().collect();
            if sort {
                keys.sort();
            }
            out.push('{');
            for (i, key) in keys.iter().enumerate() {
                separate(i, indent, level + 1, out);
                out.push_str(&py_str(key));
                out.push_str(": ");
                dump(&map[key.as_str()], indent, sort, level + 1, out);
            }
            close(indent, level, out);
            out.push('}');
        }
    }
}

fn separate(i: usize, indent: Option<usize>, level: usize, out: &mut String) {
    match indent {
        Some(width) => {
            if i > 0 {
                out.push(',');
            }
            out.push('\n');
            out.push_str(&" ".repeat(width * level));
        }
        None => {
            if i > 0 {
                out.push_str(", ");
            }
        }
    }
}

fn close(indent: Option<usize>, level: usize, out: &mut String) {
    if let Some(width) = indent {
        out.push('\n');
        out.push_str(&" ".repeat(width * level));
    }
}

// ---------------------------------------------------------------------------
// Renderers
// ---------------------------------------------------------------------------

fn render_json_schema(table: &Value) -> String {
    py_dumps(&table["json_schema"], Some(2), true)
}

fn wizard_fields(table: &Value, include: impl Fn(&str) -> bool) -> Value {
    let fields: Vec<Value> = leaves(table)
        .into_iter()
        .filter(|leaf| leaf.wizard != "never" && include(leaf.wizard))
        .map(|leaf| {
            let mut row = Map::new();
            row.insert("path".into(), Value::from(leaf.path));
            row.insert("type".into(), Value::from(leaf.type_str));
            row.insert("default".into(), leaf.default.clone());
            row.insert("tier".into(), Value::from(leaf.wizard));
            row.insert("question".into(), Value::from(leaf.question));
            row.insert("default_source".into(), Value::from(leaf.default_source));
            row.insert("doc".into(), Value::from(leaf.doc));
            Value::Object(row)
        })
        .collect();
    let mut doc = Map::new();
    doc.insert("fields".into(), Value::Array(fields));
    Value::Object(doc)
}

/// A default as the Markdown reference shows it.
fn fmt_default(v: &Value) -> String {
    match v {
        Value::Null => "_(none)_".to_string(),
        Value::Bool(b) => format!("`{b}`"),
        Value::Array(_) | Value::Object(_) => format!("`{}`", py_dumps(v, None, false)),
        Value::Number(n) => format!("`{n}`"),
        Value::String(s) => format!("`{s}`"),
    }
}

/// A literal `|` in a cell splits one row into extra columns.
fn cell(text: &str) -> String {
    text.replace('|', "\\|")
}

fn render_markdown(table: &Value) -> String {
    let mut lines: Vec<String> = vec![
        "# Configuration reference".into(),
        String::new(),
        "> Generated by `fno config schema --markdown` from the hand-owned schema tables (`crates/fno/src/config/config_cli/model/fields.json` + `crates/fno/config_schema.json`). Do not edit by hand; edit the tables and keep the table-agreement test green.".into(),
        String::new(),
        "Keys live in a flat `config.toml` (`.fno/config.toml` project-local, `~/.fno/config.toml` global). A dotted key like `branch.prefix` is `prefix` under `[branch]`. For a copy-paste template with every key at its default, see [config.example.toml](config.example.toml); read or set individual keys with `fno config get <key>` / `fno config set <key> <value>`.".into(),
        String::new(),
        "| Key | Type | Default | Wizard | Description |".into(),
        "|-----|------|---------|--------|-------------|".into(),
    ];
    for leaf in leaves(table) {
        lines.push(format!(
            "| `{}` | {} | {} | {} | {} |",
            leaf.path,
            cell(leaf.type_str),
            cell(&fmt_default(leaf.default)),
            cell(leaf.wizard),
            cell(leaf.doc)
        ));
    }
    lines.push(String::new());
    lines.join("\n")
}

/// A default as a TOML value. TOML has no null, so a `None` field inside an
/// inline table is dropped; the callers emit a top-level `None` commented out.
fn toml_value(v: &Value) -> String {
    match v {
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => py_str(s),
        Value::Object(map) => {
            let parts: Vec<String> = map
                .iter()
                .filter(|(_, item)| !item.is_null())
                .map(|(key, item)| {
                    let bare = !key.is_empty()
                        && key
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                    let key = if bare { key.clone() } else { py_str(key) };
                    format!("{key} = {}", toml_value(item))
                })
                .collect();
            if parts.is_empty() {
                "{}".to_string()
            } else {
                format!("{{ {} }}", parts.join(", "))
            }
        }
        Value::Array(_) | Value::Null => py_dumps(v, None, false),
    }
}

/// One table in the emit tree: direct leaves first, then child tables, in
/// first-seen order. TOML needs a table's keys before its sub-table headers,
/// and the model yields some top-level scalars after nested blocks.
#[derive(Default)]
struct Node<'a> {
    leaves: Vec<&'a Leaf<'a>>,
    tables: Vec<(String, Node<'a>)>,
}

impl<'a> Node<'a> {
    fn child(&mut self, seg: &str) -> &mut Node<'a> {
        let at = match self.tables.iter().position(|(name, _)| name == seg) {
            Some(at) => at,
            None => {
                self.tables.push((seg.to_string(), Node::default()));
                self.tables.len() - 1
            }
        };
        &mut self.tables[at].1
    }
}

fn emit(node: &Node<'_>, prefix: &mut Vec<String>, lines: &mut Vec<String>) {
    if !prefix.is_empty() && !node.leaves.is_empty() {
        lines.push(String::new());
        lines.push(format!("[{}]", prefix.join(".")));
    }
    for leaf in &node.leaves {
        if !leaf.doc.is_empty() {
            lines.push(format!(
                "# {}",
                leaf.doc.split_whitespace().collect::<Vec<_>>().join(" ")
            ));
        }
        let key = leaf.path.rsplit('.').next().unwrap_or(leaf.path);
        if leaf.default.is_null() {
            lines.push(format!("# {key} = <unset>   # optional; no default"));
        } else {
            lines.push(format!("{key} = {}", toml_value(leaf.default)));
        }
    }
    for (seg, child) in &node.tables {
        prefix.push(seg.clone());
        emit(child, prefix, lines);
        prefix.pop();
    }
}

fn render_example_toml(table: &Value) -> String {
    let rows = leaves(table);
    let mut root = Node::default();
    for leaf in &rows {
        let segs: Vec<&str> = leaf.path.split('.').collect();
        let mut node = &mut root;
        for seg in &segs[..segs.len() - 1] {
            node = node.child(seg);
        }
        node.leaves.push(leaf);
    }
    let mut lines: Vec<String> = [
        "# footnote config reference (config.example.toml)",
        "#",
        "# Generated by `fno config schema --toml` from the hand-owned schema tables",
        "# (fields.json + config_schema.json). Do not edit by hand; edit the tables",
        "# and keep the table-agreement test green.",
        "#",
        "# Every key is shown set to its DEFAULT. Copy the keys you want to change",
        "# into .fno/config.toml (project-local) or ~/.fno/config.toml (global);",
        "# anything you omit falls back to these defaults. config.toml is flat:",
        "# top-level scalars and [blocks], no wrapper. Optional keys with no",
        "# default are shown commented out (TOML has no null).",
        "#",
        "# For opinionated starters (recommended values, safe opt-ins on), see",
        "# docs/config.global.example.toml and docs/config.local.example.toml.",
        "",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    emit(&root, &mut Vec::new(), &mut lines);
    lines.push(String::new());
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------------

const SCHEMA_USAGE: &str = "Usage: fno doctor schema [OPTIONS]

  Generate config artifacts from the model + registry.

  Exactly one of --json-schema / --markdown / --wizard-plan / --toml selects
  the output; --markdown is the default. --write regenerates the committed
  file atomically; --check compares it against the committed file and exits 2
  on drift.

Options:
  --json-schema  Emit the model's JSON Schema.
  --markdown     Emit the COMPLETE settings reference as Markdown.
  --wizard-plan  Emit the wizard-asked fields as JSON.
  --toml         Emit a commented example config.toml (every key at its default).
  --write        With --markdown/--toml: regenerate the committed reference file.
  --check        With --markdown/--toml: exit non-zero if the committed file differs.
  --help         Show this message and exit.
";

fn usage_error(usage: &str, message: &str) -> i32 {
    let first = usage.lines().next().unwrap_or("");
    eprintln!(
        "{first}\nTry '{} --help' for help.\n\nError: {message}",
        first
            .trim_start_matches("Usage: ")
            .trim_end_matches(" [OPTIONS]")
    );
    2
}

/// The schema table is baked into the binary at build time, so a checkout
/// whose source file differs from it would be rendered from the revision this
/// binary was built from. Every copy this command writes would then carry the
/// wrong bytes and look correct. Refuse and name the rebuild instead.
///
/// A path with no schema file is not a checkout, so it gets no verdict: the
/// installed binary running outside the source tree keeps rendering its own
/// table exactly as before.
fn embedded_schema_is_stale(root: &Path) -> Option<PathBuf> {
    let source = root.join("crates/fno/config_schema.json");
    let on_disk = std::fs::read_to_string(&source).ok()?;
    // A checkout materialized with the other line-ending convention holds the
    // same schema, so the question is whether the text differs, not the bytes.
    let differs = on_disk.replace("\r\n", "\n") != TABLE.replace("\r\n", "\n");
    differs.then_some(source)
}

/// Git toplevel of the cwd (the repo the docs belong to), else the cwd.
fn repo_root() -> PathBuf {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output_bounded(LOCAL_SECS);
    if let Ok(out) = out {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && !text.is_empty() {
            return PathBuf::from(text);
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Temp file in the same dir, then rename, so a failed write never
/// truncates the committed file.
fn write_atomic(target: &Path, text: &str) -> std::io::Result<()> {
    let parent = target.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("out");
    let tmp = parent.join(format!(".{name}.{}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, target).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

pub fn run(rest: &[String]) -> i32 {
    let (mut json_schema, mut markdown, mut wizard, mut toml, mut write, mut check) =
        (false, false, false, false, false, false);
    for arg in rest {
        match arg.as_str() {
            "--json-schema" => json_schema = true,
            "--markdown" => markdown = true,
            "--wizard-plan" => wizard = true,
            "--toml" => toml = true,
            "--write" => write = true,
            "--check" => check = true,
            "--help" | "-h" => {
                print!("{SCHEMA_USAGE}");
                return 0;
            }
            other => return usage_error(SCHEMA_USAGE, &format!("No such option: {other}")),
        }
    }
    if [json_schema, markdown, wizard, toml]
        .iter()
        .filter(|b| **b)
        .count()
        > 1
    {
        eprintln!("error: pick at most one of --json-schema / --markdown / --wizard-plan / --toml");
        return 2;
    }
    let root = repo_root();
    if let Some(source) = embedded_schema_is_stale(&root) {
        eprintln!(
            "error: {} differs from the schema compiled into this fno build, so this run would render the revision the binary was built from. Rebuild, then run it from that build: cd crates/fno && cargo build --bin fno",
            source.display()
        );
        return 2;
    }
    let table = table();
    if json_schema {
        println!("{}", render_json_schema(&table));
        return 0;
    }
    if wizard {
        println!(
            "{}",
            py_dumps(&wizard_fields(&table, |_| true), Some(2), false)
        );
        return 0;
    }
    let (rendered, targets, regen) = if toml {
        (
            render_example_toml(&table),
            // The front door embeds the crate-local copy: cargo publish packs
            // only the crate, so the docs/ copy cannot be include_str!'d.
            vec![
                root.join("docs/config.example.toml"),
                root.join("crates/fno/config.example.toml"),
            ],
            "fno doctor schema --toml --write",
        )
    } else {
        (
            render_markdown(&table),
            vec![root.join("docs/configuration-guide.md")],
            "fno doctor schema --markdown --write",
        )
    };
    if check {
        for target in &targets {
            if std::fs::read_to_string(target).ok().as_deref() != Some(rendered.as_str()) {
                eprintln!("error: {} is stale; run `{regen}`", target.display());
                return 2;
            }
        }
        println!("{} is up to date", targets[0].display());
        return 0;
    }
    if write {
        for target in &targets {
            if let Err(e) = write_atomic(target, &rendered) {
                eprintln!("error: could not write {}: {e}", target.display());
                return 1;
            }
            println!("wrote {}", target.display());
        }
        return 0;
    }
    println!("{rendered}");
    0
}

// ---------------------------------------------------------------------------
// Setting specs: the edit-mode reading the mux Config tab walks
// ---------------------------------------------------------------------------

/// How a setting answers Enter, spelled by the leaf's `edit` field. `Locked`
/// is never stored on a leaf: it is computed per row from the config ladder
/// (a decider that outranks the mux's write target).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditMode {
    Toggle,
    Cycle,
    Page,
    Editor,
}

/// One choice on a cycle row or a choice page. An empty `value` is the unset
/// pseudo-choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SchemaChoice {
    pub(crate) value: String,
    pub(crate) doc: String,
}

/// One row of the committed schema table, read the way the Config tab walks
/// it: the key, how Enter treats it, its choices, doc and default.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SettingSpec {
    pub(crate) key: String,
    pub(crate) edit: EditMode,
    pub(crate) choices: Vec<SchemaChoice>,
    pub(crate) doc: String,
    /// What the setting is, in words: the Config tab's row label.
    pub(crate) label: String,
    pub(crate) default: Value,
}

/// One leaf row as the committed JSON holds it, parsed at the boundary
/// (R1): the walk never indexes by string key.
#[derive(Deserialize)]
struct SchemaLeaf {
    path: String,
    edit: Option<String>,
    #[serde(default)]
    choices: Vec<SchemaChoiceJson>,
    #[serde(default)]
    doc: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    default: Value,
}

#[derive(Deserialize)]
struct SchemaChoiceJson {
    value: String,
    doc: String,
}

#[derive(Deserialize)]
struct SchemaLeafTable {
    #[serde(default)]
    leaves: Vec<SchemaLeaf>,
}

/// The committed table walked as setting specs. Panics naming the key when a
/// leaf carries no `edit` or an unknown word: the committed table is compiled
/// in, so a bad leaf is a build-tree bug the schema test holds shut.
pub(crate) fn setting_specs() -> Vec<SettingSpec> {
    let table: SchemaLeafTable =
        serde_json::from_str(TABLE).expect("config_schema.json parses into the typed leaf table");
    table
        .leaves
        .into_iter()
        .map(|row| {
            let key = row.path;
            let edit = match row.edit.as_deref() {
                Some("toggle") => EditMode::Toggle,
                Some("cycle") => EditMode::Cycle,
                Some("page") => EditMode::Page,
                Some("editor") => EditMode::Editor,
                other => panic!("config_schema.json leaf {key}: bad edit {other:?}"),
            };
            SettingSpec {
                key,
                edit,
                choices: row
                    .choices
                    .into_iter()
                    .map(|c| SchemaChoice {
                        value: c.value,
                        doc: c.doc,
                    })
                    .collect(),
                doc: row.doc,
                label: row.label,
                default: row.default,
            }
        })
        .collect()
}

#[cfg(test)]
mod setting_spec_tests {
    use super::*;

    /// AC1: every leaf declares an edit mode, and every cycle/page leaf
    /// carries at least two choices. A leaf with no `edit` or an unknown
    /// word makes this fail naming the key (AC2), through
    /// [`setting_specs`]'s panic.
    #[test]
    fn every_leaf_declares_an_edit_mode_and_choices_where_they_edit() {
        let specs = setting_specs();
        for key in [
            "fnod.url",
            "fnod.timeout_ms",
            "fnod.questions",
            "fnod.judge.tags_file",
        ] {
            assert!(specs.iter().any(|spec| spec.key == key), "missing {key}");
        }
        for spec in &specs {
            // The Config tab paints this label; a leaf with none would fall
            // back to its key title-cased, the shape the user turned down.
            assert!(!spec.label.is_empty(), "{} needs a label", spec.key);
            if matches!(spec.edit, EditMode::Cycle | EditMode::Page) {
                assert!(
                    spec.choices.len() >= 2,
                    "{} needs at least two choices",
                    spec.key
                );
            }
        }
        let toggle = specs.iter().find(|s| s.key == "mux.hover_focus");
        assert_eq!(
            toggle.map(|s| s.edit),
            Some(EditMode::Toggle),
            "the control row stays a toggle"
        );
        let policy = specs
            .iter()
            .find(|s| s.key == "mux.restore.policy")
            .expect("the policy page");
        assert_eq!(policy.choices.len(), 4, "hold, idle, resume, unset");
    }
}

#[cfg(test)]
mod embedded_staleness_tests {
    use super::*;

    static COUNTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    /// A directory laid out as a checkout, holding `body` at the schema path.
    /// `None` leaves the file absent.
    fn checkout(body: Option<&str>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "fno-schema-stale-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let source = dir.join("crates/fno/config_schema.json");
        std::fs::create_dir_all(source.parent().expect("the crate dir")).unwrap();
        if let Some(body) = body {
            std::fs::write(&source, body).unwrap();
        }
        dir
    }

    #[test]
    fn a_checkout_whose_schema_differs_from_the_build_is_refused() {
        // The table is baked in at build time, so a checkout holding different
        // bytes would render the revision this binary was built from and write
        // those bytes over the copy. Refuse instead.
        let dir = checkout(Some("{\"json_schema\":{}}\n"));
        let hit = embedded_schema_is_stale(&dir).expect("a differing schema refuses");
        assert!(hit.ends_with("crates/fno/config_schema.json"), "{hit:?}");
        let _ = std::fs::remove_dir_all(&dir);

        // The bytes this build carries: nothing to refuse.
        let dir = checkout(Some(TABLE));
        assert!(embedded_schema_is_stale(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);

        // The same schema under the other line-ending convention. A checkout
        // materialized that way holds the same table, so it must not refuse.
        let crlf = TABLE.replace('\n', "\r\n");
        let dir = checkout(Some(&crlf));
        assert!(embedded_schema_is_stale(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);

        // Not a checkout: no source file, so no verdict either way.
        let dir = checkout(None);
        assert!(embedded_schema_is_stale(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
