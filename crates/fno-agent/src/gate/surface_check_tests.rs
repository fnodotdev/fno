use super::*;

fn run(plan: &str, repo: Option<&str>, base: Option<&str>) -> String {
    let mut out = String::new();
    if shape_check(plan, &mut out) {
        cross_language_walk(plan, repo, base, &mut out);
    }
    out
}

fn tmp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("surface-check-{}-{}", std::process::id(), tag));
    let _ = std::fs::create_dir_all(&d);
    d
}

fn write_plan(dir: &std::path::Path, frontmatter: &str, name: &str) -> String {
    let path = dir.join(name);
    std::fs::write(&path, format!("---\n{frontmatter}\n---\n\n# plan\n")).unwrap();
    path.to_string_lossy().to_string()
}

fn surface_block(question: &str, answerers: &str, count: usize, count_after: usize) -> String {
    format!(
        "status: ready\ncreated: 2026-09-20\nproject: fno\nsurface:\n  question: \
             \"{question}\"\n  sweep: \"rg -n 'sym' src/\"\n{answerers}  count: {count}\n  \
             count_after: {count_after}\n"
    )
}

const ONE_DUAL: &str = "  answerers:\n    - at: src/reader.py:1 row_ref_valid\n      \
        disposition: dual-logic\n      reads: \"row_ref_valid(row)\"\n      emits: \
        \"bool per row\"\n";

// ── shape check parity ───────────────────────────────────────────────

#[test]
fn well_formed_block_prints_control_and_question_receipts() {
    let dir = tmp_dir("ok");
    let fm = surface_block(
        "Is this row reachable?",
        "  answerers:\n    - at: src/reader.py:10\n      disposition: dual-logic\n      \
             reads: \"if row.ref:\"\n      emits: \"12 rows\"\n    - at: src/writer.py:20\n      \
             disposition: out-of-scope\n      reason: \"writer emits, never reads\"\n  \
             control: src/reader.py:10\n",
        2,
        1,
    );
    let plan = write_plan(&dir, &fm, "ok.md");
    let out = run(&plan, None, None);
    assert!(
        out.contains("O\tcontrol `src/reader.py:10` returned by the sweep\n"),
        "{out}"
    );
    assert!(
        out.contains(
            "O\tquestion `Is this row reachable?`, 2 answerer(s), count 2, count_after 1\n"
        ),
        "{out}"
    );
}

#[test]
fn empty_question_stops_before_the_sweep_tooth() {
    let dir = tmp_dir("emptyq");
    let fm = surface_block("   ", ONE_DUAL, 1, 1);
    let plan = write_plan(&dir, &fm, "emptyq.md");
    let out = run(&plan, None, None);
    assert_eq!(
        out,
        "E\tsurface.question is empty - phrase the question in one line\n"
    );
}

#[test]
fn missing_surface_key_is_not_none() {
    let dir = tmp_dir("nosurf");
    let plan = write_plan(&dir, "status: ready\ncreated: 2026-09-20\n", "nosurf.md");
    let out = run(&plan, None, None);
    assert!(
        out.contains(
            "E\tsurface: must be a block of keys (question, sweep, answerers, count, \
                 count_after), not `None`\n"
        ),
        "{out}"
    );
}

#[test]
fn undisposed_names_site_and_reason_teeth() {
    let dir = tmp_dir("undisp");
    let fm = surface_block(
        "Is this reachable?",
        "  answerers:\n    - at: src/reader.py:10\n      disposition: dual-logic\n      \
             reads: \"x\"\n      emits: \"y\"\n    - at: src/writer.py:20\n      \
             disposition: out-of-scope\n",
        2,
        1,
    );
    let plan = write_plan(&dir, &fm, "undisp.md");
    let out = run(&plan, None, None);
    assert!(
        out.contains("Undisposed: src/writer.py:20 (out-of-scope with no reason)."),
        "{out}"
    );
    assert!(
        out.contains("has 2 answerers; the plan disposes of 1."),
        "{out}"
    );
}

#[test]
fn phantom_control_fails() {
    let dir = tmp_dir("ctrl");
    let fm = surface_block(
        "Is this reachable?",
        "  answerers:\n    - at: src/reader.py:10\n      disposition: dual-logic\n      \
             reads: \"x\"\n      emits: \"y\"\n  control: src/nowhere.py:1\n",
        1,
        1,
    );
    let plan = write_plan(&dir, &fm, "ctrl.md");
    let out = run(&plan, None, None);
    assert!(out.contains("names no listed answerer"), "{out}");
    assert!(out.contains("`src/reader.py:10`"), "{out}");
}

// ── cross-language walk ──────────────────────────────────────────────

/// A temp git repo: `src/reader.py` defines `row_ref_valid`; `crates/x/`
/// holds Rust readers calling it. Committed; the walk greps the tree.
fn walk_repo(tag: &str, extras: &[(&str, &str)]) -> PathBuf {
    let dir = tmp_dir(tag);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("crates/x/src")).unwrap();
    std::fs::write(
        dir.join("src/reader.py"),
        "def row_ref_valid(row):\n    return bool(row)\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("crates/x/src/reader.rs"),
        "fn go(row: i32) -> bool {\n    row_ref_valid(row)\n}\n",
    )
    .unwrap();
    for (path, body) in extras {
        let full = dir.join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, body).unwrap();
    }
    assert!(crate::git_test_helpers::git_init(&dir));
    let mut adds = vec!["src/reader.py", "crates/x/src/reader.rs"];
    adds.extend(extras.iter().map(|(p, _)| p));
    for add in adds {
        assert!(crate::git_test_helpers::git_run(&["add", add], &dir)
            .unwrap()
            .status
            .success());
    }
    assert!(crate::git_test_helpers::git_run(
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init"
        ],
        &dir
    )
    .unwrap()
    .status
    .success());
    dir
}

fn run_walk(plan: &str, repo: &std::path::Path) -> String {
    run(plan, Some(repo.to_str().unwrap()), Some("HEAD"))
}

#[test]
fn walk_refuses_rust_reader_a_python_answerer_does_not_name() {
    let repo = walk_repo("walkx", &[]);
    let plan = write_plan(
        &repo,
        &surface_block("Is this row reachable?", ONE_DUAL, 1, 1),
        "p.md",
    );
    let out = run_walk(&plan, &repo);
    assert!(
        out.contains(
            "X\t`row_ref_valid` is read in rust at 1 file(s) no answerer names: \
                 crates/x/src/reader.rs."
        ),
        "{out}"
    );
    assert!(out.contains("cross-language walk at "), "{out}");
}

#[test]
fn walk_outside_any_repo_warns_not_run() {
    let dir = tmp_dir("norepo");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let plan = write_plan(
        &dir,
        &surface_block("Is this row reachable?", ONE_DUAL, 1, 1),
        "p.md",
    );
    let out = run(&plan, Some(dir.to_str().unwrap()), Some("HEAD"));
    assert!(
        out.contains("W\tcross-language walk NOT RUN (no git repo) - not a pass"),
        "{out}"
    );
    assert!(!out.contains("cross-language walk at "), "{out}");
}

#[test]
fn short_or_underscoreless_names_are_dropped() {
    let calls = reads_calls("use count(1); then row_ref_valid(2)");
    assert_eq!(calls, vec!["row_ref_valid".to_string()]);
    assert!(reads_calls("path.is_file(").is_empty());
    assert!(reads_calls("_private(").is_empty());
    assert_eq!(reads_calls("getCount("), vec!["getCount".to_string()]);
    // Single-hump, all-caps, and short names stay indistinguishable from prose.
    assert!(reads_calls("Plugin(").is_empty());
    assert!(reads_calls("render(").is_empty());
    assert!(reads_calls("getX(").is_empty());
    assert!(reads_calls("README(").is_empty());
}

/// AC2-ERR: a malformed surface answerer in the ## Gate records body form
/// prints the same E line the frontmatter form prints today.
#[test]
fn body_form_defect_prints_the_frontmatter_e_line() {
    let dir = tmp_dir("bodydefect");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fm_form = write_plan(&dir, &surface_block("Why?", "", 1, 0), "fm.md");
    let body = "---\nstatus: ready\n---\n\n# plan\n\n## Gate records\n\n```yaml\nsurface:\n  question: \"Why?\"\n  sweep: \"s\"\n  answerers: []\n  count: 1\n  count_after: 0\n```\n";
    let body_form = dir.join("body.md");
    std::fs::write(&body_form, body).unwrap();
    let fm_out = run(&fm_form, None, None);
    let body_out = run(body_form.to_str().unwrap(), None, None);
    let fm_e: Vec<&str> = fm_out.lines().filter(|l| l.starts_with("E\t")).collect();
    let body_e: Vec<&str> = body_out.lines().filter(|l| l.starts_with("E\t")).collect();
    assert_eq!(fm_e, body_e, "fm:\n{fm_out}\nbody:\n{body_out}");
    assert!(
        fm_e.iter()
            .any(|l| l.contains("surface.answerers is empty")),
        "{fm_out}"
    );
}
