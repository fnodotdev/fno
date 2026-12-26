//! Integration tests for `fno-agent finalize` (control-plane step 6,
//! ab-f8e5f214): the terminal-only side-effect writer.
//!
//! These drive the REAL built binary against a hermetic temp env. The
//! cost/ledger legs are native now, so the run row is read from the event
//! store instead of stubbed `fno/cost/*` modules, and
//! `gh`/`fno`/`git` are shimmed on PATH where an assertion needs them:
//!
//! - ALWAYS branch: ledger session-record fires on every terminal reason.
//! - SHIP branch: stamp/graduate + handoff fire only on DonePRGreen/DoneAdvisory.
//! - idempotency: a prior `session_finalized` event short-circuits a re-fire.
//! - legacy failures remain non-fatal; generic failures return nonzero to retry.
//! - archived/missing manifest: legacy no-op, generic retry.

// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_fno-agent");

struct Env {
    _tmp: TempDir,
    cwd: PathBuf,
    pypath: PathBuf,
    state: PathBuf,
    events: PathBuf,
    global_events: PathBuf,
    handoffs: PathBuf,
    postmortems: PathBuf,
    calls_log: PathBuf,
    bin_dir: PathBuf,
    gh_calls: PathBuf,
    fno_calls: PathBuf,
    outstanding_store: PathBuf,
    pr_info: PathBuf,
    spaces: PathBuf,
}

/// Build a hermetic env: stubs on PATH, a temp manifest, and the native
/// project journal redirected into the temp spaces dir.
fn setup(session_id: &str) -> Env {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().to_path_buf();
    let cwd = root.join("proj");
    // An empty PYTHONPATH root keeps any Python child off the real package.
    let pypath = root.join("pypath");
    fs::create_dir_all(cwd.join(".fno")).unwrap();
    let handoffs = root.join("handoffs");
    let postmortems = root.join("postmortems");
    fs::create_dir_all(&pypath).unwrap();
    fs::create_dir_all(&handoffs).unwrap();

    let calls_log = cwd.join("calls.log");
    let bin_dir = root.join("bin");
    let gh_calls = cwd.join("gh-calls.log");
    fs::create_dir_all(&bin_dir).unwrap();
    let gh = bin_dir.join("gh");
    fs::write(
        &gh,
        "#!/bin/sh\n\
         printf 'gh %s\\n' \"$*\" >> \"$GH_CALLS_LOG\"\n\
         for a in \"$@\"; do case \"$a\" in\n\
         \x20 repos/o/r/pulls/358)\n\
         \x20    echo '{\"head\":{\"repo\":{\"full_name\":\"o/r\"}},\"base\":{\"repo\":{\"full_name\":\"o/r\"}},\"author_association\":\"OWNER\",\"user\":{\"login\":\"o\"}}'\n\
         \x20    exit 0 ;;\n\
         esac; done\n\
         exit 1\n",
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();

    // `fno` stub (x-32f3 HALF TWO): a tiny python3 double for `fno inbox
    // outstanding ask`, keyed off FNO_STUB_STORE / FNO_STUB_CALLS_LOG so a
    // test can assert the filing.
    let fno_stub = bin_dir.join("fno");
    fs::write(
        &fno_stub,
        "#!/usr/bin/env python3\n\
         import json, os, sys\n\
         args = sys.argv[1:]\n\
         calls_log = os.environ.get('FNO_STUB_CALLS_LOG')\n\
         if calls_log:\n\
         \x20   open(calls_log, 'a').write('fno ' + ' '.join(args) + '\\n')\n\
         store = os.environ.get('FNO_STUB_OUTSTANDING_STORE')\n\
         if args[:3] == ['inbox', 'outstanding', 'ask']:\n\
         \x20   question = args[3] if len(args) > 3 else ''\n\
         \x20   node = args[args.index('--node') + 1] if '--node' in args else None\n\
         \x20   subject = args[args.index('--subject') + 1] if '--subject' in args else None\n\
         \x20   session_id = os.environ.get('FNO_STUB_SESSION_ID', '')\n\
         \x20   data = {'carveouts': {'total': 0, 'by_kind': {}, 'oldest_ts': None}, 'questions': [\n\
         \x20       {'id': 'q-test', 'ts': '2026-01-01T00:00:00Z', 'question': question, 'session_id': session_id, 'cwd': None, 'node': node, 'subject': subject}\n\
         \x20   ]}\n\
         \x20   if store:\n\
         \x20       open(store, 'w').write(json.dumps(data))\n\
         \x20   print('q-test')\n\
         \x20   sys.exit(0)\n\
         if args[:3] == ['do', 'pr', 'info']:\n\
         \x20   p = os.environ.get('FNO_STUB_PR_INFO', 'pr-info.json')\n\
         \x20   if os.path.exists(p):\n\
         \x20       sys.stdout.write(open(p).read())\n\
         \x20       sys.exit(0)\n\
         \x20   sys.exit(1)\n\
         if args[:3] == ['agent', 'claim', 'release']:\n\
         \x20   sys.exit(1 if os.environ.get('FNO_STUB_CLAIM_RELEASE_FAIL') else 0)\n\
         if args[:2] == ['inbox', 'decisions'] and '--json' in args:\n\
         \x20   sys.stdout.write(json.dumps({'decisions': []}))\n\
         \x20   sys.exit(0)\n\
         if args[:2] == ['agent', 'spawn']:\n\
         \x20   if os.environ.get('FNO_STUB_SPAWN_FAIL'):\n\
         \x20       sys.stderr.write('advisory exploded\\n')\n\
         \x20       sys.exit(1)\n\
         \x20   sys.stdout.write('ok\\nVERDICT: pass\\n')\n\
         \x20   sys.exit(0)\n\
         sys.exit(1)\n",
    )
    .unwrap();
    fs::set_permissions(&fno_stub, fs::Permissions::from_mode(0o755)).unwrap();

    // REST `fno do pr info` payload the stubs serve: finalize resolves the
    // branch PR through the CLI's REST reader now, not gh, so the harness
    // answers from a file a test can delete to play "no open PR". The head sha
    // is the one oid the gh fixtures and the git shim all answer with, so the
    // arm's head pin sees one consistent world.
    let pr_info = cwd.join("pr-info.json");
    fs::write(
        &pr_info,
        "{\"pr\": 358, \"url\": \"https://github.com/o/r/pull/358\", \"state\": \"OPEN\", \"comments\": 0, \
         \"head_sha\": \"abc123def456abc123def456abc123def456abc1\"}",
    )
    .unwrap();

    // Manifest (frontmatter + body graph_node_id, like the real one).
    let state = cwd.join(".fno/target-state.md");
    fs::write(
        &state,
        format!(
            "---\n\
             session_id: {session_id}\n\
             created_at: 2026-06-07T00:00:00Z\n\
             input: \"ab-test feature\"\n\
             plan_path: \"plan.md\"\n\
             provider: claude\n\
             claude_transcript_id: tid-{session_id}\n\
             ---\n\
             # Target Session State\n\
             graph_node_id: ab-testnode\n"
        ),
    )
    .unwrap();
    // A plan file so stamp/graduate stubs have a target (content irrelevant).
    fs::write(cwd.join("plan.md"), "---\nstatus: ready\n---\n").unwrap();

    Env {
        _tmp: tmp,
        cwd,
        pypath,
        state,
        events: root.join("proj/.fno/events.jsonl"),
        global_events: root.join("global-events.jsonl"),
        handoffs,
        postmortems,
        calls_log,
        bin_dir,
        gh_calls,
        fno_calls: root.join("fno-calls.log"),
        outstanding_store: root.join("outstanding-store.json"),
        pr_info,
        spaces: root.join("spaces"),
    }
}

fn run_finalize(env: &Env, reason: &str) -> std::process::Output {
    finalize_in(env, &env.cwd, reason)
        .output()
        .expect("run finalize")
}

/// Same env as `run_finalize`, but finalize's cwd is named by the caller: the
/// WIP-rescue test targets a linked worktree, not the fixture root.
fn finalize_in(env: &Env, cwd: &Path, reason: &str) -> Command {
    let mut finalize = Command::new(BIN);
    finalize
        .envs(fno_agent::test_run::self_owner_env())
        .arg("finalize")
        .arg("--state")
        .arg(&env.state)
        .arg("--cwd")
        .arg(cwd)
        .arg("--reason")
        .arg(reason)
        .arg("--events")
        .arg(&env.events)
        .arg("--global-events")
        .arg(&env.global_events)
        .arg("--handoffs-dir")
        .arg(&env.handoffs)
        .arg("--postmortems-dir")
        .arg(&env.postmortems)
        .env("FNO_SPACES_DIR", &env.spaces)
        .env(
            "FNO_CLAUDE_PROJECTS_DIR",
            env._tmp.path().join("claude-projects"),
        )
        .env("FNO_AGENT_HOME", env._tmp.path().join("agents-home"))
        .env("PYTHONPATH", &env.pypath)
        .env(
            "PATH",
            format!(
                "{}:{}",
                env.bin_dir.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("GH_CALLS_LOG", &env.gh_calls)
        .current_dir(cwd);
    finalize
}

/// Same as `run_finalize`, plus `--transcript` and the `fno` stub's env vars
/// (x-32f3 HALF TWO tests): a separate helper rather than widening
/// `run_finalize`'s signature and rippling through every existing call site.
fn run_finalize_with_transcript(
    env: &Env,
    reason: &str,
    session_id: &str,
    transcript: &Path,
) -> std::process::Output {
    Command::new(BIN)
        .envs(fno_agent::test_run::self_owner_env())
        .arg("finalize")
        .arg("--state")
        .arg(&env.state)
        .arg("--cwd")
        .arg(&env.cwd)
        .arg("--reason")
        .arg(reason)
        .arg("--transcript")
        .arg(transcript)
        .arg("--events")
        .arg(&env.events)
        .arg("--global-events")
        .arg(&env.global_events)
        .arg("--handoffs-dir")
        .arg(&env.handoffs)
        .arg("--postmortems-dir")
        .arg(&env.postmortems)
        .env("FNO_SPACES_DIR", &env.spaces)
        .env(
            "FNO_CLAUDE_PROJECTS_DIR",
            env._tmp.path().join("claude-projects"),
        )
        .env("FNO_AGENT_HOME", env._tmp.path().join("agents-home"))
        .env("PYTHONPATH", &env.pypath)
        .env(
            "PATH",
            format!(
                "{}:{}",
                env.bin_dir.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("GH_CALLS_LOG", &env.gh_calls)
        .env("FNO_STUB_CALLS_LOG", &env.fno_calls)
        .env("FNO_STUB_OUTSTANDING_STORE", &env.outstanding_store)
        .env("FNO_STUB_SESSION_ID", session_id)
        .current_dir(&env.cwd)
        .output()
        .expect("run finalize with transcript")
}

fn calls(env: &Env) -> String {
    fs::read_to_string(&env.calls_log).unwrap_or_default()
}
/// The run rows the finalize wrote, folded from the project journal's event
/// store under the temp spaces dir.
fn ledger_rows(env: &Env) -> Vec<serde_json::Value> {
    let mut rows = Vec::new();
    for space in fs::read_dir(&env.spaces).into_iter().flatten().flatten() {
        let journal = space.path().join("events.jsonl");
        rows.extend(
            fno_agent::event_store::runs::query_runs(&journal, &Default::default())
                .unwrap_or_default(),
        );
    }
    rows
}
/// The committed rows as one text blob: events the binary writes land only in
/// the store, so content assertions on them read here, never the journal.
fn store_text(p: &Path) -> String {
    let _ = fno_agent::event_store::import_all(p);
    fno_agent::event_store::query_events(p, &fno_agent::event_store::EventQuery::default())
        .unwrap_or_default()
        .iter()
        .map(|r| r.line.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}
fn count_event(p: &Path, kind: &str, session_id: &str) -> usize {
    // Committed rows, not journal bytes: the cutover stopped journal appends,
    // so a session_finalized written by the binary lives only in the store.
    let _ = fno_agent::event_store::import_all(p);
    let rows = fno_agent::event_store::query_events(
        p,
        &fno_agent::event_store::EventQuery {
            types: vec![kind.to_string()],
            ..Default::default()
        },
    )
    .unwrap_or_default();
    rows.iter()
        .filter(|r| {
            serde_json::from_str::<serde_json::Value>(&r.line)
                .ok()
                .map(|v| v.pointer("/data/session_id").and_then(|s| s.as_str()) == Some(session_id))
                .unwrap_or(false)
        })
        .count()
}
fn handoff_files(env: &Env) -> Vec<PathBuf> {
    fs::read_dir(&env.handoffs)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default()
}

fn postmortem_files(env: &Env) -> Vec<PathBuf> {
    fs::read_dir(&env.postmortems)
        .map(|rd| rd.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default()
}

/// The fixture plan doc after finalize ran: the stamp's durable evidence.
fn plan_body(env: &Env) -> String {
    fs::read_to_string(env.cwd.join("plan.md")).unwrap()
}

/// Every terminal reason writes the ledger record; a NON-ship reason runs
/// neither stamp/graduate nor the handoff artifact. (AC7-HP always-branch.)
#[test]
fn finalize_ledger_every_exit() {
    let env = setup("S-budget");
    let out = run_finalize(&env, "Budget");
    assert!(out.status.success(), "finalize must exit 0");
    let rows = ledger_rows(&env);
    assert_eq!(rows.len(), 1, "one ledger row: {rows:?}");
    assert_eq!(rows[0]["termination_reason"], "Budget");
    assert_eq!(
        count_event(&env.events, "plan_stamped", "S-budget"),
        0,
        "non-ship reason must NOT stamp"
    );
    assert_eq!(
        count_event(&env.events, "verifier_verdict", "S-budget"),
        0,
        "non-ship reason must NOT run the verifier advisory"
    );
    assert!(
        handoff_files(&env).is_empty(),
        "non-ship reason must NOT write a handoff"
    );
    // Budget is a STUCK terminal: it gets a postmortem (ab-1a92b677).
    let pms = postmortem_files(&env);
    assert_eq!(pms.len(), 1, "Budget terminal must write one postmortem");
    let pm = fs::read_to_string(&pms[0]).unwrap();
    assert!(
        pm.contains("termination: **Budget**"),
        "postmortem names the reason: {pm}"
    );
    assert!(pm.contains("ab-testnode"), "postmortem names the node");
    assert_eq!(count_event(&env.events, "session_finalized", "S-budget"), 1);
    // Mirrored to the global log too.
    assert_eq!(
        count_event(&env.global_events, "session_finalized", "S-budget"),
        1
    );
}

/// A ship reason runs ledger + stamp + handoff and emits session_finalized.
/// Ship stamps `in_review` only; it does NOT graduate (done = merged, x-f34f). (AC5-HP.)
#[test]
fn finalize_ship_gated() {
    let env = setup("S-ship");
    // The advisory needs ACs: an AC-free plan records not_applicable and
    // never reaches the verifier spawn this test pins (the exactly-once test
    // overwrites the plan the same way).
    fs::write(
        env.cwd.join("plan.md"),
        "## Acceptance Criteria\n\nAC1-HP: x\n",
    )
    .unwrap();
    let out = run_finalize(&env, "DonePRGreen");
    assert!(out.status.success());
    let rows = ledger_rows(&env);
    assert_eq!(rows.len(), 1, "one ledger row: {rows:?}");
    assert_eq!(rows[0]["termination_reason"], "DonePRGreen");
    assert_eq!(
        count_event(&env.events, "plan_stamped", "S-ship"),
        1,
        "stamp must fire: {}",
        calls(&env)
    );
    assert!(
        !plan_body(&env).contains("status: done"),
        "graduate must NOT fire at ship (done = merged): {}",
        plan_body(&env)
    );
    // The verifier advisory rides the ship branch in-process now; the
    // contract is the recorded verdict event (its field shape is pinned by
    // the module's own unit tests and the parity suite).
    for log in [&env.events, &env.global_events] {
        assert_eq!(
            count_event(log, "verifier_verdict", "S-ship"),
            1,
            "ship fire records the advisory once per log: {}",
            store_text(log)
        );
    }
    let adv = store_text(&env.events);
    assert!(
        adv.contains(r#""verdict":"pass""#),
        "stub reply parses to a pass verdict: {adv}"
    );
    assert!(
        adv.contains(r#""graph_node_id":"ab-testnode""#),
        "event names the node: {adv}"
    );
    assert!(
        adv.contains(r#""source":"ship-gate""#),
        "event carries the ship-gate source: {adv}"
    );
    assert_eq!(handoff_files(&env).len(), 1, "exactly one handoff artifact");
    let handoff = fs::read_to_string(&handoff_files(&env)[0]).unwrap();
    assert!(
        handoff.contains("ab-testnode"),
        "handoff names the node: {handoff}"
    );
    assert!(handoff.contains("S-ship"), "handoff names the session");
    assert_eq!(count_event(&env.events, "session_finalized", "S-ship"), 1);
}

#[test]
fn generic_completion_finalize_missing_selected_event_fails_closed() {
    let env = setup("S-delivery-missing");

    let out = run_finalize(&env, "DoneDelivery");

    assert!(!out.status.success());
    assert_eq!(
        count_event(&env.events, "plan_stamped", "S-delivery-missing"),
        0,
        "missing selected event must not stamp"
    );
    assert!(handoff_files(&env).is_empty());
    assert_eq!(
        count_event(&env.events, "session_finalize_failed", "S-delivery-missing"),
        1
    );
    assert!(store_text(&env.events).contains("delivery_receipt"));
    assert_eq!(
        count_event(&env.events, "termination", "S-delivery-missing"),
        0
    );
}

/// Idempotency: N stop-hook fires after a successful finalize produce exactly
/// one ledger row, one stamp, one handoff, one session_finalized. (AC5-EDGE.)
#[test]
fn finalize_idempotent_across_refires() {
    let env = setup("S-idem");
    for _ in 0..4 {
        let out = run_finalize(&env, "DonePRGreen");
        assert!(out.status.success());
    }
    let c = calls(&env);
    assert_eq!(
        ledger_rows(&env).len(),
        1,
        "exactly one ledger row across refires (scalar dedup): {:?}",
        ledger_rows(&env)
    );
    assert_eq!(
        count_event(&env.events, "plan_stamped", "S-idem"),
        1,
        "exactly one stamp across refires: {c}"
    );
    assert_eq!(handoff_files(&env).len(), 1, "exactly one handoff");
    assert_eq!(count_event(&env.events, "session_finalized", "S-idem"), 1);
}

/// An archived/missing manifest (the delegated-session path: handoff.sh moved
/// it and already wrote the ledger row) is a clean no-op, exit 0, no events.
#[test]
fn finalize_missing_manifest_is_noop() {
    let env = setup("S-gone");
    fs::remove_file(&env.state).unwrap();
    let out = run_finalize(&env, "DonePRGreen");
    assert!(out.status.success());
    assert!(
        !env.calls_log.exists() || calls(&env).is_empty(),
        "no scripts run"
    );
    assert!(
        store_text(&env.events).is_empty(),
        "no events on missing manifest"
    );
}

// ── node<->PR pr_number backstop stamp (x-280d) ──────────────────────────────
// finalize shells `gh pr view` and `fno backlog update`; these tests shim both
// onto PATH (mirroring the PYTHONPATH-stub pattern for the Python helpers) to
// assert the stamp fires on a non-ship terminal, skips when there's no PR/node,
// and never raises the exit code.

fn write_shim(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    fs::write(&p, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Run finalize with `gh` + `fno` shims on PATH. `gh_body` is a full shell
/// script; the `fno` shim records its argv to calls.log (same file the Python
/// stubs use) and exits 0.
fn run_finalize_shimmed(env: &Env, reason: &str, gh_body: &str) -> std::process::Output {
    let bin = env.cwd.join("shimbin");
    fs::create_dir_all(&bin).unwrap();
    write_shim(&bin, "gh", gh_body);
    // The quota adapter finalize shells for review evidence carries gh-shaped
    // argv (`fno-gh-coverage pr view --json reviews,comments`), so the same
    // body answers it; without the adapter on PATH every optional-app read
    // failed closed as a spawn error and the evidence cases never ran.
    write_shim(&bin, "fno-gh-coverage", gh_body);
    // `fno` records its argv and answers the REST PR read from the payload
    // file (FNO_STUB_PR_INFO below); a missing file plays "no open PR".
    write_shim(
        &bin,
        "fno",
        "#!/bin/sh\n\
         echo \"fno $*\" >> calls.log\n\
         case \"$*\" in\n\
         \x20\x20 'do pr info'*)\n\
         \x20\x20   if [ -f \"$FNO_STUB_PR_INFO\" ]; then cat \"$FNO_STUB_PR_INFO\"; exit 0; fi\n\
         \x20\x20   exit 1 ;;\n\
         \x20\x20 'backlog decisions'*)\n\
         \x20\x20   echo '{\"decisions\": []}'; exit 0 ;;\n\
         esac\n",
    );
    // The arm path reads the repo directly now: the merge gate's review-activity
    // probe answers in process (d-e11b2b3e), the coverage pin resolves HEAD, and
    // the worktree probe enumerates worktrees. The fixture world has no repo, so
    // the shim stands in for the two reads the arm makes: HEAD is the one oid
    // every gh fixture answers with, and the worktree list is empty (no local
    // worktree on any branch). Every other git read fails like a non-repo,
    // which keeps the base-lineage probe on its unknown (fail-open) path.
    write_shim(
        &bin,
        "git",
        "#!/bin/sh\n\
         if [ \"$1 $2\" = 'rev-parse HEAD' ]; then\n\
         \x20\x20 echo 'abc123def456abc123def456abc123def456abc1'; exit 0\n\
         fi\n\
         if [ \"$1 $2 $3\" = 'worktree list --porcelain' ]; then exit 0; fi\n\
         exit 1\n",
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    Command::new(BIN)
        .envs(fno_agent::test_run::self_owner_env())
        .arg("finalize")
        .arg("--state")
        .arg(&env.state)
        .arg("--cwd")
        .arg(&env.cwd)
        .arg("--reason")
        .arg(reason)
        .arg("--events")
        .arg(&env.events)
        .arg("--global-events")
        .arg(&env.global_events)
        .arg("--handoffs-dir")
        .arg(&env.handoffs)
        .arg("--postmortems-dir")
        .arg(&env.postmortems)
        .env("FNO_SPACES_DIR", &env.spaces)
        .env(
            "FNO_CLAUDE_PROJECTS_DIR",
            env._tmp.path().join("claude-projects"),
        )
        .env("FNO_AGENT_HOME", env._tmp.path().join("agents-home"))
        .env("PYTHONPATH", &env.pypath)
        .env("PATH", path)
        // Pin the evidence read to the staged adapter: the bare name runs
        // the built-in `gh-adapter coverage`, never the PATH shim.
        .env("FNO_LOOPCHECK_GH_BIN", bin.join("fno-gh-coverage"))
        .env("FNO_CLAIMS_ROOT", env._tmp.path().join("claims-root"))
        // Pin the config chain to this temp project. `$FNO_CONFIG` is
        // the SOLE source when set, so without this a developer who exports it
        // gets a run that never reads the project config.toml a test just wrote,
        // and one who does not gets the real `~/.fno/config.toml`. Either way the
        // auto-merge argv assertions would pass or fail for the wrong reason. The
        // file need not exist: an unreadable candidate yields the same defaults.
        .env("FNO_CONFIG", env.cwd.join(".fno/config.toml"))
        .env("FNO_STUB_PR_INFO", &env.pr_info)
        .current_dir(&env.cwd)
        .output()
        .expect("run finalize")
}

// ── arm auto-merge at the green gate, not at PR creation (x-1951) ────────────
// The unit tests cover the `should_arm_auto_merge` predicate; these prove the
// WIRING - that a real finalize run actually reaches `gh pr merge --auto` on an
// approved green terminal and never on any other. A predicate tested only in
// isolation is the decorative-guard shape: correct, and never called.

/// Like GH_PR_358 but records every argv, so a `pr merge` call is observable.
/// The headRefOid case answers the merge gate's review-activity probe, which
/// reads the PR head in process (d-e11b2b3e). That arm exits: falling through
/// into the `view` case would hand the probe two concatenated JSON bodies,
/// which parse as nothing and fail the probe closed.
const GH_PR_358_LOGGING: &str = "#!/bin/sh\n\
     echo \"gh $*\" >> calls.log\n\
     for a in \"$@\"; do case \"$a\" in *'pulls/358'*) echo '{\"head\":{\"repo\":{\"full_name\":\"o/r\"}},\"base\":{\"repo\":{\"full_name\":\"o/r\"}},\"author_association\":\"OWNER\",\"user\":{\"login\":\"o\"}}'; exit 0 ;; esac; done\n\
     for a in \"$@\"; do case \"$a\" in *'pulls/358'*) echo '{\"head\":{\"repo\":{\"full_name\":\"o/r\"}},\"base\":{\"repo\":{\"full_name\":\"o/r\"}},\"author_association\":\"OWNER\",\"user\":{\"login\":\"o\"}}'; exit 0 ;; esac; done\n\
     case \"$*\" in *headRefOid*) echo '{\"headRefName\":\"pr-358\",\"headRefOid\":\"abc123def456abc123def456abc123def456abc1\",\"state\":\"OPEN\"}'; exit 0 ;; esac\n\
     case \"$2\" in view) echo '{\"number\": 358, \"url\": \"https://github.com/o/r/pull/358\"}' ;; esac\n";

const GH_OPTIONAL_OUTSTANDING: &str = "#!/bin/sh\n\
     echo \"gh $*\" >> calls.log\n\
     for a in \"$@\"; do case \"$a\" in *'pulls/358'*) echo '{\"head\":{\"repo\":{\"full_name\":\"o/r\"}},\"base\":{\"repo\":{\"full_name\":\"o/r\"}},\"author_association\":\"OWNER\",\"user\":{\"login\":\"o\"}}'; exit 0 ;; esac; done\n\
     case \"$*\" in\n\
       *reviews,comments*) echo '{\"headRefOid\":\"abc123def456abc123def456abc123def456abc1\",\"baseRefName\":\"main\",\"reviews\":[],\"comments\":[]}' ;;\n\
       *headRefOid*) echo '{\"headRefName\":\"pr-358\",\"headRefOid\":\"abc123def456abc123def456abc123def456abc1\",\"state\":\"OPEN\"}' ;;\n\
       *'pr view'*) echo '{\"number\":358,\"url\":\"https://github.com/o/r/pull/358\"}' ;;\n\
     esac\n";

/// Rewrite the manifest with an explicit merge posture, keeping the node id.
fn set_posture(env: &Env, session_id: &str, approved: bool) {
    set_posture_source(env, session_id, approved, "config");
}

fn set_posture_source(env: &Env, session_id: &str, approved: bool, source: &str) {
    fs::write(
        &env.state,
        format!(
            "---\n\
             session_id: {session_id}\n\
             created_at: 2026-06-07T00:00:00Z\n\
             input: \"ab-test feature\"\n\
             plan_path: \"plan.md\"\n\
             provider: claude\n\
             auto_merge_approved: {approved}\n\
             auto_merge_source: {source}\n\
             claude_transcript_id: tid-{session_id}\n\
             ---\n\
             # Target Session State\n\
             graph_node_id: ab-testnode\n"
        ),
    )
    .unwrap();
}

/// AC2-HP: an approved posture on the one green-and-reviewed terminal arms
/// GitHub's native auto-merge, at the gate rather than at PR creation.
#[test]
fn finalize_arms_auto_merge_on_approved_green_terminal() {
    let env = setup("S-arm");
    set_posture(&env, "S-arm", true);
    write_auto_merge_config(&env, "[auto_merge]\nenabled = true\n");
    write_covered_event(&env);
    let out = run_finalize_shimmed(&env, "DonePRGreen", GH_PR_358_LOGGING);
    assert!(
        out.status.success(),
        "arming must never raise the exit code"
    );
    let c = calls(&env);
    assert!(
        c.contains("gh pr merge 358 --auto --squash"),
        "approved DonePRGreen must arm auto-merge: {c}"
    );
    assert!(
        !c.contains("reviews,comments"),
        "empty optional_apps must add no evidence read: {c}"
    );
}

/// The covered `review_coverage` event the arm pins itself to. Without one the
/// authorized-merge owner refuses rather than arming GitHub's queue on whatever
/// head lands next, so every arming case writes it.
fn write_covered_event(env: &Env) {
    fs::write(
        &env.events,
        "{\"ts\":\"2026-08-05T12:00:00Z\",\"type\":\"review_coverage\",\
\"source\":\"hook\",\"data\":{\"pr\":358,\"coverage\":\"covered\",\
\"reviewed_count\":1,\"head_sha\":\"abc123def456abc123def456abc123def456abc1\"}}\n",
    )
    .unwrap();
}

/// Write a `config.auto_merge` block into the temp project. `run_finalize_shimmed`
/// pins `$FNO_CONFIG` here, so this is the sole config the child reads. The
/// fixture config may not exist yet; APPEND to whatever is there.
fn write_auto_merge_config(env: &Env, body: &str) {
    let mut cfg = fs::read_to_string(env.cwd.join(".fno/config.toml")).unwrap_or_default();
    cfg.push_str(body);
    fs::write(env.cwd.join(".fno/config.toml"), cfg).unwrap();
}

fn configure_optional_codex(env: &Env) {
    write_auto_merge_config(
        env,
        "[auto_merge]\nenabled = true\n\
         [review]\noptional_apps = [\"chatgpt-codex-connector\"]\n",
    );
}

fn finalized_event(env: &Env, session_id: &str) -> serde_json::Value {
    let _ = fno_agent::event_store::import_all(&env.events);
    fno_agent::event_store::query_events(
        &env.events,
        &fno_agent::event_store::EventQuery {
            types: vec!["session_finalized".to_string()],
            ..Default::default()
        },
    )
    .unwrap_or_default()
    .iter()
    .filter_map(|r| serde_json::from_str::<serde_json::Value>(&r.line).ok())
    .find(|event| event.pointer("/data/session_id").and_then(|v| v.as_str()) == Some(session_id))
    .expect("session_finalized event")
}

#[test]
fn finalize_withholds_arm_when_optional_review_outstanding() {
    let env = setup("S-optional-outstanding");
    set_posture(&env, "S-optional-outstanding", true);
    configure_optional_codex(&env);
    let out = run_finalize_shimmed(&env, "DonePRGreen", GH_OPTIONAL_OUTSTANDING);
    assert!(out.status.success());
    assert!(!calls(&env).contains("gh pr merge"));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("optional-review-outstanding:chatgpt-codex-connector"),
        "stderr: {stderr}"
    );
    let event = finalized_event(&env, "S-optional-outstanding");
    assert_eq!(event.pointer("/data/auto_merge_armed"), Some(&false.into()));
    assert_eq!(
        event
            .pointer("/data/auto_merge_blocked_reason")
            .and_then(|v| v.as_str()),
        Some("optional-review-outstanding:chatgpt-codex-connector")
    );
}

/// AC6-EDGE: a refused posture is never overridden, so the human-merge path is
/// not taxed at all. This is the assertion that catches an inverted gate.
#[test]
fn finalize_never_arms_auto_merge_when_posture_refuses() {
    let env = setup("S-noarm");
    set_posture(&env, "S-noarm", false);
    configure_optional_codex(&env);
    let out = run_finalize_shimmed(&env, "DonePRGreen", GH_PR_358_LOGGING);
    assert!(out.status.success());
    assert!(
        !calls(&env).contains("gh pr merge"),
        "a refused posture must never arm, even on a green terminal"
    );
    assert!(
        !calls(&env).contains("reviews,comments"),
        "a refused posture must not pay for optional-review evidence"
    );
}

// ── x-cdc7 HALF ONE: WIP-commit at every terminal (e2e) ─────────────────────

/// The specimen this fix exists for, at the wiring level: a worker dies
/// mid-flight holding uncommitted work. Assert the work is ON THE BRANCH
/// after `finalize` runs, not merely that some function returned a sha.
#[test]
fn finalize_wip_commits_a_dirty_worktree_at_any_terminal() {
    a_dirty_worktree_is_saved("S-wip", false);
    // The `.git` file of the worktree names another repository now. The person's
    // config names the project, and the project's own list has the worktree.
    a_dirty_worktree_is_saved("S-wip-listed", true);
}

fn a_dirty_worktree_is_saved(session: &str, names_another: bool) {
    // Runs in a LINKED worktree on a feature branch (x-a150): a bare `git
    // init` dir is its own canonical checkout on the default branch, where a
    // rescue must never move the branch (its own test below).
    let env = setup(session);
    let git = |args: &[&str]| {
        Command::new("git")
            .args(args)
            .current_dir(&env.cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap()
    };
    git(&["init", "-q", "."]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    // `.fno/` is gitignored in the real repo (session state, never committed);
    // mirror that here so finalize's OWN bookkeeping writes (events.jsonl,
    // the gh/fno stub call logs) don't read as leftover dirt from the rescue
    // commit's point of view.
    fs::write(
        env.cwd.join(".gitignore"),
        ".fno/\ncalls.log\ngh-calls.log\n",
    )
    .unwrap();
    fs::write(env.cwd.join("committed.txt"), "base").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "base"]);
    let wt = env.cwd.join("wt");
    git(&["worktree", "add", "-q", "-b", "feature/x", "wt"]);
    // Dirty the worktree exactly like a killed worker would: a modification
    // plus a brand-new untracked file.
    fs::write(wt.join("committed.txt"), "changed mid-flight").unwrap();
    fs::write(wt.join("in_flight.txt"), "950 insertions worth").unwrap();

    let link = fs::read(wt.join(".git")).unwrap();
    if names_another {
        git(&["init", "-q", "../other"]);
        fs::write(wt.join(".git"), "gitdir: ../../other/.git\n").unwrap();
    }
    let config = env._tmp.path().join("config.toml");
    let projects = format!("projects = [{{ path = {:?} }}]\n", env.cwd);
    fs::write(&config, format!("[work.workspaces.t]\n{projects}")).unwrap();
    let settings = config.with_file_name("settings.yaml");

    // The prune check reads the same tree, and the work in it holds it.
    let check = Command::new(BIN)
        .arg("worktree-reapable")
        .arg(&wt)
        .env("FNO_AGENT_HOME", env._tmp.path().join("agents-home"))
        .env("FNO_GLOBAL_SETTINGS_PATH", &settings)
        .output()
        .unwrap();
    let line = String::from_utf8_lossy(&check.stdout);
    assert!(line.contains("reason=modified-tracked"), "{check:?}");

    let out = finalize_in(&env, &wt, "NoProgress")
        .env("FNO_GLOBAL_SETTINGS_PATH", &settings)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    fs::write(wt.join(".git"), link).unwrap();

    let status = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(&wt)
        .output()
        .unwrap();
    assert!(
        status.stdout.is_empty(),
        "the worktree must be clean after a rescue commit: {}",
        String::from_utf8_lossy(&status.stdout)
    );
    let log = Command::new("git")
        .args(["log", "-1", "--format=%s"])
        .current_dir(&wt)
        .output()
        .unwrap();
    let subject = String::from_utf8_lossy(&log.stdout);
    assert!(
        subject.contains("WIP") && subject.contains("NoProgress"),
        "{subject}"
    );
}

// ── x-32f3 HALF TWO: mandatory outstanding-question filing (e2e) ───────────

fn write_transcript(path: &Path, last_message: &str) {
    let line = serde_json::json!({"role": "assistant", "content": last_message}).to_string();
    fs::write(path, line + "\n").unwrap();
}

fn fno_calls(env: &Env) -> String {
    fs::read_to_string(&env.fno_calls).unwrap_or_default()
}

/// The specimen this fix exists for: a worker idles seven hours on an
/// unanswered question, then dies with `fno inbox outstanding` empty the whole
/// time. Assert the question survives the death.
#[test]
fn finalize_files_outstanding_question_on_stuck_terminal() {
    let env = setup("S-outq");
    let transcript = env.cwd.join("transcript.jsonl");
    write_transcript(
        &transcript,
        "mouse-mode root cause identified; awaiting operator's terminal/mux info",
    );

    // A wait on a ruling that this run finalized earlier is no end of it.
    let out = run_finalize_with_transcript(&env, "DoneAwaitingRuling", "S-outq", &transcript);
    assert!(out.status.success(), "{out:?}");
    assert!(!fno_calls(&env).contains("outstanding ask"));
    let out = run_finalize_with_transcript(&env, "NoProgress", "S-outq", &transcript);
    assert!(out.status.success(), "{out:?}");

    let c = fno_calls(&env);
    assert!(c.contains("--subject blocker:help:"), "{c}");
    assert!(c.contains("outstanding ask"), "{c}");
    // The rescued question records as a pin: the ask argv carries --ask,
    // which the ask port requires now that it refuses context-free asks.
    assert!(c.contains("--ask"), "{c}");
    assert!(c.contains("the asker went quiet on this question"), "{c}");
    assert!(
        env.outstanding_store.exists(),
        "the stub must have recorded the filed question"
    );

    // A question this session already asked is not filed again: the ask holds
    // the harness session id, and a lead holds the row.
    let env = setup("S-asked");
    let mut manifest = fs::read_to_string(&env.state).unwrap();
    manifest.push_str("harness_session_id: h-asked\n");
    fs::write(&env.state, manifest).unwrap();
    let asked = serde_json::json!({"ts": "2026-06-07T00:00:00Z", "type": "operator_question",
        "source": "target", "data": {"question_id": "q-asked", "session_id": "h-asked",
        "question": "Which terminal?", "rung": {"level": "lead", "holder_session": "s-lead"}}});
    fs::write(
        env._tmp.path().join("questions.jsonl"),
        format!("{asked}\n"),
    )
    .unwrap();
    let transcript = env.cwd.join("transcript.jsonl");
    write_transcript(&transcript, "awaiting operator's terminal/mux info");
    let out = run_finalize_with_transcript(&env, "NoProgress", "S-asked", &transcript);
    assert!(out.status.success(), "{out:?}");
    let c = fno_calls(&env);
    assert!(c.contains("--subject blocker:help:"), "{c}");
    assert!(!c.contains("the asker went quiet on this question"), "{c}");
}

/// Same as `run_finalize`, plus the `fno` stub's env vars so the test can
/// assert (and fail) the `fno agent claim release` invocation itself.
fn run_finalize_with_stub(
    env: &Env,
    reason: &str,
    extra_env: &[(&str, &str)],
) -> std::process::Output {
    let mut cmd = Command::new(BIN);
    cmd.envs(fno_agent::test_run::self_owner_env());
    cmd.arg("finalize")
        .arg("--state")
        .arg(&env.state)
        .arg("--cwd")
        .arg(&env.cwd)
        .arg("--reason")
        .arg(reason)
        .arg("--events")
        .arg(&env.events)
        .arg("--global-events")
        .arg(&env.global_events)
        .arg("--handoffs-dir")
        .arg(&env.handoffs)
        .arg("--postmortems-dir")
        .arg(&env.postmortems)
        .env("FNO_SPACES_DIR", &env.spaces)
        .env(
            "FNO_CLAUDE_PROJECTS_DIR",
            env._tmp.path().join("claude-projects"),
        )
        .env("FNO_AGENT_HOME", env._tmp.path().join("agents-home"))
        .env("PYTHONPATH", &env.pypath)
        .env(
            "PATH",
            format!(
                "{}:{}",
                env.bin_dir.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .env("GH_CALLS_LOG", &env.gh_calls)
        .env("FNO_STUB_CALLS_LOG", &env.fno_calls)
        .env("FNO_STUB_OUTSTANDING_STORE", &env.outstanding_store);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.current_dir(&env.cwd).output().expect("run finalize")
}

/// Append the `target_claim_*` lines to the manifest body, as init does when
/// it claims the run's node.
fn manifest_with_claim(env: &Env, key: &str, holder: &str) {
    let mut m = fs::read_to_string(&env.state).unwrap();
    m.push_str(&format!(
        "target_claim_key: \"{key}\"\ntarget_claim_holder: \"{holder}\"\n"
    ));
    fs::write(&env.state, m).unwrap();
}

// ── the cancel terminal settles its own claim ───────────────────────────────

/// AC1-HP: a cancelled run releases the claim its manifest names, and the
/// release carries `--stamp-do` (which fills `ended_at` on the do row the
/// session's acquire opened). The argv is the contract.
#[test]
fn finalize_cancel_releases_claim_with_stamp_do() {
    let env = setup("S-cancrel");
    manifest_with_claim(&env, "node:ab-testnode", "session:e4138ef9");
    let out = run_finalize_with_stub(&env, "Interrupted", &[]);
    assert!(out.status.success());
    let c = fno_calls(&env);
    assert!(
        c.contains("fno agent claim release node:ab-testnode --holder session:e4138ef9 --stamp-do"),
        "cancel must release the claim with --stamp-do: {c}"
    );
}
