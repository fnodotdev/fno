//! `surface-check`: the plan `surface:` block gate (scripts/validate-plan.sh
//! step 2b-bis gate), ported from the Python heredoc that used to live in
//! `scripts/validate-plan.sh`, plus the cross-language symbol walk the heredoc
//! never had.
//!
//! Law d-b6cc1a2a moves behavior between `cli/src/fno` and the `crates/` tree,
//! so a sweep that names one tree's paths misses the twin in the other. The
//! walk greps each changed answerer's symbol at the merge-base tree and
//! refuses a reader in another language tree that no answerer names.
//!
//! Direct dispatch, daemon-free: `scripts/validate-plan.sh` shells HERE and
//! reads the tab-separated line protocol. Exit 0 always; the lines carry the
//! verdict:
//!
//! ```text
//! E  error
//! W  warning the caller graduates (quick / pre-gate date)
//! X  refusal the caller graduates (quick / pre-gate date)
//! O  receipt
//! U  the block could not be checked
//! ```
//!
//! The shape half is a line-for-line port of the old `surface_prog` heredoc,
//! messages byte-for-byte (the AC10 tests grep them); values render the way
//! Python `%s` renders them (`None`, `True`, raw strings) so a message quoted
//! in a test or review survives the port unchanged.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::Command;

const USAGE: &str = "usage: fno-agent surface-check <plan.md> [--repo <dir>] [--base <ref>]\n";

const DISPOSITIONS: [&str; 4] = [
    "dual-logic",
    "shared-vocabulary",
    "generated-artifact",
    "out-of-scope",
];
const CHANGED: [&str; 2] = ["dual-logic", "shared-vocabulary"];

// ponytail: cap sized by the 2026-09-14 replay (362 post-gate blocks: p90 of
// unlisted files falls 9 -> 7 at 10; `load_registry` is 75 files). Widen only
// with a fresh replay in hand.
const WIDE_SYMBOL_FILES: usize = 10;

/// A walk hit's language tree, from the file extension.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Lang {
    Python,
    Rust,
    Shell,
    Ts,
    Go,
}

impl Lang {
    fn of_path(path: &str) -> Option<Lang> {
        let ext = path.rsplit('.').next()?;
        match ext {
            "py" => Some(Lang::Python),
            "rs" => Some(Lang::Rust),
            "sh" | "bash" => Some(Lang::Shell),
            "ts" | "tsx" | "js" | "mjs" => Some(Lang::Ts),
            "go" => Some(Lang::Go),
            _ => None,
        }
    }

    /// The name the X/W lines and the walk receipt print.
    fn name(self) -> &'static str {
        match self {
            Lang::Python => "python",
            Lang::Rust => "rust",
            Lang::Shell => "shell",
            Lang::Ts => "ts",
            Lang::Go => "go",
        }
    }
}

/// One `answerers:` entry the walk needs. Shape messages read the serde Value
/// directly; only the walk builds this.
struct WalkAnswerer {
    /// The `at:` value as written; the no-symbol warning quotes it.
    at_text: String,
    /// First `at:` token with any trailing `:<lines>` stripped - the coverage
    /// path. Match on the full path, never the basename (`cli.py`, `lib.rs`
    /// and `mod.rs` collide).
    path: String,
    lang: Option<Lang>,
    disposition: String,
    reads: String,
}

/// `fno-agent surface-check <plan.md> [--repo <dir>] [--base <ref>]`.
/// Exit 0 always; usage errors exit 2 so the shell caller warns NOT CHECKED
/// instead of reading a misuse as a verdict.
pub fn run_surface_check(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!(
            "{USAGE}\n\
             Checks a plan's surface: block and walks each changed answerer's\n\
             symbol into every language tree at the merge base.\n\n\
             Line protocol (stdout, TAB-separated, one per line):\n\
             \x20 E\t<error>     the block fails the gate\n\
             \x20 W\t<warning>   walk finding the caller graduates\n\
             \x20 X\t<refusal>   a reader in another tree no answerer names\n\
             \x20 O\t<receipt>   progress; printed beside a clean block\n\
             \x20 U\t<reason>    the block could not be checked\n\
             Exit 0 always; the lines carry the verdict.\n"
        );
        return 0;
    }

    let mut rest: &[String] = args;
    // Tolerate a leading command token (kill-check does the same).
    if rest.first().map(String::as_str) == Some("surface-check") {
        rest = &rest[1..];
    }
    let mut plan: Option<String> = None;
    let mut repo: Option<String> = None;
    let mut base: Option<String> = None;
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        let take_value = |name: &str| -> Option<String> {
            if let Some(v) = arg.strip_prefix(&format!("{name}=")) {
                Some(v.to_string())
            } else if *arg == *name {
                rest.get(i + 1).cloned()
            } else {
                None
            }
        };
        if let Some(v) = take_value("--repo") {
            repo = Some(v);
            if arg == "--repo" {
                i += 1;
            }
        } else if let Some(v) = take_value("--base") {
            base = Some(v);
            if arg == "--base" {
                i += 1;
            }
        } else if arg.starts_with('-') {
            eprint!("{USAGE}");
            return 2;
        } else if plan.is_none() {
            plan = Some(arg.clone());
        } else {
            eprint!("{USAGE}");
            return 2;
        }
        i += 1;
    }
    let Some(plan) = plan else {
        eprint!("{USAGE}");
        return 2;
    };

    let mut out = String::new();
    let clean = shape_check(&plan, &mut out);
    if clean {
        // A plan's own new files are not answerers that existed before it, so
        // the walk reads the merge-base tree, not the worktree.
        cross_language_walk(&plan, repo.as_deref(), base.as_deref(), &mut out);
    }
    print!("{out}");
    0
}

// ── shape check: the ported surface_prog heredoc ─────────────────────────────

/// Runs the shape check, appending `E`/`O`/`U` lines to `out`. Returns whether
/// the block is clean (no `E`, no `U`) - only a clean block earns the walk.
fn shape_check(plan_path: &str, out: &mut String) -> bool {
    let text = match std::fs::read_to_string(plan_path) {
        Ok(t) => t,
        Err(_) => {
            // The heredoc crashed here and the shell caller warned NOT CHECKED;
            // the U line is that, gracefully.
            out.push_str("U\tplan file could not be read\n");
            return false;
        }
    };
    let Some(fm) = frontmatter(&text) else {
        out.push_str("U\tno closed --- frontmatter block\n");
        return false;
    };
    let loaded: Value = match serde_yaml_ng::from_str(&fm) {
        Ok(v) => v,
        Err(exc) => {
            let norm: String = format!("{exc}")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let clipped: String = norm.chars().take(160).collect();
            out.push_str(&format!("U\t{clipped}\n"));
            return false;
        }
    };
    // `(loaded or {}).get("surface")`: a null document is an empty mapping. A
    // non-mapping document crashes the Python (the shell warns NOT CHECKED);
    // the U line here is that crash, gracefully.
    if !loaded.is_null() && !loaded.is_object() {
        out.push_str("U\tfrontmatter is not a YAML mapping\n");
        return false;
    }
    // Body records lift into the map the shape check reads; a both-places or
    // malformed shape is an E line, never a silent skip.
    let fm_map = loaded.as_object().cloned().unwrap_or_default();
    let vmap = match crate::plan_doc::records::lift(&fm_map, &text) {
        Ok(m) => m,
        Err(e) => {
            out.push_str(&format!("E\t{e}\n"));
            return false;
        }
    };
    let surface = vmap.get("surface");
    let Some(block) = surface.and_then(Value::as_object) else {
        out.push_str(&format!(
            "E\tsurface: must be a block of keys (question, sweep, answerers, count, \
             count_after), not `{}`\n",
            py_str(surface.unwrap_or(&Value::Null))
        ));
        return false;
    };

    let question = block.get("question");
    let Some(question_text) = question
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty())
    else {
        out.push_str("E\tsurface.question is empty - phrase the question in one line\n");
        return false;
    };
    if !question_text.ends_with('?') {
        out.push_str(&format!(
            "E\tsurface.question `{question_text}` does not end in a question mark - \
             phrase the unit as a question, never a noun phrase\n"
        ));
        // The heredoc does not stop here; the sweep tooth still runs.
    }

    if !block.get("sweep").map(nonempty_str).unwrap_or(false) {
        out.push_str(
            "E\tsurface.sweep is empty - an empty sweep is the I-never-looked case this \
             field exists to distinguish from I-looked-and-found-one\n",
        );
        return false;
    }

    let answerers = match block.get("answerers").and_then(Value::as_array) {
        Some(a) if !a.is_empty() => a,
        _ => {
            out.push_str(
                "E\tsurface.answerers is empty or missing - a question with zero answerers \
                 is not answered by this repo, and the block exists to prove the looking\n",
            );
            return false;
        }
    };

    // First pass: every answerer carries a disposition (and a reason when
    // out-of-scope).
    let mut undisposed: Vec<String> = Vec::new();
    for (idx, entry) in answerers.iter().enumerate() {
        let idx = idx + 1;
        let Some(entry) = entry.as_object() else {
            undisposed.push(format!("<answerer {idx}: not a mapping>"));
            continue;
        };
        let at_text = match entry.get("at").filter(|a| nonempty_str(a)) {
            Some(at) => at.as_str().unwrap().trim().to_string(),
            None => format!("<answerer {idx}>"),
        };
        let disposition = entry.get("disposition");
        let known = disposition
            .and_then(Value::as_str)
            .map(|d| DISPOSITIONS.contains(&d))
            .unwrap_or(false);
        if !known {
            undisposed.push(format!(
                "{at_text} (disposition `{}` is not one of {})",
                py_str(disposition.unwrap_or(&Value::Null)),
                DISPOSITIONS.join(" | ")
            ));
            continue;
        }
        if disposition.and_then(Value::as_str) == Some("out-of-scope")
            && !entry.get("reason").map(nonempty_str).unwrap_or(false)
        {
            undisposed.push(format!("{at_text} (out-of-scope with no reason)"));
        }
    }

    // Second pass: a changed answerer names its measured feed.
    for (idx, entry) in answerers.iter().enumerate() {
        let idx = idx + 1;
        let Some(entry) = entry.as_object() else {
            continue;
        };
        let Some(at) = entry.get("at").filter(|a| nonempty_str(a)) else {
            out.push_str(&format!(
                "E\tsurface.answerers entry {idx} has no `at:` - name the site so a \
                 reviewer can open it\n"
            ));
            continue;
        };
        let changed = entry
            .get("disposition")
            .and_then(Value::as_str)
            .map(|d| CHANGED.contains(&d))
            .unwrap_or(false);
        let feeds = entry.get("reads").map(nonempty_str).unwrap_or(false)
            && entry.get("emits").map(nonempty_str).unwrap_or(false);
        if changed && !feeds {
            out.push_str(&format!(
                "E\tPlan changes {} but names no feed for it. Quote the expression it \
                 evaluates, with its line, and what that feed emits, measured.\n",
                at.as_str().unwrap().trim()
            ));
        }
    }

    if !undisposed.is_empty() {
        out.push_str(&format!(
            "E\tQuestion {question_text} has {n} answerers; the plan disposes of {kept}. \
             Every answerer is dual-logic, shared-vocabulary, generated-artifact, or \
             out-of-scope with a reason. Undisposed: {list}.\n",
            n = answerers.len(),
            kept = answerers.len() - undisposed.len(),
            list = undisposed.join("; "),
        ));
    }

    let count = block.get("count");
    let Some(count) = count.filter(|c| is_int(c)) else {
        out.push_str(&format!(
            "E\tsurface.count is `{}` - an integer stating the PR estimate is the whole \
             point of the block\n",
            py_str(count.unwrap_or(&Value::Null))
        ));
        return false;
    };
    let count = count.as_i64().unwrap_or(0);
    if count != answerers.len() as i64 {
        out.push_str(&format!(
            "E\tsurface.count is {count} but the block lists {n} answerer(s) - the count \
             is the estimate and must match what was found\n",
            n = answerers.len(),
        ));
        return false;
    }

    let count_after = block.get("count_after");
    let Some(count_after) = count_after.filter(|c| is_int(c)) else {
        out.push_str(&format!(
            "E\tsurface.count_after is `{}` - state in a number how many answerers survive \
             this plan, even when the number equals count\n",
            py_str(count_after.unwrap_or(&Value::Null))
        ));
        return false;
    };
    let count_after = count_after.as_i64().unwrap_or(0);
    if count_after > count {
        out.push_str(&format!(
            "E\tsurface.count_after ({count_after}) exceeds count ({count}) - a plan cannot \
             leave more answerers than it found\n"
        ));
        return false;
    }

    if let Some(control) = block.get("control").filter(|c| nonempty_str(c)) {
        let control = control.as_str().unwrap().trim();
        let ats: Vec<&str> = answerers
            .iter()
            .filter_map(|e| e.get("at"))
            .filter(|a| nonempty_str(a))
            .map(|a| a.as_str().unwrap().trim())
            .collect();
        let heads: Vec<&str> = ats.iter().map(|a| at_head(a)).collect();
        if heads.iter().any(|h| *h == at_head(control)) {
            out.push_str(&format!("O\tcontrol `{control}` returned by the sweep\n"));
        } else {
            let listed = heads
                .iter()
                .map(|h| format!("`{h}`"))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!(
                "E\tsurface.control `{control}` names no listed answerer (listed: {listed}); \
                 a control matches an answerer's path and symbol, and the note is ignored\n"
            ));
        }
    }
    out.push_str(&format!(
        "O\tquestion `{question_text}`, {n} answerer(s), count {count}, count_after \
         {count_after}\n",
        n = answerers.len(),
    ));
    true
}

// ── cross-language walk ──────────────────────────────────────────────────────

/// Walks each changed answerer's symbol into the other language trees at the
/// merge-base tree, appending `X`/`W`/`O` lines to `out`.
fn cross_language_walk(plan_path: &str, repo: Option<&str>, base: Option<&str>, out: &mut String) {
    let Ok(content) = std::fs::read_to_string(plan_path) else {
        return; // the shape check already reported the unreadable plan
    };
    let Some(fm) = frontmatter(&content) else {
        return;
    };
    let Ok(loaded) = serde_yaml_ng::from_str::<Value>(&fm) else {
        return; // shape check already reported the parse failure
    };
    let fm_map = loaded.as_object().cloned().unwrap_or_default();
    let Ok(vmap) = crate::plan_doc::records::lift(&fm_map, &content) else {
        return; // shape check already reported the records defect
    };
    let Some(answerers) = vmap
        .get("surface")
        .and_then(|s| s.get("answerers"))
        .and_then(Value::as_array)
    else {
        return;
    };
    let walked: Vec<WalkAnswerer> = answerers
        .iter()
        .filter_map(|e| {
            let at = e.get("at")?.as_str()?;
            let first = at.split_whitespace().next()?;
            let path = strip_lines(first);
            Some(WalkAnswerer {
                at_text: at.trim().to_string(),
                lang: Lang::of_path(&path),
                path,
                disposition: e
                    .get("disposition")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                reads: e
                    .get("reads")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
            })
        })
        .collect();

    // First-seen symbol order, and naming languages per symbol for the
    // same-language drop.
    let mut symbols: Vec<String> = Vec::new();
    let mut symbol_langs: BTreeMap<String, Vec<Lang>> = BTreeMap::new();
    // A changed code-file answerer that yields no symbol warns (five
    // questions, Q3: it never passes silently); a docs answerer stays quiet.
    let mut no_symbol: Vec<&WalkAnswerer> = Vec::new();
    for a in &walked {
        if !CHANGED.contains(&a.disposition.as_str()) {
            continue;
        }
        let Some(lang) = a.lang else { continue };
        let mut syms = at_symbol(&a.at_text).into_iter().collect::<Vec<_>>();
        syms.extend(reads_calls(&a.reads));
        syms.sort();
        syms.dedup();
        if syms.is_empty() {
            no_symbol.push(a);
            continue;
        }
        for sym in syms {
            if !symbols.contains(&sym) {
                symbols.push(sym.clone());
            }
            let langs = symbol_langs.entry(sym).or_default();
            if !langs.contains(&lang) {
                langs.push(lang);
            }
        }
    }

    // Coverage: every answerer's full path, any disposition.
    let covered: BTreeSet<String> = walked.iter().map(|a| a.path.clone()).collect();

    // Repo + base resolution. The walk reads the merge-base tree, so a plan's
    // own new files (which are not answerers that existed before it) never
    // look like unlisted readers of themselves.
    let repo_dir = match repo {
        Some(r) => {
            let dir = PathBuf::from(r);
            let top = git_output_in(&dir, &["rev-parse", "--show-toplevel"]);
            match top {
                Some(s) if !s.is_empty() => PathBuf::from(s),
                _ => {
                    warn_no_symbol(out, &no_symbol);
                    out.push_str("W\tcross-language walk NOT RUN (no git repo) - not a pass\n");
                    return;
                }
            }
        }
        None => match git_output(&["rev-parse", "--show-toplevel"], None) {
            Some(s) if !s.is_empty() => PathBuf::from(s),
            _ => {
                warn_no_symbol(out, &no_symbol);
                out.push_str("W\tcross-language walk NOT RUN (no git repo) - not a pass\n");
                return;
            }
        },
    };
    let resolved_base = match base {
        Some(b) => match git_output_in(&repo_dir, &["rev-parse", "--verify", "--quiet", b]) {
            Some(s) if !s.is_empty() => s,
            _ => {
                warn_no_symbol(out, &no_symbol);
                out.push_str(&format!(
                    "W\tcross-language walk NOT RUN (base {b} does not resolve) - not a pass\n"
                ));
                return;
            }
        },
        None => git_output_in(&repo_dir, &["merge-base", "HEAD", "origin/main"])
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "HEAD".to_string()),
    };

    if symbols.is_empty() {
        // Nothing to grep; the receipt still records that the trees were read.
        warn_no_symbol(out, &no_symbol);
        emit_receipt(out, &resolved_base, &symbols, &BTreeMap::new(), 0);
        return;
    }

    // One grep over every language tree at the base.
    let mut cmd_args: Vec<String> = vec!["grep".into(), "-o".into(), "-w".into(), "-F".into()];
    for sym in &symbols {
        cmd_args.push("-e".into());
        cmd_args.push(sym.clone());
    }
    cmd_args.push(resolved_base.clone());
    cmd_args.push("--".into());
    for g in [
        "*.py", "*.rs", "*.sh", "*.bash", "*.ts", "*.tsx", "*.js", "*.mjs", "*.go",
    ] {
        cmd_args.push(g.to_string());
    }
    let mut cmd = Command::new(git_bin_for_walk());
    cmd.current_dir(&repo_dir).args(&cmd_args);
    let grep = match cmd.output_bounded(LOCAL_SECS) {
        Ok(g) => g,
        Err(_) => {
            warn_no_symbol(out, &no_symbol);
            out.push_str(
                "W\tcross-language walk NOT RUN (git grep failed to start) - not a pass\n",
            );
            return;
        }
    };
    if grep.status.code().map(|c| c >= 2).unwrap_or(true) {
        warn_no_symbol(out, &no_symbol);
        out.push_str(&format!(
            "W\tcross-language walk NOT RUN (git grep exited {}) - not a pass\n",
            grep.status.code().unwrap_or(-1)
        ));
        return;
    }

    // Parse hits: `<sha>:<path>:<line>:<match>`. The rev prefix is the sha we
    // passed; rsplitn from the end leaves the path intact when it holds colons.
    let prefix = format!("{}:", resolved_base);
    let mut readers_by_tree: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut symbol_files: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    if grep.status.success() {
        for line in String::from_utf8_lossy(&grep.stdout).lines() {
            let Some(rest) = line.strip_prefix(&prefix) else {
                continue;
            };
            // With `-o` there is no line number: `<sha>:<path>:<match>`, and
            // a fixed-string symbol never holds a colon, so the last field
            // splits the match from the path cleanly.
            let mut parts = rest.rsplitn(2, ':');
            let matched = parts.next().unwrap_or_default();
            let Some(path) = parts.next() else {
                continue;
            };
            if is_test_path(path) {
                continue;
            }
            let Some(lang) = Lang::of_path(path) else {
                continue;
            };
            readers_by_tree
                .entry(lang.name().to_string())
                .or_default()
                .insert(path.to_string());
            // A hit in a tree that names the symbol is the answerer's own tree;
            // a hit in a file some answerer names is already listed.
            if symbol_langs
                .get(matched)
                .map(|langs| langs.contains(&lang))
                .unwrap_or(false)
            {
                continue;
            }
            if covered.contains(path) {
                continue;
            }
            symbol_files
                .entry(matched.to_string())
                .or_default()
                .insert(path.to_string());
        }
    }

    // X/W lines per symbol, first-seen order, language groups sorted.
    let mut unlisted_total = 0usize;
    for sym in &symbols {
        let Some(files) = symbol_files.get(sym) else {
            continue;
        };
        unlisted_total += files.len();
        let mut by_lang: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
        for f in files {
            if let Some(lang) = Lang::of_path(f) {
                by_lang.entry(lang.name()).or_default().push(f);
            }
        }
        // The cap is per symbol (the replay sized it against a symbol's total
        // unlisted files), not per language group; the lines still name each
        // tree's own count.
        let wide = files.len() > WIDE_SYMBOL_FILES;
        for (lang_name, group) in &by_lang {
            if wide {
                out.push_str(&format!(
                    "W\t`{sym}` is read in {lang_name} at {n} file(s) no answerer names. A \
                     symbol that wide is vocabulary, not one question's answerers: quote the \
                     call that answers the question in reads: instead.\n",
                    n = group.len()
                ));
            } else {
                out.push_str(&format!(
                    "X\t`{sym}` is read in {lang_name} at {n} file(s) no answerer names: \
                     {files}. Sweep that tree and list each reader with a disposition \
                     (out-of-scope with a reason when it does not answer this question).\n",
                    n = group.len(),
                    files = group
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
    }

    warn_no_symbol(out, &no_symbol);
    emit_receipt(
        out,
        &resolved_base,
        &symbols,
        &readers_by_tree,
        unlisted_total,
    );
}

// ── walk helpers ─────────────────────────────────────────────────────────────

/// The walk receipt: trees read, symbol count, unlisted-file total.
fn emit_receipt(
    out: &mut String,
    base: &str,
    symbols: &[String],
    readers: &BTreeMap<String, BTreeSet<String>>,
    unlisted: usize,
) {
    let trees: Vec<String> = readers
        .iter()
        .map(|(lang, files)| format!("{lang} {}", files.len()))
        .collect();
    let joined = if trees.is_empty() {
        String::new()
    } else {
        format!(" {}", trees.join(", "))
    };
    out.push_str(&format!(
        "O\tcross-language walk at {short}: {k} symbol(s), readers by tree{joined}; \
         {unlisted} unlisted\n",
        short = &base[..base.len().min(7)],
        k = symbols.len(),
    ));
}

/// One `W` line per changed code-file answerer that names no grep-able symbol
/// (five questions, Q3: it never passes silently). A docs answerer stays quiet.
fn warn_no_symbol(out: &mut String, answers: &[&WalkAnswerer]) {
    for a in answers {
        out.push_str(&format!(
            "W\t{} names no symbol for the cross-language walk - put the identifier after \
             the path in at: or quote a free name( call in reads:\n",
            a.at_text
        ));
    }
}

// ── symbol extraction ────────────────────────────────────────────────────────

/// The second `at:` token when it is a bare identifier the walk greps
/// (`keeps_symbol`): `path[:lines] symbol (note)`.
fn ident_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*$").unwrap())
}

/// A name the walk greps: 6+ chars once edge underscores are trimmed, and a
/// word break a prose word never has: an underscore, a lower-to-upper step,
/// or an acronym run into a word.
fn keeps_symbol(name: &str) -> bool {
    let t = name.trim_matches('_');
    let b = t.as_bytes();
    t.chars().count() >= 6
        && (t.contains('_')
            || b.windows(2).any(|w| {
                (w[0].is_ascii_lowercase() || w[0].is_ascii_digit()) && w[1].is_ascii_uppercase()
            })
            // an acronym run into a word: `URLParser`, `HTTPServer`
            || b.windows(3).any(|w| {
                w[0].is_ascii_uppercase() && w[1].is_ascii_uppercase() && w[2].is_ascii_lowercase()
            }))
}

fn at_symbol(at_text: &str) -> Option<String> {
    let second = at_text.split_whitespace().nth(1)?;
    if !ident_re().is_match(second) {
        return None;
    }
    // The same keep-rule every symbol source obeys: a prose word from a
    // wordy `at:` note (`run and collect`) must not become a grep target.
    if keeps_symbol(second) {
        Some(second.to_string())
    } else {
        None
    }
}

/// An `at:` or `control:` value without its trailing ` (note)`.
fn at_head(at: &str) -> &str {
    at.split_once(" (").map_or(at, |(head, _)| head).trim()
}

/// Every free `name(` in `reads:`. There is no space before the parenthesis
/// (`provider_cap (file.py:1767)` is a line citation, not a call), a receiver
/// call (`path.is_file(`) is skipped, and a `::` path still counts. A name
/// survives only when `keeps_symbol` holds.
fn call_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"([A-Za-z_][A-Za-z0-9_]*)\(").unwrap())
}

fn reads_calls(reads: &str) -> Vec<String> {
    let re = call_re();
    let bytes = reads.as_bytes();
    let mut out = Vec::new();
    for cap in re.captures_iter(reads) {
        let whole = cap.get(0).unwrap();
        let name = cap.get(1).unwrap().as_str();
        if whole.start() > 0 {
            let prev = bytes[whole.start() - 1];
            if prev == b'.' || prev == b'_' || prev.is_ascii_alphanumeric() {
                continue;
            }
        }
        if keeps_symbol(name) {
            out.push(name.to_string());
        }
    }
    out
}

// ── small helpers ────────────────────────────────────────────────────────────

/// The text between the first two lines that start with `---` - the same rule
/// every other check in the validator applies. `startswith`, so `---foo` opens
/// too, exactly like the Python.
fn frontmatter(content: &str) -> Option<String> {
    let lines: Vec<&str> = content.lines().collect();
    let mut opened: Option<usize> = None;
    for (i, line) in lines.iter().enumerate() {
        if line.starts_with("---") {
            match opened {
                None => opened = Some(i),
                Some(open) => {
                    return Some(lines[open + 1..i].join("\n"));
                }
            }
        }
    }
    None
}

fn nonempty_str(v: &Value) -> bool {
    v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(false)
}

/// Python `isinstance(value, int) and not isinstance(value, bool)`.
fn is_int(v: &Value) -> bool {
    v.as_number()
        .map(|n| n.is_i64() || n.is_u64())
        .unwrap_or(false)
}

/// Render a value the way Python `%s` would: null as `None`, bools as
/// `True`/`False`, strings raw, containers as Python reprs.
fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".to_string(),
        Value::Bool(true) => "True".to_string(),
        Value::Bool(false) => "False".to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else if let Some(f) = n.as_f64() {
                let s = format!("{f}");
                if s.contains('.') || s.contains('e') || s.contains("inf") || s.contains("NaN") {
                    s
                } else {
                    format!("{s}.0")
                }
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(py_repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(entries) => {
            let inner: Vec<String> = entries
                .iter()
                .map(|(k, v)| format!("{}: {}", py_repr_str(k), py_repr(v)))
                .collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => py_repr_str(s),
        other => py_str(other),
    }
}

/// Python repr of a string: single quotes unless the string holds one and no
/// double quote.
fn py_repr_str(s: &str) -> String {
    let escaped = s
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t");
    if escaped.contains('\'') && !escaped.contains('"') {
        format!("\"{escaped}\"")
    } else {
        format!("'{escaped}'")
    }
}

/// Strip a trailing `:<lines>` (`src/reader.py:10` -> `src/reader.py`).
fn strip_lines(token: &str) -> String {
    if let Some(pos) = token.rfind(':') {
        let suffix = &token[pos + 1..];
        if !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            return token[..pos].to_string();
        }
    }
    token.to_string()
}

/// Drop test paths: anything under a test/fixtures dir, or named like a test
/// file, never answers a production question.
fn test_path_re() -> &'static Regex {
    static RE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(^|/)(tests?|fixtures|testdata)/").unwrap())
}

fn is_test_path(path: &str) -> bool {
    if test_path_re().is_match(path) {
        return true;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    name == "tests.rs"
        || (name.starts_with("test_") && name.ends_with(".py"))
        || name.ends_with("_test.py")
        || name.ends_with("_test.go")
        || name.ends_with("_test.rs")
        || name.ends_with(".test.ts")
        || name.ends_with(".test.js")
}

// ── git plumbing ─────────────────────────────────────────────────────────────

fn git_output(args: &[&str], cwd: Option<&std::path::Path>) -> Option<String> {
    let mut cmd = Command::new(git_bin_for_walk());
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.args(args);
    let out = cmd.output_bounded(LOCAL_SECS).ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_output_in(repo: &std::path::Path, args: &[&str]) -> Option<String> {
    git_output(args, Some(repo))
}

/// git by absolute path when resolvable, so a mid-run PATH flip cannot break
/// the walk (the same discipline git_test_helpers applies to tests).
fn git_bin_for_walk() -> PathBuf {
    std::env::split_paths(&std::env::var("PATH").unwrap_or_default())
        .map(|d| d.join("git"))
        .find(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("git"))
}

#[cfg(test)]
#[path = "surface_check_tests.rs"]
mod tests;
