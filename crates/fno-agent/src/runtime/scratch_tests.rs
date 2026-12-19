// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use crate::events::EventEmitter;
use std::cell::RefCell;
use std::rc::Rc;

fn repo_root() -> Option<PathBuf> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let top = String::from_utf8(out.stdout).ok()?;
    let top = top.trim();
    (!top.is_empty()).then(|| PathBuf::from(top))
}

fn fixtures_dir() -> Option<PathBuf> {
    let dir = repo_root()?.join("crates/fno-agent/tests/fixtures/scratch");
    dir.is_dir().then_some(dir)
}

fn temp_root(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fno-scratch-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp root");
    dir
}

fn write(dir: &Path, rel: &str, content: &str) -> PathBuf {
    let path = dir.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).expect("mkdir");
    std::fs::write(&path, content).expect("write");
    path
}

/// A fake `fno`: records every argv, answers every help call (`help ...`
/// or `... --help`) from a settable result, and mints wave/filed receipts.
#[derive(Clone)]
struct FakeFno {
    log: Rc<RefCell<Vec<Vec<String>>>>,
    help: Rc<RefCell<Result<String, String>>>,
}
impl FakeFno {
    fn new() -> Self {
        FakeFno {
            log: Rc::new(RefCell::new(Vec::new())),
            help: Rc::new(RefCell::new(Ok(
                "Commands:\n  status   Print a status.\n".to_string()
            ))),
        }
    }
    fn runner(&self) -> impl FnMut(&[&str]) -> Result<String, String> + '_ {
        let log = self.log.clone();
        let help = self.help.clone();
        move |argv: &[&str]| -> Result<String, String> {
            log.borrow_mut()
                .push(argv.iter().map(|s| s.to_string()).collect());
            if argv.first() == Some(&"help") || argv.contains(&"--help") {
                return help.borrow().clone();
            }
            if argv.first() == Some(&"backlog") && argv.get(1) == Some(&"idea") {
                if let Some(i) = argv.iter().position(|a| *a == "--wave-of") {
                    let node = argv.get(i + 1).cloned().unwrap_or_default();
                    return Ok(format!(r#"{{"outcome": "wave", "node_id": "{node}"}}"#));
                }
                return Ok(r#"{"id": "x-filed9", "title": "filed"}"#.to_string());
            }
            Err(format!("unexpected fno call: {argv:?}"))
        }
    }
    fn calls(&self) -> Vec<Vec<String>> {
        self.log.borrow().clone()
    }
    fn idea_calls(&self) -> Vec<Vec<String>> {
        self.calls()
            .into_iter()
            .filter(|c| c.get(1).map(String::as_str) == Some("idea"))
            .collect()
    }
}

fn flag<'a>(argv: &'a [String], name: &str) -> Option<&'a str> {
    argv.iter()
        .position(|a| a == name)
        .and_then(|i| argv.get(i + 1))
        .map(String::as_str)
}

fn sweep_paths(tmp: &Path) -> SweepPaths {
    SweepPaths {
        jobs_dir: tmp.join("jobs"),
        journal: tmp.join("events.jsonl"),
        graph: tmp.join("graph.json"),
        repo_root: repo_root().unwrap_or_else(|| tmp.to_path_buf()),
        fixtures_dir: fixtures_dir(),
    }
}

fn opts(threshold: usize) -> SweepOpts {
    SweepOpts {
        threshold,
        window_days: 28,
        dry_run: false,
    }
}

fn journal_count(journal: &Path, needle: &str) -> usize {
    // Committed rows, not journal bytes: the store cutover commits
    // sweep rows in the store beside the journal.
    let _ = crate::event_store::import_all(journal);
    crate::event_store::query_events(journal, &crate::event_store::EventQuery::default())
        .unwrap_or_default()
        .iter()
        .filter(|r| r.line.contains(needle))
        .count()
}

fn ts_offset(minutes: i64) -> String {
    (chrono::Utc::now() + chrono::Duration::minutes(minutes))
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

fn now_ts() -> String {
    ts_offset(0)
}

fn filed_row(shape: &str, node: &str, ts: String, outcome: &str) -> serde_json::Value {
    json!({
        "ts": ts,
        "type": "scratch_shape_filed",
        "source": "agents",
        "data": {"shape": shape, "node_id": node, "outcome": outcome},
    })
}

fn observed_row(shape: &str, job: &str, ts: String) -> serde_json::Value {
    json!({
        "ts": ts,
        "type": "scratch_shape_observed",
        "source": "agents",
        "data": {"shape": shape, "fingerprint": "ab", "job_id": job, "path": "/j/tmp/a.sh", "lines": 12, "monitor": false},
    })
}

fn seed_journal(path: &Path, rows: &[serde_json::Value]) {
    let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
    std::fs::write(path, text).unwrap();
}

fn seed_graph(path: &Path, nodes: &[serde_json::Value]) {
    // SQLite is the only store: the keyed-node reader answers from the
    // store reader, so the fixture seeds the store, never a json mirror.
    crate::graph_store::seed_rows(path, nodes).unwrap();
}

/// Three jobs, one copy of `content` each.
fn seed_jobs(tmp: &Path, stem: &str, ext: &str, content: &str, jobs: &[&str]) {
    for job in jobs {
        write(
            &tmp.join("jobs"),
            &format!("{job}/tmp/{stem}_{job}.{ext}"),
            content,
        );
    }
}

const JOBS3: &[&str] = &["j1", "j2", "j3"];

const LONGTEXT: &str = "#!/usr/bin/env bash\nfno agent mail send t-x9 --kind inbox --body <<'BODY'\nlong body line\nBODY\n";
const GATE_WAIT: &str = "#!/usr/bin/env python3\nimport os, time\n# wait for the load gate, then spawn\nwhile os.getloadavg()[0] > 88:\n    time.sleep(60)\n";
const CI_PROBE: &str = "#!/usr/bin/env bash\n curl -s \"https://api.github.com/repos/o/r/commits/$SHA/check-runs\" | jq '.check_runs[] | select(.conclusion != \"success\")'\n";
const LIVENESS: &str = "#!/usr/bin/env python3\nimport os, time\nfresh = time.time() - os.stat('/x/y').st_mtime < 600\nos.kill(1234, 0)\n";
const TRANSCRIPT: &str = "#!/usr/bin/env python3\nimport glob, os, json\nfor p in glob.glob(os.path.expanduser('~/.claude/projects/*/x.jsonl')):\n    json.loads(open(p).readline())\n";

#[test]
fn rule_table_classifies_the_fixture_specimens() {
    let Some(fix) = fixtures_dir() else { return };
    let mut checked = 0;
    for shape_dir in std::fs::read_dir(&fix).unwrap().flatten() {
        let name = shape_dir.file_name().to_string_lossy().into_owned();
        for f in std::fs::read_dir(shape_dir.path()).unwrap().flatten() {
            let content = std::fs::read_to_string(f.path()).unwrap_or_default();
            if name == "monitor" {
                assert!(
                    attributes(&content).0,
                    "m1-mail fixture lost the monitor attribute"
                );
                checked += 1;
                continue;
            }
            if name == "copy_for_diff" {
                continue; // blob classification: walker-level test below
            }
            assert_eq!(
                classify(&content),
                Some(name.as_str()),
                "fixture {} classifies off its directory",
                f.path().display()
            );
            checked += 1;
        }
    }
    assert!(checked >= 10, "only {checked} fixtures checked");
}

#[test]
fn walker_reports_a_flat_blob_copy_and_skips_the_nested_one() {
    let Some(root) = repo_root() else { return };
    let tmp = temp_root("blobcopy");
    // A tracked .py file: a flat copy of it is a repo blob; the walker
    // only takes .py/.sh candidates, so the tracked file must be .py.
    let tracked = std::fs::read_to_string(root.join("tests/py/_bins.py")).unwrap();
    write(&tmp.join("jobs"), "joba/tmp/paths_copy.py", &tracked);
    // The plan's copied-source fixture: a slice of paths.py whose blob
    // hash is injected into the set.
    let slice = std::fs::read_to_string(
        root.join("crates/fno-agent/tests/fixtures/scratch/copy_for_diff/paths_slice.py"),
    )
    .unwrap();
    let flat_slice = write(&tmp.join("jobs"), "jobb/tmp/paths_slice.py", &slice);
    // The nested copy sits under a checkout dir (__init__.py) and is
    // skipped, not reported.
    write(
        &tmp.join("jobs"),
        "jobc/tmp/checkout/paths_nested.py",
        &tracked,
    );
    write(&tmp.join("jobs"), "jobc/tmp/checkout/__init__.py", "");

    let mut blob_set = repo_blob_set(&root);
    let hashes = blob_hashes(&root, &[&flat_slice]);
    if let Some(sha) = hashes.get(&flat_slice) {
        blob_set.insert(sha.clone());
    }
    assert!(!blob_set.is_empty(), "blob set empty; git unavailable?");

    let files = walk_jobs(&tmp.join("jobs"), 28, SystemTime::now());
    assert_eq!(
        files.len(),
        2,
        "the checkout dir's nested copy is not walked"
    );
    let hashes = blob_hashes(
        &root,
        &files.iter().map(|f| f.path.as_path()).collect::<Vec<_>>(),
    );
    let mut shapes = Vec::new();
    for f in &files {
        let is_copy = hashes.get(&f.path).is_some_and(|s| blob_set.contains(s));
        if is_copy {
            assert!(
                f.flat,
                "nested blob copy must have been a checkout skip: {}",
                f.path.display()
            );
            shapes.push("copy_for_diff");
        } else {
            let content = std::fs::read_to_string(&f.path).unwrap();
            match classify(&content) {
                Some(s) => shapes.push(s),
                None => panic!("unclassified candidate {}", f.path.display()),
            }
        }
    }
    assert_eq!(
        shapes.iter().filter(|s| **s == "copy_for_diff").count(),
        2,
        "the flat tracked copy + the injected slice"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn sweep_files_a_keyed_separate_node_once_past_threshold() {
    let tmp = temp_root("files");
    seed_jobs(&tmp, "ci", "sh", CI_PROBE, JOBS3);
    let paths = sweep_paths(&tmp);
    let fake = FakeFno::new();
    let emit = EventEmitter::new(paths.journal.clone(), "agents");
    let mut runner = fake.runner();
    let lines = run_sweep(&paths, &opts(3), Some(&emit), &mut runner);
    assert_eq!(lines, vec!["filed:x-filed9"], "got {lines:?}");

    let idea = fake.idea_calls();
    assert_eq!(idea.len(), 1, "one idea call, got {:?}", fake.calls());
    let c = &idea[0];
    assert_eq!(flag(c, "-p"), Some("p1"));
    assert_eq!(flag(c, "--source-kind"), Some("from_observation"));
    assert_eq!(flag(c, "--origin-evidence"), Some("scratch-shape:ci_probe"));
    assert!(c.contains(&"--separate".to_string()), "got {c:?}");
    assert!(
        fake.calls().iter().any(|c| c == &["do", "ci", "--help"]),
        "the remedy probe runs before filing: {:?}",
        fake.calls()
    );
    assert_eq!(journal_count(&paths.journal, "scratch_shape_observed"), 3);
    assert_eq!(journal_count(&paths.journal, "\"outcome\":\"filed\""), 1);

    // The graph now holds the keyed node, written after every file: a
    // second run the same day has no new evidence and calls nothing.
    seed_graph(
        &paths.graph,
        &[
            json!({"id": "x-filed9", "status": "idea", "origin_evidence": "scratch-shape:ci_probe", "created_at": ts_offset(1)}),
        ],
    );
    let fake2 = FakeFno::new();
    let mut runner2 = fake2.runner();
    let lines2 = run_sweep(&paths, &opts(3), Some(&emit), &mut runner2);
    assert_eq!(
        lines2,
        vec!["ok"],
        "second run must be idempotent, got {lines2:?}"
    );
    assert!(fake2.calls().is_empty(), "got {:?}", fake2.calls());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn sweep_folds_new_evidence_onto_the_live_keyed_node() {
    let tmp = temp_root("folds");
    seed_jobs(&tmp, "ci", "sh", CI_PROBE, JOBS3);
    let paths = sweep_paths(&tmp);
    seed_graph(
        &paths.graph,
        &[
            json!({"id": "x-live1", "status": "idea", "origin_evidence": "scratch-shape:ci_probe", "created_at": ts_offset(-2 * 24 * 60)}),
        ],
    );
    let fake = FakeFno::new();
    let emit = EventEmitter::new(paths.journal.clone(), "agents");
    let mut runner = fake.runner();
    let lines = run_sweep(&paths, &opts(3), Some(&emit), &mut runner);
    assert_eq!(lines, vec!["folded:x-live1"], "got {lines:?}");
    let idea = fake.idea_calls();
    assert_eq!(idea.len(), 1, "got {idea:?}");
    assert_eq!(flag(&idea[0], "--wave-of"), Some("x-live1"));
    assert!(
        !idea[0].contains(&"-p".to_string()),
        "fold carries no -p: {idea:?}"
    );
    assert_eq!(journal_count(&paths.journal, "\"outcome\":\"folded\""), 1);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn sweep_suppresses_a_recently_done_node() {
    let tmp = temp_root("suppress");
    seed_jobs(&tmp, "ci", "sh", CI_PROBE, JOBS3);
    let paths = sweep_paths(&tmp);
    seed_graph(
        &paths.graph,
        &[
            json!({"id": "x-done1", "status": "done", "origin_evidence": "scratch-shape:ci_probe", "completed_at": now_ts()}),
        ],
    );
    let fake = FakeFno::new();
    let emit = EventEmitter::new(paths.journal.clone(), "agents");
    let mut runner = fake.runner();
    let lines = run_sweep(&paths, &opts(3), Some(&emit), &mut runner);
    assert_eq!(lines, vec!["suppressed:x-done1"], "got {lines:?}");
    assert!(
        fake.calls().is_empty(),
        "suppress must not shell out: {:?}",
        fake.calls()
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn sweep_caps_one_file_per_run() {
    let tmp = temp_root("cap");
    seed_jobs(&tmp, "ci", "sh", CI_PROBE, JOBS3);
    seed_jobs(&tmp, "live", "py", LIVENESS, JOBS3);
    seed_jobs(&tmp, "mail", "sh", LONGTEXT, JOBS3);
    let paths = sweep_paths(&tmp);
    let fake = FakeFno::new();
    let emit = EventEmitter::new(paths.journal.clone(), "agents");
    let mut runner = fake.runner();
    let lines = run_sweep(&paths, &opts(3), Some(&emit), &mut runner);
    let filed: Vec<_> = lines.iter().filter(|l| l.starts_with("filed:")).collect();
    assert_eq!(filed.len(), 1, "one file per run, got {lines:?}");
    assert_eq!(fake.idea_calls().len(), 1, "got {:?}", fake.calls());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn dry_run_calls_nothing_and_names_would_file_shapes() {
    let tmp = temp_root("dryrun");
    seed_jobs(&tmp, "ci", "sh", CI_PROBE, JOBS3);
    let paths = sweep_paths(&tmp);
    seed_graph(
        &paths.graph,
        &[
            json!({"id": "x-live1", "status": "idea", "origin_evidence": "scratch-shape:ci_probe", "created_at": ts_offset(-60)}),
        ],
    );
    let dry = SweepOpts {
        threshold: 3,
        window_days: 28,
        dry_run: true,
    };
    let fake = FakeFno::new();
    let emit = EventEmitter::new(paths.journal.clone(), "agents");
    let mut runner = fake.runner();
    let lines = run_sweep(&paths, &dry, Some(&emit), &mut runner);
    // ci_probe holds a live node, so it would fold and prints nothing.
    assert_eq!(lines, vec!["ok"], "got {lines:?}");
    assert!(
        fake.calls().is_empty(),
        "dry run must call no fno command at all: {:?}",
        fake.calls()
    );
    assert_eq!(journal_count(&paths.journal, "scratch_shape_observed"), 0);

    // Without the live node, every fileable candidate names itself and
    // the report-only shapes stay silent.
    let tmp2 = temp_root("dryrun2");
    seed_jobs(&tmp2, "ci", "sh", CI_PROBE, JOBS3);
    seed_jobs(&tmp2, "live", "py", LIVENESS, JOBS3);
    seed_jobs(&tmp2, "mail", "sh", LONGTEXT, JOBS3);
    seed_jobs(&tmp2, "gate", "py", GATE_WAIT, JOBS3);
    seed_jobs(&tmp2, "tr", "py", TRANSCRIPT, JOBS3);
    let paths2 = sweep_paths(&tmp2);
    let fake2 = FakeFno::new();
    let emit2 = EventEmitter::new(paths2.journal.clone(), "agents");
    let mut runner2 = fake2.runner();
    let mut lines2 = run_sweep(&paths2, &dry, Some(&emit2), &mut runner2);
    lines2.sort();
    assert_eq!(
        lines2,
        vec!["would-file:ci_probe", "would-file:liveness"],
        "got {lines2:?}"
    );
    assert!(
        fake2.calls().is_empty(),
        "dry run must not probe or file: {:?}",
        fake2.calls()
    );
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_dir_all(&tmp2);
}

#[test]
fn control_failure_blocks_everything() {
    let tmp = temp_root("nocontrol");
    seed_jobs(&tmp, "ci", "sh", CI_PROBE, JOBS3);
    let mut paths = sweep_paths(&tmp);
    paths.fixtures_dir = Some(tmp.join("no-such-fixtures"));
    let fake = FakeFno::new();
    let emit = EventEmitter::new(paths.journal.clone(), "agents");
    let mut runner = fake.runner();
    let lines = run_sweep(&paths, &opts(3), Some(&emit), &mut runner);
    assert_eq!(lines.len(), 1);
    assert!(
        lines[0].starts_with("insufficient: control failed"),
        "got {lines:?}"
    );
    assert!(
        fake.calls().is_empty(),
        "a failed control must emit and call nothing"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn remedy_table_covers_every_rule_and_probes_every_fileable_row() {
    for rule in RULES {
        assert_eq!(
            remedy(rule.name).shape,
            rule.name,
            "no remedy row for {}",
            rule.name
        );
    }
    for r in REMEDIES {
        assert_eq!(
            r.fileable,
            r.probe.is_some(),
            "{}: fileable rows carry a probe",
            r.shape
        );
        if let Some(p) = &r.probe {
            assert!(
                Regex::new(p.pattern).is_ok(),
                "{}: probe pattern compiles",
                r.shape
            );
        }
    }
    assert!(
        !remedy("no-such-shape").fileable,
        "an unknown shape never files"
    );
}

#[test]
fn report_renders_the_ranked_table() {
    let tmp = temp_root("report");
    let journal = tmp.join("events.jsonl");
    seed_journal(
        &journal,
        &[
            observed_row("longtext_arg", "j1", now_ts()),
            observed_row("longtext_arg", "j2", now_ts()),
            observed_row("longtext_arg", "j3", now_ts()),
            filed_row("longtext_arg", "x-rep1", now_ts(), "filed"),
        ],
    );
    let table = run_report(&journal, 28, false);
    assert!(table.contains("longtext_arg"), "got {table}");
    assert!(table.contains("x-rep1"), "got {table}");
    let json = run_report(&journal, 28, true);
    assert!(json.contains("\"jobs\": 3"), "got {json}");
    let _ = std::fs::remove_dir_all(&tmp);
}
