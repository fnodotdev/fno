// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use crate::evals::runner::{slot_taken_line, SLOT_QUEUED};
use crate::gate_probes::Run;
use serde_json::json;
use std::cell::RefCell;

const SHA: &str = "abcdef1234567890";
const SHA2: &str = "1234567890abcdef";

fn ok(stdout: &str) -> Option<Run> {
    Some(Run {
        ok: true,
        code: Some(0),
        stdout: stdout.into(),
        stderr: String::new(),
    })
}

struct World {
    dir: tempfile::TempDir,
    posts: RefCell<Vec<String>>,
    spawns: RefCell<Vec<Vec<String>>>,
    kills: RefCell<Vec<u32>>,
    adds: RefCell<Vec<String>>,
    real_git: bool,
    files: String,
    files_b: String,
    /// PR 7 sits in GitHub's auto-merge queue (`auto_merge` non-null).
    armed: bool,
    /// The state the combined-status read answers for the evals/gate
    /// context; empty means the context is absent.
    gate_status: String,
    /// Seconds before the tick's `now` that the status was last updated.
    gate_age_s: i64,
    /// The zai 5h window answer `real_room` would give; None is a failed
    /// probe.
    room: Option<bool>,
    disarms: RefCell<Vec<String>>,
    /// A PR head sha the real-git world answers instead of main's tip.
    head_override: RefCell<Option<String>>,
}

impl World {
    fn new(files: &str) -> World {
        let dir = tempfile::tempdir().unwrap();
        let bank = dir.path().join("evals/bank");
        std::fs::create_dir_all(&bank).unwrap();
        // g4 is a demoted gate golden with baseline grades: every head
        // run must leave it out, and its baseline must not turn a head red.
        for (id, tag) in [
            ("g1", GATE_TAG),
            ("g2", GOLDEN_TAG),
            ("g4", "gate, demoted"),
        ] {
            std::fs::write(
                    bank.join(format!("{id}.yaml")),
                    format!("id: {id}\ntier: capability\nprompt: p\ngrade:\n  - kind: file-exists\n    path: x\ntags: [{tag}]\n"),
                )
                .unwrap();
        }
        World::config(
                dir.path(),
                // daily_usd is pinned so the config ladder never serves a
                // machine's global budget to these tests: a big budget
                // launches a head where CI refuses one. The world declares
                // the zai row the operator config ships, so the default lane
                // pick resolves and a main run forms a baseline the way a
                // healthy day does; the fallback and no-room shapes carry
                // their own configs.
                "[[routing.models]]\nname = \"zai-flash\"\naccount = \"zai\"\nroute = \"zai/glm-5.3-flash\"\n\n[agents.profiles.role]\nlanes = []\n[evals.gate]\ndaily_usd = 15\n[evals.gate.lane_usd]\nzai-flash = 0.05\n",
            );
        World {
            dir,
            posts: RefCell::default(),
            spawns: RefCell::default(),
            kills: RefCell::default(),
            adds: RefCell::default(),
            real_git: false,
            files: files.into(),
            files_b: String::new(),
            armed: false,
            gate_status: String::new(),
            gate_age_s: 60,
            // The healthy window: a zai pick keeps its lane. The capped
            // and unreadable shapes set their own room.
            room: Some(true),
            disarms: RefCell::default(),
            head_override: RefCell::default(),
        }
    }

    /// A world with real git: the checkout detached at X while main sits
    /// ahead at Y, the stale-checkout shape this fix serves.
    fn new_git(files: &str) -> World {
        let mut w = World::new(files);
        w.real_git = true;
        let git = |args: &[&str]| -> std::process::Output {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(w.dir.path())
                .output()
                .expect("git runs in the test repo");
            assert!(
                out.status.success(),
                "git {args:?} failed: {} {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            out
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "t"]);
        git(&["add", "evals"]);
        git(&["commit", "-m", "x"]);
        let x = String::from_utf8_lossy(&git(&["rev-parse", "HEAD"]).stdout)
            .trim()
            .to_string();
        std::fs::write(
                w.dir.path().join("evals/bank/g3.yaml"),
                "id: g3\ntier: capability\nprompt: p\ngrade:\n  - kind: file-exists\n    path: x\ntags: [gate]\n",
            )
            .unwrap();
        git(&["add", "evals"]);
        git(&["commit", "-m", "y"]);
        git(&["checkout", "--detach", &x]);
        w
    }

    fn config(repo: &Path, text: &str) {
        std::fs::create_dir_all(repo.join(".fno")).unwrap();
        std::fs::write(repo.join(".fno/config.toml"), text).unwrap();
    }

    fn history(&self) -> PathBuf {
        self.dir.path().join("h/history.jsonl")
    }

    fn state(&self, f: impl FnOnce(&mut State)) {
        let dir = state_dir(&self.history());
        let mut state = load_state(&dir);
        f(&mut state);
        save_state(&dir, &state);
    }

    fn rows(&self, cohort: &str, task: &str, passes: [bool; 3]) {
        std::fs::create_dir_all(self.history().parent().unwrap()).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.history())
            .unwrap();
        for pass in passes {
            let row = json!({"task_id": task, "tier": "capability", "pass": pass,
                    "status": "graded", "variant": "v1", "experiment_id": cohort});
            writeln!(f, "{row}").unwrap();
        }
    }

    /// The same rows, stamped with the lane the run launched on: the
    /// gate reads a cohort's grades per lane.
    fn rows_lane(&self, cohort: &str, task: &str, lane: &str, passes: &[bool]) {
        std::fs::create_dir_all(self.history().parent().unwrap()).unwrap();
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.history())
            .unwrap();
        for pass in passes {
            let row = json!({"task_id": task, "tier": "capability", "pass": pass,
                    "status": "graded", "variant": "v1", "experiment_id": cohort,
                    "requested_lane": lane});
            writeln!(f, "{row}").unwrap();
        }
    }

    fn tick(&self, alive: bool, now: DateTime<Utc>) -> String {
        self.tick_as(alive, now, true)
    }

    fn tick_as(&self, alive: bool, now: DateTime<Utc>, can_launch: bool) -> String {
        self.drive(alive, now, |paths, deps| tick_with(paths, deps, can_launch))
    }

    fn drive<T>(
        &self,
        alive: bool,
        now: DateTime<Utc>,
        call: impl FnOnce(&Paths, &Deps) -> T,
    ) -> T {
        let run = |args: &[&str], _: &Path| -> Option<Run> {
            match args {
                ["git", "remote", ..] => ok("git@github.com:o/r.git\n"),
                ["git", "worktree", ..] if self.real_git => {
                    let out = std::process::Command::new("git")
                        .args(&args[1..])
                        .current_dir(self.dir.path())
                        .output()
                        .expect("git runs in the test repo");
                    if args.get(2) == Some(&"add") {
                        self.adds
                            .borrow_mut()
                            .push(args.get(4).map(|s| s.to_string()).unwrap_or_default());
                    }
                    Some(Run {
                        ok: out.status.success(),
                        code: out.status.code(),
                        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                    })
                }
                ["git", "rev-parse", "FETCH_HEAD"] if self.real_git => {
                    let out = std::process::Command::new("git")
                        .args(["rev-parse", "main"])
                        .current_dir(self.dir.path())
                        .output()
                        .expect("git runs in the test repo");
                    Some(Run {
                        ok: out.status.success(),
                        code: out.status.code(),
                        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                    })
                }
                ["git", "diff", "--quiet", ..] => Some(Run {
                    ok: false,
                    code: Some(1),
                    stdout: String::new(),
                    stderr: String::new(),
                }),
                ["git", "worktree", ..] => {
                    // Fallback mode: the gate reads the checkout bank.
                    Some(Run {
                        ok: false,
                        code: Some(1),
                        stdout: String::new(),
                        stderr: String::new(),
                    })
                }
                ["gh", "api", "--method", "POST", _, "-f", state, _, _, _, desc] => {
                    self.posts.borrow_mut().push(format!("{state} {desc}"));
                    ok("{}")
                }
                // The paginated pr_file_paths read asks one plain page
                // at a time; the ETag door may carry `-i`/`-H` flags in
                // the argv, so the arm finds the path token anywhere and
                // wraps the fixture into the rows the read parses.
                ["gh", "api", ..] if args.iter().any(|a| a.contains("/files?")) => {
                    let n = args
                        .iter()
                        .find(|a| a.contains("/pulls/"))
                        .and_then(|p| p.split("/pulls/").nth(1))
                        .and_then(|r| r.split('/').next())
                        .unwrap_or("7");
                    let text = if n == "8" { &self.files_b } else { &self.files };
                    let rows: Vec<Value> = text
                        .lines()
                        .filter(|l| !l.is_empty())
                        .map(|f| serde_json::json!({"filename": f}))
                        .collect();
                    ok(&Value::Array(rows).to_string())
                }
                ["gh", "api", ..] if args.iter().any(|a| a.contains("/status")) => {
                    if self.gate_status == "unread" {
                        return Some(Run {
                            ok: false,
                            code: Some(1),
                            stdout: String::new(),
                            stderr: String::new(),
                        });
                    }
                    // GitHub's REST commit-status states are lowercase.
                    let statuses = if self.gate_status.is_empty() {
                        Vec::new()
                    } else {
                        vec![
                            json!({"context": CONTEXT, "state": self.gate_status, "description": "fixture",
                                "updated_at": (now - chrono::Duration::seconds(self.gate_age_s)).to_rfc3339()}),
                        ]
                    };
                    ok(&json!({"statuses": statuses}).to_string())
                }
                // The listing rides the ETag door, whose spawn carries
                // flag words beside the path, so the arm finds the
                // endpoint token anywhere (the files/status arms above
                // take the same shape).
                ["gh", "api", ..] if args.iter().any(|a| a.contains("/pulls?")) => {
                    // The real-git world heads the PR at main, so the
                    // worktree add has a revision it can check out.
                    let head = if let Some(h) = self.head_override.borrow().clone() {
                        h
                    } else if self.real_git {
                        String::from_utf8_lossy(
                            &std::process::Command::new("git")
                                .args(["rev-parse", "main"])
                                .current_dir(self.dir.path())
                                .output()
                                .expect("rev-parse main")
                                .stdout,
                        )
                        .trim()
                        .to_string()
                    } else {
                        SHA.to_string()
                    };
                    let auto_merge = if self.armed {
                        json!({"merge_method": "squash"})
                    } else {
                        Value::Null
                    };
                    let mut prs = vec![json!({"number": 7,
                            "auto_merge": auto_merge,
                            "head": {"sha": head, "repo": {"full_name": "o/r"}}})];
                    if !self.files_b.is_empty() {
                        prs.push(json!({"number": 8,
                                "auto_merge": Value::Null,
                                "head": {"sha": SHA2, "repo": {"full_name": "o/r"}}}));
                    }
                    ok(&Value::Array(prs).to_string())
                }
                ["gh", "pr", "merge", n, "--disable-auto"] => {
                    self.disarms.borrow_mut().push(n.to_string());
                    ok("{}")
                }
                _ => ok("mainsha\n"),
            }
        };
        let spawn = |argv: &[String], _: &Path, _: &Path| -> Result<u32, String> {
            self.spawns.borrow_mut().push(argv.to_vec());
            Ok(4242)
        };
        let is_alive = move |_: u32| alive;
        let kill = |pid: u32| self.kills.borrow_mut().push(pid);
        let paths = Paths {
            history: &self.history(),
            fno_bin: "fno",
            repo: self.dir.path(),
            state_dir: state_dir(&self.history()),
            slots: state_dir(&self.history()),
            graph: None,
        };
        let room_v = self.room;
        let room_fn = move |_: &Path, _: DateTime<Utc>| room_v;
        let deps = Deps {
            run: &run,
            slot_run: &run,
            spawn: &spawn,
            alive: &is_alive,
            kill: &kill,
            room: &room_fn,
            now,
        };
        call(&paths, &deps)
    }

    /// A finished main run, so the head leg has its baseline.
    fn with_baseline(&self) {
        self.rows("base", "g1", [true, true, true]);
        self.rows("base", "g3", [true, true, true]);
        self.rows("base", "g4", [true, true, true]);
        let tried = format!(
            "gate-main-{}-{}",
            Utc::now().format("%Y-%m-%d"),
            route_hash(self.dir.path())
        );
        self.state(|s| {
            s.worker.baseline = Some("base".into());
            s.worker.main_tried = Some(tried);
        });
    }
}

#[test]
fn a_crate_head_runs_only_the_tasks_covering_it_and_an_uncovered_one_posts_nothing() {
    // (changed files, tasks the one launch must hold or None, statuses
    // posted: the queue's pending plus the launch's run-in-flight)
    let cases = [
        ("cli/x/a.rs\n", Some("--task c1 "), 2),
        ("skills/s\ncli/x/a.rs\n", Some("--task c1,g1 "), 2),
        ("cli/y/a.rs\n", None, 0),
        // No build runs here: a task that needs one is CI's, whether its
        // `covers:` names `crates/` or its grader calls cargo.
        ("crates/x/a.rs\n", None, 0),
        ("skills/s\ncrates/x/a.rs\n", Some("--task g1 "), 2),
    ];
    for (files, task_arg, posted) in cases {
        let w = World::new(files);
        std::fs::write(
                w.dir.path().join("evals/bank/c1.yaml"),
                "id: c1\ntier: regression\ngrade:\n  - kind: file-exists\n    path: x\ncovers: [\"cli/x/\"]\n",
            )
            .unwrap();
        for (id, rest) in [
            (
                "b1",
                "  - kind: file-exists\n    path: x\ntags: [gate]\ncovers: [\"crates/x/\"]\n",
            ),
            (
                "b2",
                "  - kind: exit\n    command: \"cargo test\"\n    expect: 0\ntags: [gate]\n",
            ),
        ] {
            std::fs::write(
                w.dir.path().join(format!("evals/bank/{id}.yaml")),
                format!("id: {id}\ntier: regression\ngrade:\n{rest}"),
            )
            .unwrap();
        }
        w.with_baseline();
        // The covering task grades only when the baseline answers it too.
        w.rows("base", "c1", [true, true, true]);
        w.tick(true, Utc::now());
        let spawns = w.spawns.borrow();
        let argv = spawns.first().map(|a| a.join(" ")).unwrap_or_default();
        match task_arg {
            Some(arg) => assert!(argv.contains(arg), "{files}: {argv}"),
            None => assert!(spawns.is_empty(), "{files}: {argv}"),
        }
        let posts = w.posts.borrow();
        assert_eq!(posts.len(), posted, "{files}: {posts:?}");
    }

    // The live bank keeps to it too: the gate selects by tag and by `covers:`,
    // so no task it can reach may need a compile on the daemon's machine.
    let bank = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/bank");
    let tasks = crate::evals::bank::discover_bank(&bank).unwrap();
    let reached: Vec<_> = tasks
        .iter()
        .filter(|t| {
            !t.covers.is_empty()
                || t.tags
                    .iter()
                    .any(|tag| [GATE_TAG, GOLDEN_TAG, LEAD_TAG].contains(&tag.as_str()))
        })
        .collect();
    assert!(!reached.is_empty(), "the live bank holds gate tasks");
    let building: Vec<&str> = reached
        .iter()
        .filter(|t| needs_build(t))
        .map(|t| t.id.as_str())
        .collect();
    assert!(building.is_empty(), "move to a CI test: {building:?}");
}

// The skill cases run only by hand, on a named lane. Every automatic run reads
// `evals/bank` through `discover_bank`, and a PR run starts on a gated path.
#[test]
fn the_skill_cases_are_proved_and_no_automatic_run_reaches_them() {
    use crate::evals::{bank::discover_bank, failure_types};
    const BANK: &str = "evals/fixtures/metrics/skill-cases/bank";
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bank = repo.join(BANK);
    let cases = discover_bank(&bank).unwrap();
    assert_eq!(cases.len(), 12);
    let catalog = failure_types::Catalog::load(&bank).unwrap();
    let failures: Vec<String> = failure_types::prove(&catalog, &cases, &bank)
        .into_values()
        .flat_map(|proof| proof.failures)
        .collect();
    assert!(failures.is_empty(), "{failures:?}");

    let live = discover_bank(&repo.join("evals/bank")).unwrap();
    for case in &cases {
        // Only a golden runs in the sealed tree, which drops its answers.
        assert!(case.golden.is_some(), "{} is not sealed", case.id);
        assert!(live.iter().all(|t| t.id != case.id), "{}", case.id);
        let file = format!("{BANK}/{}.yaml", case.id);
        assert!(!touches_gated_path(&[file.as_str()]), "{file}");
    }
}

#[test]
fn a_tier_file_no_golden_covers_is_named_in_the_status_and_a_covered_one_is_not() {
    for (cover, named) in [("crates/x/", true), ("skills/x/", false)] {
        let w = World::new("skills/x/SKILL.md\n");
        std::fs::write(
            w.dir.path().join("evals/bank/c1.yaml"),
            format!("id: c1\ntier: regression\ngrade:\n  - kind: file-exists\n    path: x\ncovers: [\"{cover}\"]\n"),
        )
        .unwrap();
        w.with_baseline();
        w.tick(true, Utc::now());
        let posts = w.posts.borrow().join("\n");
        let note = "no golden covers: skills/x/SKILL.md";
        assert_eq!(posts.contains(note), named, "{cover}: {posts}");
    }
}

#[test]
fn the_head_leg_reads_the_bank_at_the_head_sha_not_the_checkout() {
    let w = World::new_git("skills/x/SKILL.md\n");
    let y = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .args(["rev-parse", "main"])
            .current_dir(w.dir.path())
            .output()
            .unwrap()
            .stdout,
    )
    .trim()
    .to_string();
    w.with_baseline();
    w.tick(true, Utc::now());
    let spawns = w.spawns.borrow();
    assert_eq!(spawns.len(), 1, "one head launch");
    let argv = spawns[0].join(" ");
    assert!(argv.contains("--task g1,g3"), "{argv}");
    assert!(argv.contains("--bank"), "{argv}");
    assert!(argv.contains(&format!("--ref {y}")), "{argv}");
    assert_eq!(w.adds.borrow().len(), 1, "one worktree add");
    drop(spawns);
    // An add killed before it wrote `HEAD` leaves a bare `.git` file and a
    // locked record: only a real repo shows that git refuses to remove it and
    // that the next head still gets its checkout.
    let git = |args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(w.dir.path())
            .output()
            .expect("git runs in the test repo");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    let slot = dir_of(&w).join("ref-head");
    let record = w.dir.path().join(".git/worktrees/ref-head");
    std::fs::rename(record.join("HEAD"), record.join("HEAD.lock")).unwrap();
    std::fs::remove_file(record.join("index")).unwrap();
    std::fs::write(record.join("locked"), "initializing").unwrap();
    std::fs::remove_dir_all(slot.join("evals")).unwrap();
    git(&["commit", "--allow-empty", "-m", "z"]);
    git(&["branch", "-f", "main", "HEAD"]);
    let z = git(&["rev-parse", "main"]);
    w.state(|s| {
        s.head_run = None;
        s.heads.clear();
    });
    w.tick(true, Utc::now());
    assert_eq!(
        w.adds.borrow().len(),
        2,
        "the half-written slot was rebuilt"
    );
    assert_eq!(w.spawns.borrow().len(), 2, "the new head launched");
    assert_eq!(
        git(&["-C", &slot.to_string_lossy(), "rev-parse", "HEAD"]),
        z
    );
    // A head whose object this repo never fetched: the add fails, the slot
    // does not claim the missing sha, and nothing posts success for it.
    let absent = "0123456789abcdef0123456789abcdef01234567";
    *w.head_override.borrow_mut() = Some(absent.into());
    let posted = w.posts.borrow().len();
    w.state(|s| {
        s.head_run = None;
        s.heads.clear();
    });
    w.tick(true, Utc::now());
    assert_eq!(
        w.adds.borrow().len(),
        3,
        "the add was tried at the absent head"
    );
    let seated = std::process::Command::new("git")
        .args(["-C", &slot.to_string_lossy(), "rev-parse", "HEAD"])
        .output()
        .expect("git runs");
    assert_ne!(String::from_utf8_lossy(&seated.stdout).trim(), absent);
    assert!(
        !w.posts
            .borrow()
            .iter()
            .skip(posted)
            .any(|p| p.starts_with("success")),
        "{:?}",
        w.posts.borrow()
    );
}

/// A head slot that fails its checkout is tried once an hour, not once a
/// head. Heads still grade with the checkout's bank meanwhile, and one notice
/// names the folder until a checkout lands.
#[test]
fn a_failed_head_slot_is_tried_once_an_hour_and_heads_still_grade() {
    let w = World::new_git("skills/s\n");
    w.with_baseline();
    let slot = dir_of(&w).join("ref-head");
    let store = w.dir.path().join("questions.jsonl");
    // The head is a sha git cannot check out.
    *w.head_override.borrow_mut() = Some("0123456789abcdef0123456789abcdef01234567".into());
    // Noon, so three hours of passes stay inside the baseline's day.
    let start = Utc::now()
        .date_naive()
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_utc();
    let mut seen = State::default();
    // The checkouts tried and the head runs launched so far.
    let mut pass = |after_s: i64| {
        let now = start + chrono::Duration::seconds(after_s);
        w.state(|s| s.head_run = None);
        w.tick(true, now);
        seen.slot_retry = load_state(&dir_of(&w)).slot_retry;
        w.drive(true, now, |p, _| {
            alarms(&store, p, &mut seen, now.timestamp())
        });
        (w.adds.borrow().len(), w.spawns.borrow().len())
    };

    assert_eq!(pass(0), (1, 1), "the head grades without its checkout");
    let launched = w.spawns.borrow().last().unwrap().join(" ");
    assert!(!launched.contains("--bank"), "{launched}");
    assert_eq!(open_keys(&store), [SLOT_KEY]);
    let notice = crate::fleet_task::open_tasks(&store).unwrap().remove(0);
    assert!(
        notice.text.contains(&slot.display().to_string()),
        "{notice:?}"
    );

    assert_eq!(pass(SLOT_RETRY_S - 60), (1, 2), "no try inside the hour");
    assert_eq!(pass(SLOT_RETRY_S + 60), (2, 3), "one try after it");
    assert_eq!(open_keys(&store), [SLOT_KEY], "still one notice");

    *w.head_override.borrow_mut() = None;
    assert_eq!(pass(2 * SLOT_RETRY_S + 120), (3, 4));
    let launched = w.spawns.borrow().last().unwrap().join(" ");
    assert!(launched.contains("--bank"), "{launched}");
    assert!(open_keys(&store).is_empty(), "the notice closes");
}

#[test]
fn a_main_run_with_no_grade_keeps_its_cause_and_retries_up_to_the_cap() {
    let w = World::new("crates/x.rs\n");
    let dir = state_dir(&w.history());
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(MAIN_LOG), "Error: unknown lane\n\n").unwrap();
    // Early in the day: the cohort names the date, so a clock past 21:00 UTC
    // crosses midnight here and the tries count starts over.
    let now = Utc::now()
        .date_naive()
        .and_hms_opt(1, 0, 0)
        .unwrap()
        .and_utc();
    let hour = chrono::Duration::seconds(MAIN_RETRY_S + 1);
    let at = |tries: i32| now + hour * tries;

    w.tick(true, now);
    w.tick(false, now);
    w.tick(false, now);
    let state = load_state(&dir);
    assert_eq!(w.spawns.borrow().len(), 1, "no retry before the wait ends");
    let failure = state.worker.main_failure.as_ref().unwrap();
    assert_eq!(
        failure.cause,
        "wrote no grade: 0 of 1 gate tasks (missing: g2): Error: unknown lane"
    );
    assert!(
        state.last_note.contains("unknown lane"),
        "{}",
        state.last_note
    );

    for tries in 1..=2 {
        w.tick(true, at(tries));
        w.tick(false, at(tries));
    }
    w.tick(true, at(3));
    assert_eq!(w.spawns.borrow().len(), MAIN_MAX_TRIES as usize + 1);
    let fallback = w.spawns.borrow()[MAIN_MAX_TRIES as usize].join(" ");
    assert!(fallback.contains("--lane claude-sonnet-5-5 "), "{fallback}");
    assert!(fallback.contains("-fallback"), "{fallback}");
    w.tick(false, at(3));
    w.tick(true, at(4));
    assert_eq!(
        w.spawns.borrow().len(),
        MAIN_MAX_TRIES as usize + 1,
        "one fallback per cohort"
    );
    let state = load_state(&dir);
    assert!(
        state.last_note.contains("gave up after 3 tries"),
        "{}",
        state.last_note
    );
    assert!(state.worker.baseline.is_none());

    let mut state = load_state(&dir);
    if let Some(run) = state.main_run.clone() {
        let seat = if run.seat == LEAD.name {
            &LEAD
        } else {
            &WORKER
        };
        assert!(matches!(
            clear_main(&mut state, seat),
            Err(GateRunError::MainRunning(_))
        ));
        state.main_run = None;
    }
    clear_main(&mut state, &LEAD).unwrap();
    assert!(
        state.worker.main_failure.is_some(),
        "lead clear leaves worker"
    );
    assert!(clear_main(&mut state, &WORKER)
        .unwrap()
        .contains("after 3 tries"));
    save_state(&dir, &state);
    w.tick(true, at(4));
    assert_eq!(
        w.spawns.borrow().len(),
        MAIN_MAX_TRIES as usize + 2,
        "a cleared give-up relaunches"
    );
}

#[test]
fn a_main_run_after_a_bank_change_resets_the_baseline_and_compares_nothing() {
    let w = World::new("crates/x.rs\n");
    let now = Utc::now()
        .date_naive()
        .and_hms_opt(1, 0, 0)
        .unwrap()
        .and_utc();
    w.state(|s| s.worker.baseline = Some("old".into()));
    w.tick(true, now);
    let cohort = load_state(&state_dir(&w.history()))
        .worker
        .main_tried
        .unwrap();
    std::fs::create_dir_all(w.history().parent().unwrap()).unwrap();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(w.history())
        .unwrap();
    for (cohort, rev, pass) in [("old", "aaa", true), (cohort.as_str(), "bbb", false)] {
        let row = json!({"task_id": "g2", "tier": "capability", "pass": pass,
                "status": "graded", "variant": "v1", "experiment_id": cohort, "bank_rev": rev});
        writeln!(f, "{row}").unwrap();
    }
    drop(f);
    w.tick(false, now);
    let state = load_state(&state_dir(&w.history()));
    assert_eq!(state.worker.baseline.as_deref(), Some(cohort.as_str()));
    assert!(!state_dir(&w.history())
        .join(format!("compare-{cohort}.json"))
        .exists());

    // Same-rev cohorts compare. The older baseline's window is 3/6, so
    // its newest-run pass is a flake and the regression call is withheld:
    // no failure node, and the note names the unstable side.
    let w = World::new("crates/x.rs\n");
    w.state(|s| s.worker.baseline = Some("old".into()));
    w.tick(true, now);
    let cohort = load_state(&state_dir(&w.history()))
        .worker
        .main_tried
        .unwrap();
    std::fs::create_dir_all(w.history().parent().unwrap()).unwrap();
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(w.history())
        .unwrap();
    let plan = [
        ("old", false),
        ("old", false),
        ("old", false),
        ("old", true),
        ("old", true),
        ("old", true),
        (cohort.as_str(), false),
        (cohort.as_str(), false),
        (cohort.as_str(), false),
    ];
    for (c, pass) in plan {
        let row = json!({"task_id": "g2", "tier": "capability", "pass": pass,
                "status": "graded", "variant": "v1", "experiment_id": c, "bank_rev": "bbb"});
        writeln!(f, "{row}").unwrap();
    }
    drop(f);
    w.tick(false, now);
    let state = load_state(&state_dir(&w.history()));
    assert!(
        state
            .last_note
            .contains("0 regressed against old; withheld as unstable in old: g2"),
        "{}",
        state.last_note
    );
}

#[test]
fn a_flaky_head_passes_a_stable_main_keeps_the_call_and_an_unstable_main_withholds_it() {
    let w = World::new("skills/x/SKILL.md\n");
    w.with_baseline();
    w.tick(true, Utc::now());
    let cohort = format!("gate-head-{}", short(SHA));
    w.rows(&cohort, "g1", [true, false, true]);
    w.tick(false, Utc::now());
    let post = w.posts.borrow().last().cloned().unwrap();
    assert!(post.contains("state=success"), "{post}");
    assert!(post.contains("1 now flaky: g1"), "{post}");

    let w = World::new("skills/x/SKILL.md\n");
    w.with_baseline();
    w.tick(true, Utc::now());
    w.rows(&cohort, "g1", [false, false, false]);
    w.tick(false, Utc::now());
    let post = w.posts.borrow().last().cloned().unwrap();
    assert!(post.contains("state=failure"), "{post}");
    assert!(post.contains("regressed over 3 runs: g1"), "{post}");

    // Main's newest run passed 3/3 but the day's fuller sample is 3/6: the
    // golden was already flaking on main, so its newest-run pass proves
    // nothing and the regression call is withheld.
    let w = World::new("skills/x/SKILL.md\n");
    w.with_baseline();
    w.rows("base", "g1", [false, false, false]);
    w.rows("base", "g1", [true, true, true]);
    w.tick(true, Utc::now());
    w.rows(&cohort, "g1", [false, false, false]);
    w.tick(false, Utc::now());
    let post = w.posts.borrow().last().cloned().unwrap();
    assert!(post.contains("state=success"), "{post}");
    assert!(
        post.contains("g1 unstable on main (3/6 under the 6/6 stability bar)"),
        "{post}"
    );

    // g1's grader passes a bad case, so its type is not proved and its
    // regression is no red. g2's type is in no list, so it is not proved here.
    for (bad, state, kept) in [
        ("ok", "state=success", vec![]),
        ("no", "state=failure", vec!["g1"]),
    ] {
        let w = World::new("skills/x/SKILL.md\n");
        let evals = w.dir.path().join("evals");
        std::fs::create_dir_all(evals.join("fixtures/metrics")).unwrap();
        std::fs::write(
            evals.join("bank/failure-types.yaml"),
            "cost_order: [c]\ntypes:\n  - {id: t1, cost: c, description: d}\n  - {id: t2, cost: c, description: d}\n",
        )
        .unwrap();
        let cases: String = (0..3)
            .map(|n| format!("  - {{id: g{n}, label: good, files: {{a: \"ok\"}}}}\n  - {{id: b{n}, label: bad, files: {{a: \"{bad}\"}}}}\n"))
            .collect();
        for (id, failure_type, tag) in [("g1", "t1", GATE_TAG), ("g2", "t2", GOLDEN_TAG)] {
            std::fs::write(
                evals.join(format!("bank/{id}.yaml")),
                format!("id: {id}\ntier: capability\nprompt: p\ngrade:\n  - kind: grep\n    path: a\n    pattern: ok\ntags: [{tag}]\ngolden:\n  source: {{kind: c, ref: r}}\n  expected: e\n  rule: r\n  failure_type: {failure_type}\n  outcome: failed\n"),
            )
            .unwrap();
            std::fs::write(
                evals.join(format!("fixtures/metrics/{id}.yaml")),
                format!("cases:\n{cases}"),
            )
            .unwrap();
        }
        w.with_baseline();
        w.tick(true, Utc::now());
        w.rows(&cohort, "g1", [false, false, false]);
        w.tick(false, Utc::now());
        let post = w.posts.borrow().last().cloned().unwrap();
        assert!(post.contains(state), "{post}");
        let proofs = std::fs::read_to_string(state_dir(&w.history()).join("proofs.json")).unwrap();
        let proofs: BTreeMap<String, Value> = serde_json::from_str(&proofs).unwrap();
        assert_eq!(proofs.into_keys().collect::<Vec<_>>(), kept);
    }
}

/// A gate world with a second gate task: two tasks let a test grade one
/// and miss the other.
fn world_with_g5() -> World {
    let w = World::new("skills/x/SKILL.md\n");
    std::fs::write(
        w.dir.path().join("evals/bank/g5.yaml"),
        "id: g5\ntier: capability\nprompt: p\ngrade:\n  - kind: file-exists\n    path: x\ntags: [gate]\n",
    )
    .unwrap();
    w
}

/// A two-task gate world whose run launched at `now` with `passes` graded
/// rows for g1 on the zai lane already in the cohort.
fn overrun_world(now: DateTime<Utc>, passes: &[bool]) -> World {
    let w = world_with_g5();
    w.with_baseline();
    w.tick(true, now);
    w.rows_lane(
        &format!("gate-head-{}", short(SHA)),
        "g1",
        "zai-flash",
        passes,
    );
    w
}

/// A g5 world whose first gate run launched and graded `passes` rows for
/// `task` on `lane` into `cohort`, then lost its run so the next tick
/// relaunches.
fn relaunch_after(cohort: &str, task: &str, lane: &str, passes: &[bool]) -> (World, DateTime<Utc>) {
    let w = world_with_g5();
    w.with_baseline();
    let now = Utc::now();
    w.tick(true, now);
    w.rows_lane(cohort, task, lane, passes);
    w.state(|s| {
        s.head_run = None;
        queue_head(s, SHA, now.timestamp());
    });
    (w, now)
}

#[test]
fn an_overrun_keeps_its_graded_tasks_and_reruns_only_the_missing_ones() {
    let now = Utc::now();
    // An overrun that completed new work keeps it: pending, naming the
    // grades that landed, and the head requeues for the missing task.
    let w = overrun_world(now, &[true, true, true]);
    w.tick(true, now + chrono::Duration::seconds(HEAD_LIMIT_S + 1));
    assert_eq!(*w.kills.borrow(), [4242]);
    let posts = w.posts.borrow();
    assert!(
        posts.iter().any(|p| p.contains("state=pending")
            && p.contains("graded 1 of 2 before the 20-minute limit")
            && p.contains("the missing 1")),
        "no resume post: {posts:?}"
    );
    drop(posts);
    let state = load_state(&dir_of(&w));
    assert_eq!(state.heads.get(SHA).map(String::as_str), Some(QUEUED));
    assert!(state.head_run.is_some(), "the head relaunches");

    // An overrun that graded nothing new is still red, and names the
    // clearing command.
    let w = overrun_world(now, &[true, true]);
    w.tick(true, now + chrono::Duration::seconds(HEAD_LIMIT_S + 1));
    assert_eq!(*w.kills.borrow(), [4242]);
    let post = w.posts.borrow().last().cloned().unwrap();
    assert!(post.contains("state=failure"), "{post}");
    assert!(post.contains("gate-retry abcdef123456"), "{post}");
    assert!(post.contains("Clear on "), "{post}");
    assert!(post.contains("20-minute limit"), "{post}");

    // A run that exited under the limit grades on its rows.
    let w = overrun_world(now, &[true, true, true]);
    w.rows_lane(
        &format!("gate-head-{}", short(SHA)),
        "g5",
        "zai-flash",
        &[true, true, true],
    );
    w.tick(false, now + chrono::Duration::seconds(HEAD_LIMIT_S + 600));
    assert!(w.kills.borrow().is_empty());
    let post = w.posts.borrow().last().cloned().unwrap();
    assert!(post.contains("state=success"), "{post}");

    // Behind another run: no limit runs, and nothing reads red.
    let now = Utc::now()
        .date_naive()
        .and_hms_opt(1, 0, 0)
        .unwrap()
        .and_utc();
    let w = overrun_world(now, &[]);
    let after = |s: i64| now + chrono::Duration::seconds(s);
    let queued = format!("{SLOT_QUEUED} 88; queuing\n");
    let log = |text: &str| std::fs::write(dir_of(&w).join(HEAD_LOG), text).unwrap();
    log(&queued);
    w.tick(true, after(2 * HEAD_LIMIT_S));
    assert!(w.kills.borrow().is_empty());
    assert!(!w.posts.borrow().iter().any(|p| p.contains("state=failure")));
    // It ends there: not run, so it goes again.
    w.tick(false, after(2 * HEAD_LIMIT_S));
    let posts = w.posts.borrow().clone();
    assert!(!posts.iter().any(|p| p.contains("state=failure")));
    assert!(posts
        .iter()
        .any(|p| p.contains("state=pending") && p.contains("not run")));
    assert_eq!(w.spawns.borrow().len(), 2);
    // The next run waits too, and its limit starts when it has the slot.
    let taken = 3 * HEAD_LIMIT_S;
    log(&format!(
        "{queued}{}\n",
        slot_taken_line(after(taken).timestamp())
    ));
    w.tick(true, after(taken + HEAD_LIMIT_S));
    assert!(w.kills.borrow().is_empty());
    w.tick(true, after(taken + HEAD_LIMIT_S + 1));
    assert_eq!(*w.kills.borrow(), [4242]);
    let post = w.posts.borrow().last().cloned().unwrap();
    assert!(post.contains("state=failure") && post.contains("20-minute limit"));

    // A requeued head relaunches with the tasks its cohort already graded
    // on the launch lane left out: g1 holds, g5 reruns, and the cohort,
    // lane and selection stay the run's own.
    let w = world_with_g5();
    w.with_baseline();
    let now = Utc::now();
    w.tick(true, now);
    let first = w.spawns.borrow().first().expect("first launch").join(" ");
    assert!(first.contains("--task g1,g5 "), "{first}");
    let lane = first
        .split("--lane ")
        .nth(1)
        .and_then(|rest| rest.split(' ').next())
        .unwrap_or_default()
        .to_string();
    assert_eq!(lane, "zai-flash");
    let cohort = format!("gate-head-{}", short(SHA));
    w.rows_lane(&cohort, "g1", &lane, &[true, true, true]);
    w.state(|s| {
        s.head_run = None;
        queue_head(s, SHA, now.timestamp());
    });
    w.tick(true, now + chrono::Duration::seconds(60));
    let spawns = w.spawns.borrow();
    assert_eq!(spawns.len(), 2, "{spawns:?}");
    let second = spawns.get(1).expect("the relaunch").join(" ");
    assert!(second.contains("--task g5 "), "{second}");
    assert!(second.contains(&format!("--cohort {cohort} ")), "{second}");
    assert!(second.contains(&format!("--lane {lane} ")), "{second}");
    drop(spawns);
    let state = load_state(&dir_of(&w));
    let run = state.head_run.expect("relaunch seats a run");
    assert!(run.tasks.contains(&"g1".to_string()) && run.tasks.contains(&"g5".to_string()));
    assert_eq!(run.tasks.len(), 2, "the run keeps the whole selection");
    assert_eq!(run.graded_at_launch, 1);
    assert_eq!(run.lane, lane);

    // Grades on another lane are not this run's sample: the relaunch
    // carries the whole selection again.
    let (w2, now) = relaunch_after(&cohort, "g1", "nemochonk", &[true, true, true]);
    w2.tick(true, now + chrono::Duration::seconds(60));
    let second = w2.spawns.borrow().get(1).expect("the relaunch").join(" ");
    assert!(second.contains("--task g1,g5 "), "{second}");

    // A rerun that adds no grade for the short task ends the loop: no
    // progress reads red, and the head is not queued again.
    let (w3, now) = relaunch_after(&cohort, "g1", &lane, &[true]);
    w3.tick(true, now + chrono::Duration::seconds(60));
    w3.tick(false, now + chrono::Duration::seconds(120));
    let post = w3.posts.borrow().last().cloned().unwrap();
    assert!(
        post.contains("state=failure") && post.contains("no new grade for g1"),
        "{post}"
    );
    let state = load_state(&dir_of(&w3));
    assert_ne!(state.heads.get(SHA).map(String::as_str), Some(QUEUED));
}

#[test]
fn a_verdict_reads_the_whole_selection() {
    // The verdict reads the whole selection: a task holding a pass but
    // short of REPEATS grades requeues for a full sample instead of
    // grading on it, on the compare path as much as the pass-rate path,
    // and the red buckets keep their refusals.
    let now = Utc::now();
    let cohort = format!("gate-head-{}", short(SHA));
    for (g5, want, requeues, covered) in [
        (&[true][..], "under 3 grades for g5", true, false),
        (&[true, true, true][..], "graded 2 of 2", false, false),
        (
            &[false, false, false][..],
            "always fails at this head over 3 runs: g5",
            false,
            false,
        ),
        (&[true][..], "under 3 grades for g5", true, true),
    ] {
        let w = overrun_world(now, &[true, true, true]);
        if covered {
            w.rows("base", "g5", [true, true, true]);
        }
        w.rows_lane(&cohort, "g5", "zai-flash", g5);
        w.tick(false, now + chrono::Duration::seconds(60));
        let hit = {
            let posts = w.posts.borrow();
            if requeues {
                posts.iter().any(|p| p.contains(want))
            } else {
                posts.last().is_some_and(|p| p.contains(want))
            }
        };
        assert!(hit, "{want}");
        let state = load_state(&dir_of(&w));
        assert_eq!(
            state.heads.get(SHA).map(String::as_str) == Some(QUEUED),
            requeues,
            "{want}"
        );
    }
}

#[test]
fn a_refused_head_launches_nothing_and_red_names_its_clearing_key() {
    let w = World::new("skills/x/SKILL.md\n");
    w.with_baseline();
    let now = Utc::now();
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(w.history())
        .unwrap();
    for _ in 0..400 {
        let row = json!({"task_id": "z", "tier": "capability", "pass": true, "status": "graded",
                "experiment_id": "gate-main-old", "ts": now.to_rfc3339(), "lane": {"name": "zai-flash"}});
        writeln!(f, "{row}").unwrap();
    }
    w.tick(true, now);
    assert!(w.spawns.borrow().is_empty());
    let post = w.posts.borrow().last().cloned().unwrap();
    assert!(post.contains("state=failure"), "{post}");
    assert!(post.contains("evals.gate.daily_usd"), "{post}");

    // An undeclared head lane is refused before launch too. The head never
    // reroutes, and the clearing hint leads the status text.
    let mut lane = World::new("skills/x/SKILL.md\n");
    lane.room = None;
    World::config(lane.dir.path(), "[evals.gate]\nlane = \"no-such-lane\"\n");
    lane.with_baseline();
    lane.tick(true, Utc::now());
    assert!(lane.spawns.borrow().is_empty(), "no doomed launch");
    let post = lane.posts.borrow().last().cloned().unwrap();
    assert!(
        post.contains("description=head lane refused, clear by declaring it in routing.models"),
        "clearing hint leads the description: {post}"
    );
    assert!(post.contains("unknown lane 'no-such-lane'"), "{post}");
}

#[test]
fn a_baseline_that_predates_the_head_tasks_own_grades_not_red() {
    let w = World::new("skills/x/SKILL.md\n");
    w.with_baseline();
    w.tick(true, Utc::now());
    assert_eq!(w.spawns.borrow().len(), 1, "head launched");
    // The baseline's rows vanish mid-run (a reaped history answers
    // this), but the head wrote passing rows: the head grades on its
    // own pass rate instead of waiting for a covering baseline.
    let kept: Vec<String> = std::fs::read_to_string(w.history())
        .unwrap()
        .lines()
        .filter(|l| !l.contains("\"experiment_id\":\"base\""))
        .map(String::from)
        .collect();
    std::fs::write(w.history(), kept.join("\n") + "\n").unwrap();
    let cohort = format!("gate-head-{}", short(SHA));
    w.rows(&cohort, "g1", [true, true, true]);
    w.tick(false, Utc::now());
    let posts = w.posts.borrow();
    let post = posts.last().cloned().unwrap();
    assert!(post.contains("state=success"), "{post}");
    assert!(post.contains("own pass rate"), "{post}");
    drop(posts);
    let state = load_state(&dir_of(&w));
    assert_eq!(state.heads.get(SHA).map(String::as_str), Some(DONE));
    assert!(state.head_run.is_none(), "the verdict settles the head");

    // A head whose own run wrote nothing with no covering baseline has
    // no grade to show: red, retryable through gate-retry.
    let w2 = World::new("skills/x/SKILL.md\n");
    w2.with_baseline();
    w2.tick(true, Utc::now());
    let kept: Vec<String> = std::fs::read_to_string(w2.history())
        .unwrap()
        .lines()
        .filter(|l| !l.contains("\"experiment_id\":\"base\""))
        .map(String::from)
        .collect();
    std::fs::write(w2.history(), kept.join("\n") + "\n").unwrap();
    w2.tick(false, Utc::now());
    let post = w2.posts.borrow().last().cloned().unwrap();
    assert!(post.contains("state=failure"), "{post}");
    assert!(post.contains("no grade"), "{post}");
}

fn dir_of(w: &World) -> PathBuf {
    state_dir(&w.history())
}

// ── the settle lock ────────────────────────────────────────────────────

/// Two graders, one finished run: the daemon settles a run whose grading
/// tick loaded state before the settle saved. The second grader holds a
/// stale clone with `head_run` still set; the lock admits the first and
/// the second re-reads state under the lock and finds nothing, so the
/// verdict posts once.
#[test]
fn a_second_grader_holding_a_stale_state_never_reposts_a_settled_run() {
    let w = World::new("skills/x/SKILL.md\n");
    w.with_baseline();
    let cohort = format!("gate-head-{}", short(SHA));
    w.rows(&cohort, "g1", [true, true, true]);
    let now = Utc::now();
    w.state(|s| {
        s.head_run = Some(HeadRun {
            pr: 7,
            sha: SHA.into(),
            cohort: cohort.clone(),
            pid: 4242,
            started: (now - chrono::Duration::seconds(30)).timestamp(),
            tasks: vec!["g1".into()],
            skipped: Vec::new(),
            uncovered: Vec::new(),
            graded_at_launch: 0,
            scored_at_launch: 0,
            lane: String::new(),
        });
    });
    let posts = RefCell::new(Vec::<String>::new());
    let run = |args: &[&str], _: &Path| -> Option<Run> {
        match args {
            ["gh", "api", "--method", "POST", _, "-f", _, _, _, _, _] => {
                posts.borrow_mut().push("posted".into());
                ok("{}")
            }
            _ => ok("{}"),
        }
    };
    let is_alive = |_: u32| false;
    let noop_kill = |_: u32| {};
    let noop_room = |_: &Path, _: DateTime<Utc>| Some(true);
    let deps = Deps {
        run: &run,
        slot_run: &run,
        spawn: &|_, _, _| Ok(0),
        alive: &is_alive,
        kill: &noop_kill,
        room: &noop_room,
        now,
    };
    let paths = Paths {
        history: &w.history(),
        fno_bin: "fno",
        repo: w.dir.path(),
        state_dir: dir_of(&w),
        slots: dir_of(&w),
        graph: None,
    };
    let slug = "o/r";
    let prs = vec![Pr {
        number: 7,
        sha: SHA.into(),
        armed: false,
    }];
    let mut state = load_state(&paths.state_dir);
    settle_head_run(&paths, &deps, &mut state, slug, &prs);
    assert_eq!(posts.borrow().len(), 1, "the first grader posts");
    let settled = load_state(&paths.state_dir);
    assert!(settled.head_run.is_none(), "the run cleared");

    // The racing grader loaded state before the settle saved. Its stale
    // clone still carries the run; the lock is free now (the first
    // grader released), so it acquires, re-reads, and finds nothing.
    let mut stale = load_state(&paths.state_dir);
    stale.head_run = Some(HeadRun {
        pr: 7,
        sha: SHA.into(),
        cohort: cohort.clone(),
        pid: 4242,
        started: (now - chrono::Duration::seconds(30)).timestamp(),
        tasks: vec!["g1".into()],
        skipped: Vec::new(),
        uncovered: Vec::new(),
        graded_at_launch: 0,
        scored_at_launch: 0,
        lane: String::new(),
    });
    settle_head_run(&paths, &deps, &mut stale, slug, &prs);
    assert_eq!(posts.borrow().len(), 1, "the stale grader must not repost");
    // And it synced: the stale clone's run is gone after the re-read.
    assert!(stale.head_run.is_none());
}

// ── one machine owns a head's evals/gate status ──────────────────────

/// A machine that first sees a head carrying another machine's status
/// yields it: no post, no run. A pending past two hours is taken over, an
/// unread status leaves the head for the next tick, and a head this machine
/// queued yields too once a finished status lands before its launch.
#[test]
fn a_head_another_machine_posted_is_yielded_and_never_overwritten() {
    let now = Utc::now();
    for state in ["success", "pending", "unread"] {
        let mut w = World::new("skills/x/SKILL.md\n");
        w.with_baseline();
        w.gate_status = state.into();
        w.tick(true, now);
        assert!(
            w.posts.borrow().is_empty(),
            "{state}: {:?}",
            w.posts.borrow()
        );
        assert!(w.spawns.borrow().is_empty(), "{state}");
        let held = load_state(&dir_of(&w)).heads.get(SHA).cloned();
        match state {
            "unread" => assert_eq!(held, None),
            _ => assert_eq!(held.as_deref(), Some(ELSEWHERE), "{state}"),
        }
    }

    // A pending the owner posted over two hours ago is taken over.
    let mut w = World::new("skills/x/SKILL.md\n");
    w.with_baseline();
    w.gate_status = "pending".into();
    w.gate_age_s = STALE_ELSEWHERE_S + 3600;
    w.tick(true, now);
    let posts = w.posts.borrow().join("\n");
    assert!(posts.contains("run in flight"), "{posts}");
    assert_eq!(w.spawns.borrow().len(), 1);

    // A head queued here whose status another machine finished meanwhile
    // yields at launch; an unread status keeps it queued.
    let mut w = World::new("skills/x/SKILL.md\n");
    w.with_baseline();
    w.tick_as(true, now, false);
    assert_eq!(w.posts.borrow().len(), 1, "queued pending only");
    w.gate_status = "unread".into();
    w.tick(true, now);
    assert_eq!(
        load_state(&dir_of(&w)).heads.get(SHA).map(String::as_str),
        Some(QUEUED)
    );
    w.gate_status = "success".into();
    w.tick(true, now);
    assert_eq!(w.posts.borrow().len(), 1, "{:?}", w.posts.borrow());
    assert!(w.spawns.borrow().is_empty());
    assert_eq!(
        load_state(&dir_of(&w)).heads.get(SHA).map(String::as_str),
        Some(ELSEWHERE)
    );
}

/// `gate-retry` queues a held head and marks it, so it launches here
/// whatever the live status reads, and the launch clears the mark.
#[test]
fn gate_retry_runs_a_yielded_head_here() {
    let now = Utc::now();
    let mut w = World::new("skills/x/SKILL.md\n");
    w.with_baseline();
    w.gate_status = "success".into();
    w.tick(true, now);
    assert!(w.spawns.borrow().is_empty());
    w.state(|s| {
        queue_head(s, SHA, now.timestamp());
        s.retried.insert(SHA.into());
    });
    w.tick(true, now);
    assert_eq!(w.spawns.borrow().len(), 1);
    let posts = w.posts.borrow().join("\n");
    assert!(posts.contains("run in flight"), "{posts}");
    assert!(load_state(&dir_of(&w)).retried.is_empty());
}

// ── the disarm sweep ─────────────────────────────────────────────────

/// An armed PR whose gate reads ungreen comes out of the queue: the
/// ruleset requires only stacked-base-guard, so the queue would merge
/// past the gate (FAILURE and PENDING alike).
#[test]
fn an_armed_pr_with_an_ungreen_gate_disarms() {
    for (state, word) in [("failure", "red"), ("pending", "pending")] {
        let mut w = World::new("docs/x.md");
        w.with_baseline();
        w.armed = true;
        w.gate_status = state.into();
        let note = w.tick(true, Utc::now());
        assert_eq!(
            w.disarms.borrow().as_slice(),
            &["7".to_string()],
            "{state}: {note}"
        );
        assert!(note.contains("disarmed pr 7"), "{state}: {note}");
        assert!(note.contains(&format!("({word}")), "{state}: {note}");
    }
}

#[test]
fn a_capped_zai_lane_falls_back_to_the_fixed_sonnet_lane() {
    // The probe reads no room in both worlds, so the lane moves. The
    // fallback is the fixed sonnet lane: never the first claude
    // inventory row, which can be opus.
    for (config, banned) in [
            (
                "[[routing.models]]\nname = \"zai-flash\"\naccount = \"zai\"\nroute = \"zai/glm-5.3-flash\"\n\n[[routing.models]]\nname = \"claude-opus\"\naccount = \"claude\"\nroute = \"claude/opus-5\"\n\n[[routing.models]]\nname = \"claude-sonnet\"\naccount = \"claude\"\nroute = \"claude/sonnet-5\"\n\n[agents.profiles.role]\nlanes = []\n",
                "claude-opus",
            ),
            (
                "[[routing.models]]\nname = \"zai-flash\"\naccount = \"zai\"\nroute = \"zai/glm-5.3-flash\"\n\n[agents.profiles.role]\nlanes = []\n",
                "",
            ),
        ] {
            let mut w = World::new("skills/x/SKILL.md\n");
            w.room = None;
            World::config(w.dir.path(), config);
            w.with_baseline();
            w.tick(true, Utc::now());
            let spawns = w.spawns.borrow();
            assert_eq!(spawns.len(), 1, "the head launched on the fallback");
            let argv = spawns[0].join(" ");
            assert!(argv.contains("--lane claude-sonnet-5-5 "), "{argv}");
            if !banned.is_empty() {
                assert!(!argv.contains(banned), "{argv}");
            }
        }
}

#[test]
fn gate_run_seats_a_head_now_and_queues_one_behind_a_busy_slot() {
    let mut w = World::new("skills/s\n");
    w.files_b = "skills/t\n".into();
    w.with_baseline();
    let now = Utc::now();
    let run = |prefix: &str, can_launch: bool| {
        w.drive(true, now, |p, d| run_head_with(p, d, prefix, can_launch))
    };
    assert_eq!(
        run("zzzzzzz", true).unwrap_err(),
        GateRunError::NoPr("zzzzzzz".into())
    );
    assert!(run(&SHA[..7], true).unwrap().ends_with("launched"));
    assert_eq!(w.spawns.borrow().len(), 1);
    assert!(run(&SHA[..7], true).unwrap().ends_with("already running"));
    let behind = run(&SHA2[..7], true).unwrap();
    assert!(behind.contains("queued behind"), "{behind}");
    assert_eq!(w.spawns.borrow().len(), 1, "one head run at a time");
    // One pass owns the state at a time: while a holder has the gate, every
    // other pass skips instead of saving a clone that predates its write.
    let held = GateLock::try_acquire(&dir_of(&w)).expect("the gate is free");
    assert_eq!(
        run(&SHA[..7], true).unwrap_err(),
        GateRunError::Busy,
        "gate-run waits for the holder"
    );
    assert!(w.tick(true, now).starts_with("gate busy"));
    assert_eq!(
        w.drive(true, now, |p, d| daemon_settle_with(p, d)),
        "gate busy"
    );
    drop(held);
    assert!(GateLock::try_acquire(&dir_of(&w)).is_some());
}

// ── the alarms ─────────────────────────────────────────────────────────

fn open_keys(store: &Path) -> Vec<String> {
    crate::fleet_task::open_tasks(store)
        .unwrap()
        .into_iter()
        .map(|t| t.key)
        .collect()
}

/// Three terminal no-result posts in a row page; a pending post between
/// them is neither, and a graded head clears the page. A head leg that holds
/// one shape for 30 minutes pages too.
#[test]
fn the_gate_pages_on_a_no_result_streak_and_on_a_stalled_head_leg() {
    no_result_streak_pages_and_a_graded_head_clears_it();
    stall_pages_at_30_minutes_and_a_move_clears_it();
}

fn no_result_streak_pages_and_a_graded_head_clears_it() {
    let w = World::new("skills/x/SKILL.md\n");
    let store = w.dir.path().join("questions.jsonl");
    let now = Utc::now().timestamp();
    let mut st = State::default();
    let nores = no_result(SHA, "no grade: g1");
    w.drive(true, Utc::now(), |p, _| {
        st.note_terminal(SHA, "failure", &nores);
        st.note_terminal(SHA, "pending", "queued for the gate goldens");
        st.note_terminal(SHA2, "failure", &nores);
        // The same head failing again is one head, not a third.
        st.note_terminal(SHA2, "failure", &nores);
        alarms(&store, p, &mut st, now);
        assert!(open_keys(&store).is_empty(), "two heads is not a streak");
        st.note_terminal("fedcba9876543210", "failure", &nores);
        alarms(&store, p, &mut st, now);
        assert_eq!(open_keys(&store), [STREAK_KEY]);
        st.note_terminal(SHA, "failure", "regressed over 3 runs: g1");
        alarms(&store, p, &mut st, now);
        assert!(open_keys(&store).is_empty(), "a graded red resets it");
    });
}

/// A head leg holding one shape with a head still owed a verdict pages at
/// 30 minutes, and moves clear it.
fn stall_pages_at_30_minutes_and_a_move_clears_it() {
    let w = World::new("skills/x/SKILL.md\n");
    let store = w.dir.path().join("questions.jsonl");
    let t0 = Utc::now().timestamp();
    let mut st = State::default();
    st.heads.insert(SHA.into(), QUEUED.into());
    w.drive(true, Utc::now(), |p, _| {
        alarms(&store, p, &mut st, t0);
        alarms(&store, p, &mut st, t0 + 29 * 60);
        assert!(open_keys(&store).is_empty());
        alarms(&store, p, &mut st, t0 + 31 * 60);
        assert_eq!(open_keys(&store), [STALL_KEY]);
        st.heads.insert(SHA.into(), DONE.into());
        alarms(&store, p, &mut st, t0 + 32 * 60);
        assert!(open_keys(&store).is_empty());
        // An idle gate owes nothing, however long it sits.
        alarms(&store, p, &mut st, t0 + 5 * 3600);
        assert!(open_keys(&store).is_empty());
        // A live main baseline holds the head leg by design.
        st.heads.insert(SHA.into(), QUEUED.into());
        st.main_run = Some(MainRun {
            cohort: "gate-main".into(),
            pid: 1,
            started: t0,
            seat: String::new(),
        });
        alarms(&store, p, &mut st, t0 + 6 * 3600);
        alarms(&store, p, &mut st, t0 + 7 * 3600);
        assert!(
            open_keys(&store).is_empty(),
            "no stall during a live main run"
        );
    });
}

/// Both reads of the history agree on a row: every field but `reason`
/// survives, and a torn line loses only itself. The backward read passes a
/// later row of another cohort.
#[test]
fn the_history_reads_give_each_row_whole_but_for_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let history = dir.path().join("history.jsonl");
    let row = |cohort: &str, task: &str| {
        json!({"task_id": task, "experiment_id": cohort, "duration_s": 1.5,
            "lane": {"name": "zai"}, "obs": {"worker_started": false, "reason": "kept"}})
    };
    let (old, new) = (row("gate-capability-1", "a"), row("gate-capability-2", "b"));
    let main = row("gate-main-1", "names gate-capability-3");
    let mut long = new.clone();
    long.as_object_mut()
        .unwrap()
        .insert("reason".into(), json!("a \"quoted\" line\nand {braces}"));
    std::fs::write(
        &history,
        format!("{old}\n{long}\n{{\"task_id\": \"to\n{main}\n"),
    )
    .unwrap();

    let last = |cohort: &str| newest_row(&history, cohort, |_| true);
    assert_eq!(last("gate-capability-"), Some(new.clone()));
    assert_eq!(last("gate-lead-"), None);
    assert_eq!(history_rows(&history, &["gate-"]), [old, new.clone(), main]);
    // A grade parses the rows of its own cohorts and no other row.
    assert_eq!(history_rows(&history, &["gate-capability-2"]), [new]);
    let grades = cohort_rows(&history, &["gate-capability-1", "gate-capability-2"]);
    let tasks: Vec<&str> = grades.iter().map(|r| r.task_id.as_str()).collect();
    assert_eq!(tasks, ["a", "b"]);
}
