use super::*;
use crate::distress::HelpClass;

/// A live ruling on the node holds the route (the re-send bug): a live
/// decision row whose subject names the node answers the escalation, so
/// nothing re-sends it. A retracted row, a ruling on another node, and
/// an empty store rule nothing out.
#[test]
fn a_live_ruling_on_the_node_holds_the_route() {
    let node = "x-1111";
    let row = |id: &str, subject: &str| {
        json!({
            "decision_id": id,
            "subject": subject,
            "decision": "Hold the node until the lane frees.",
            "authority_source": "operator",
            "ts": "2026-11-16T00:00:00Z",
        })
    };
    assert!(ruled_in_store(vec![row("d-aaaa0001", node)], node));
    let retracted = vec![
        row("d-bbbb0002", node),
        json!({
            "_event_type": "decision_retracted",
            "ts": "2026-11-17T00:00:00Z",
            "target_decision_id": "d-bbbb0002",
            "reason": "the operator reversed it in chat",
        }),
    ];
    assert!(!ruled_in_store(retracted, node));
    assert!(!ruled_in_store(vec![row("d-cccc0003", "x-2222")], node));
    assert!(!ruled_in_store(Vec::new(), node));
}

/// The sweep marks a ruled escalation instead of climbing it: the store
/// holds a live ruling on the row's node, so the passed clock writes
/// one `ruled` row and no `climbed` row lands behind it.
#[test]
fn the_sweep_marks_a_ruled_escalation_instead_of_climbing() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let _fno_home =
        crate::claims::EnvVarGuard::set("FNO_HOME", dir.path().to_str().expect("utf-8"));
    let jsonl = dir.path().join("decisions.jsonl");
    let envelope = r#"{"type":"operator_decision","ts":"2026-11-16T00:00:00Z","data":{"decision_id":"d-aaaa0001","subject":"x-1111","decision":"Hold the node.","authority_source":"operator"}}"#;
    std::fs::write(&jsonl, format!("{envelope}\n")).expect("writes");
    let home = crate::paths::AgentsHome::at(dir.path().join("agents"));
    let past = (chrono::Utc::now() - chrono::Duration::seconds(3600)).to_rfc3339();
    let row = json!({
        "ts": past,
        "v": 1,
        "type": "help_route",
        "source": "help-router",
        "run": "run-x6cea",
        "node": "x-1111",
        "data": {
            "class": "env_denied",
            "route": "off-session",
            "to": "lead-session",
            "delivery": "queued",
            "ladder": 0,
            "turn": "turn-1",
        },
    });
    act_on_route_row(&home, dir.path(), &row, now_epoch(), &mut |node| {
        node_is_deferred(dir.path(), node)
    });
    let journal = crate::event_store::journal_text(&home.events_jsonl(), &["help_route"]);
    assert!(
        journal.contains("\"route\":\"ruled\""),
        "no ruled row in the journal: {journal}"
    );
    assert!(
        !journal.contains("\"route\":\"climbed\""),
        "climbed a ruled escalation: {journal}"
    );
}

/// A test's stand-in for the `fno` children a route step runs, so a
/// unit test answers them itself and no mail or resume reaches a live
/// session. Installed for one test; every child it answers is recorded.
struct StubbedRun;

static RUN_CALLS: std::sync::Mutex<Vec<Vec<String>>> = std::sync::Mutex::new(Vec::new());

impl StubbedRun {
    fn install(answer: fn(&[String], &str) -> (i32, String, String)) -> Self {
        *STUBBED_RUN.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
        RUN_CALLS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        Self
    }
}

impl Drop for StubbedRun {
    fn drop(&mut self) {
        *STUBBED_RUN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// How many recorded children mention `token`. A child another test
/// runs inside this test's stub window is not this test's.
fn calls_mentioning(token: &str) -> usize {
    RUN_CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|argv| argv.join(" ").contains(token))
        .count()
}

fn record(argv: &[String]) {
    RUN_CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(argv.to_vec());
}

/// The mail reached its recipient.
fn reached(argv: &[String], _cwd: &str) -> (i32, String, String) {
    record(argv);
    (0, "injected".to_string(), String::new())
}

/// A durable queue, then a resume that fails: the wake did not land.
fn durable_then_failed(argv: &[String], _cwd: &str) -> (i32, String, String) {
    record(argv);
    if argv.iter().any(|arg| arg == "send") {
        (0, "queued (durable)".to_string(), String::new())
    } else {
        (1, String::new(), String::new())
    }
}

fn mail_refused_resume_failed(argv: &[String], _cwd: &str) -> (i32, String, String) {
    record(argv);
    (1, String::new(), String::new())
}

fn journal_row(home: &crate::paths::AgentsHome, row: &Value) {
    crate::claims::append_event_line(&home.events_jsonl(), row, std::time::Duration::from_secs(2))
        .expect("route row lands");
}

fn journal_text(home: &crate::paths::AgentsHome) -> String {
    crate::event_store::journal_text(&home.events_jsonl(), &["help_route"])
}

/// Every root a route step resolves, pinned under one temp dir: the
/// state root, the spaces, the agents home the sweep reads, the claims
/// and the transcript base. A failing assertion writes nothing outside.
struct PinnedRoots {
    _home: crate::claims::EnvVarGuard,
    _spaces: crate::claims::EnvVarGuard,
    _agents: crate::claims::EnvVarGuard,
    _claims: crate::claims::EnvVarGuard,
    _projects: crate::claims::EnvVarGuard,
}

impl PinnedRoots {
    /// Pin under `dir` and name the agents home the sweep reads.
    fn under(dir: &Path) -> (Self, crate::paths::AgentsHome) {
        let at = |rel: &str| dir.join(rel).to_string_lossy().into_owned();
        (
            Self {
                _home: crate::claims::EnvVarGuard::set("FNO_HOME", &dir.to_string_lossy()),
                _spaces: crate::claims::EnvVarGuard::set("FNO_SPACES_DIR", &at("spaces")),
                _agents: crate::claims::EnvVarGuard::set("FNO_AGENT_HOME", &at("agents")),
                _claims: crate::claims::EnvVarGuard::set("FNO_CLAIMS_ROOT", &at("claims")),
                _projects: crate::claims::EnvVarGuard::set(
                    crate::claude_drive::PROJECTS_DIR_ENV,
                    &at("projects"),
                ),
            },
            crate::paths::AgentsHome::at(dir.join("agents")),
        )
    }
}

/// A route row written `secs` ago.
fn aged_row(secs: i64, run: &str, node: &str, data: Value) -> Value {
    let ts = (chrono::Utc::now() - chrono::Duration::seconds(secs)).to_rfc3339();
    json!({
        "ts": ts,
        "v": 1,
        "type": "help_route",
        "source": "help-router",
        "run": run,
        "node": node,
        "data": data,
    })
}

/// A due timer wakes its session once. The `fired` row takes the
/// timer's key, so the next sweep leaves the timer alone.
#[test]
fn a_due_timer_fires_once_and_records_its_leg() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let (_roots, home) = PinnedRoots::under(dir.path());
    let _stub = StubbedRun::install(reached);
    journal_row(
        &home,
        &aged_row(
            600,
            "run-timer-once",
            "x-timer",
            json!({"class": "wait", "route": "timer", "to": "run-timer-once", "backoff_secs": 300, "turn": "turn-once"}),
        ),
    );
    sweep(&home, dir.path());
    sweep(&home, dir.path());
    let rows = journal_text(&home);
    assert_eq!(
        rows.matches("\"route\":\"fired\"").count(),
        1,
        "one fired row for one timer: {rows}"
    );
    assert!(
        rows.contains("\"delivery\":\"handed\"") && rows.contains("\"leg\":\"mail\""),
        "the fired row names the leg that landed: {rows}"
    );
    assert_eq!(
        calls_mentioning("run-timer-once"),
        1,
        "two sweeps, one wake"
    );
}

/// A wake whose live hop fails retires the timer after one try, with
/// the leg that took it. Here the mail leg queued durably and the
/// resume hop failed, so the row names the durable leg: the bytes land
/// at the session's next drain, and a session that cannot be woken is
/// not asked a second time.
#[test]
fn a_failed_timer_wake_retires_after_one_try() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let (_roots, home) = PinnedRoots::under(dir.path());
    let _stub = StubbedRun::install(durable_then_failed);
    journal_row(
        &home,
        &aged_row(
            600,
            "run-timer-lost",
            "x-timer",
            json!({"class": "wait", "route": "timer", "to": "run-timer-lost", "backoff_secs": 300, "turn": "turn-lost"}),
        ),
    );
    sweep(&home, dir.path());
    sweep(&home, dir.path());
    let rows = journal_text(&home);
    assert_eq!(
        rows.matches("\"route\":\"fired\"").count(),
        1,
        "one fired row for one timer: {rows}"
    );
    assert!(
        rows.contains("\"delivery\":\"queued\"") && rows.contains("\"leg\":\"durable\""),
        "the fired row names the leg that took the wake: {rows}"
    );
    assert_eq!(
        calls_mentioning("run-timer-lost"),
        2,
        "two sweeps, and one try runs a mail and a resume"
    );
}

/// A wake whose mail was refused and whose resume exited nonzero reached
/// nobody: the row reads failed, never queued.
#[test]
fn a_wake_that_reached_nobody_records_failed() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let (_roots, home) = PinnedRoots::under(dir.path());
    let _stub = StubbedRun::install(mail_refused_resume_failed);
    journal_row(
        &home,
        &aged_row(
            600,
            "run-timer-nobody",
            "x-timer",
            json!({"class": "wait", "route": "timer", "to": "run-timer-nobody", "backoff_secs": 300, "turn": "turn-nobody"}),
        ),
    );
    sweep(&home, dir.path());
    let rows = journal_text(&home);
    assert!(
        rows.contains("\"delivery\":\"failed\"") && !rows.contains("\"delivery\":\"queued\""),
        "a wake no lane took reads failed: {rows}"
    );
}

/// The read proof, admit arm: a delivered route whose recipient
/// transcript holds its proof records `read`, and no sweep climbs it
/// afterwards. A queued route counts the same as a handed one.
#[test]
fn a_proven_read_records_read_and_never_climbs() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let (_roots, home) = PinnedRoots::under(dir.path());
    let projects = dir.path().join("projects").join("one");
    std::fs::create_dir_all(&projects).expect("projects dir");
    let recipient = "11111111-2222-4333-8444-555555555555";
    let run = "run-read-proof";
    let proofs = ["turn-read", "turn-queued"]
        .iter()
        .map(|turn| {
            format!(
                "mail read: {}\n",
                read_proof(run, HelpClass::Question, turn)
            )
        })
        .collect::<String>();
    std::fs::write(projects.join(format!("{recipient}.jsonl")), proofs)
        .expect("recipient transcript");
    let route = |turn: &str, delivery: &str| json!({"class": "question", "route": "off-session", "to": recipient, "delivery": delivery, "leg": "mail", "ladder": 0, "turn": turn});
    let _stub = StubbedRun::install(reached);
    let handed = route("turn-read", "handed");
    let queued = route("turn-queued", "queued");
    journal_row(&home, &aged_row(3600, run, "x-read", handed));
    journal_row(&home, &aged_row(3600, run, "x-read", queued));
    sweep(&home, dir.path());
    sweep(&home, dir.path());
    let rows = journal_text(&home);
    assert_eq!(
        rows.matches("\"route\":\"read\"").count(),
        2,
        "one read row per read route: {rows}"
    );
    assert!(
        !rows.contains("\"route\":\"climbed\""),
        "climbed a route the recipient read: {rows}"
    );
    assert_eq!(calls_mentioning(run), 0, "a read route starts no child");
}

/// The read proof, withhold arm: the same handed route climbs once its
/// holder's beat passes while its own proof is missing from the recipient's
/// transcript. The climbed row keeps the node, so it takes the row's key
/// and the next sweep leaves it alone.
#[test]
fn an_unread_route_climbs_once_on_its_own_key() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let (_roots, home) = PinnedRoots::under(dir.path());
    let _stub = StubbedRun::install(reached);
    let unread = "22222222-2222-4333-8444-555555555555";
    // The recipient read an earlier route from this sender. That proof
    // sits in its transcript and must not read this route.
    let projects = dir.path().join("projects").join("one");
    std::fs::create_dir_all(&projects).expect("projects dir");
    let earlier = read_proof("run-climb-once", HelpClass::EnvDenied, "turn-earlier");
    std::fs::write(
        projects.join(format!("{unread}.jsonl")),
        format!("mail read: {earlier}\n"),
    )
    .expect("recipient transcript");
    journal_row(
        &home,
        &aged_row(
            3600,
            "run-climb-once",
            "x-climb",
            json!({"class": "env-denied", "route": "off-session", "to": unread, "delivery": "handed", "leg": "mail", "ladder": 0, "turn": "turn-climb"}),
        ),
    );
    sweep(&home, dir.path());
    sweep(&home, dir.path());
    let rows = journal_text(&home);
    assert_eq!(
        rows.matches("\"route\":\"climbed\"").count(),
        1,
        "one climb for one lease: {rows}"
    );
    assert!(
        rows.lines()
            .filter(|line| line.contains("\"route\":\"climbed\""))
            .all(|line| line.contains("\"node\":\"x-climb\"")),
        "the climbed row dropped its node: {rows}"
    );
    assert_eq!(
        calls_mentioning("run-climb-once"),
        1,
        "the second sweep climbed again"
    );
}

/// A recipient on a harness with no readable per-session file (opencode,
/// agy) has no transcript to prove a read, so its handed route climbs once
/// when the clock passes instead of holding the route.
#[test]
fn a_recipient_with_no_readable_transcript_climbs_when_the_clock_passes() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let (_roots, home) = PinnedRoots::under(dir.path());
    let _stub = StubbedRun::install(reached);
    let opencode = "ses_0123456789abcdefghijklmnop";
    assert!(recipient_transcript(opencode).is_none());
    journal_row(
        &home,
        &aged_row(
            3600,
            "run-no-transcript",
            "x-no-transcript",
            json!({"class": "env-denied", "route": "off-session", "to": opencode, "delivery": "handed", "leg": "mail", "ladder": 0, "turn": "turn-nt"}),
        ),
    );
    sweep(&home, dir.path());
    let rows = journal_text(&home);
    assert_eq!(
        rows.matches("\"route\":\"climbed\"").count(),
        1,
        "an unreadable recipient must climb once: {rows}"
    );
}

/// A holder the route addressed directly and never read the delivery
/// hands the route to the ladder's first rung, the node lead, and not to
/// the rung above it.
#[test]
fn an_unread_holder_hands_the_route_to_the_ladders_first_rung() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let (_roots, home) = PinnedRoots::under(dir.path());
    std::fs::create_dir_all(dir.path().join("claims")).expect("claims root");
    let holder = "harness-silent-holder";
    let acquired = crate::claims::acquire(
        "node:x-silent-holder",
        "target-session:harness-silent-holder",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            identity: Some((holder.to_string(), "claude".to_string())),
            root: None,
            events_dir: Some(dir.path().join("claim-events")),
            ..Default::default()
        },
    );
    assert!(
        matches!(acquired, crate::claims::AcquireOutcome::Acquired(_)),
        "the claim was not acquired: {acquired:?}"
    );
    let _stub = StubbedRun::install(reached);
    journal_row(
        &home,
        &aged_row(
            3600,
            "run-holder-unread",
            "x-silent-holder",
            json!({"class": "held", "route": "off-session", "to": holder, "delivery": "handed", "leg": "mail", "ladder": 0, "turn": "turn-holder"}),
        ),
    );
    sweep(&home, dir.path());
    let rows = journal_text(&home);
    assert_eq!(
        rows.matches("\"route\":\"climbed\"").count(),
        1,
        "one climb for one lease: {rows}"
    );
    let filings = RUN_CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|argv| argv.join(" "))
        .collect::<Vec<String>>();
    assert_eq!(
        filings.len(),
        1,
        "the climb ran an unexpected child: {filings:?}"
    );
    assert!(
        filings
            .iter()
            .all(|filing| filing.contains("ladder rung 0")),
        "the climb skipped the ladder's first rung: {filings:?}"
    );
}

/// A codex thread keeps no Claude transcript. Its rollout holds the mail,
/// so the proof search reads that and the route records `read`.
#[test]
fn a_codex_recipient_proves_a_read_from_its_rollout() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let (_roots, home) = PinnedRoots::under(dir.path());
    let _codex =
        crate::claims::EnvVarGuard::set("CODEX_HOME", &dir.path().join("codex").to_string_lossy());
    let sessions = dir.path().join("codex").join("sessions");
    std::fs::create_dir_all(&sessions).expect("codex sessions");
    let recipient = "01a1fca9-28cc-7bd2-8d82-72796e1e2942";
    let run = "run-codex-read";
    std::fs::write(
        sessions.join(format!("rollout-{recipient}.jsonl")),
        format!(
            "mail read: {}\n",
            read_proof(run, HelpClass::Question, "turn-codex")
        ),
    )
    .expect("codex rollout");
    let _stub = StubbedRun::install(reached);
    journal_row(
        &home,
        &aged_row(
            3600,
            run,
            "x-codex",
            json!({"class": "question", "route": "off-session", "to": recipient, "delivery": "handed", "leg": "mail", "ladder": 0, "turn": "turn-codex"}),
        ),
    );
    sweep(&home, dir.path());
    let rows = journal_text(&home);
    assert!(
        rows.contains("\"route\":\"read\""),
        "no read row for a codex recipient: {rows}"
    );
    assert!(
        !rows.contains("\"route\":\"climbed\""),
        "climbed a route the codex recipient read: {rows}"
    );
    assert_eq!(calls_mentioning(run), 0, "a read route starts no child");
}

/// A timer route lands in the journal the sweep reads. The mirror went
/// to another store, so no wait timer ever fired. The wake target is the
/// harness session id, not the run id the row is filed under.
#[test]
fn an_emitted_timer_lands_in_the_journal_the_sweep_reads() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let (_roots, home) = PinnedRoots::under(dir.path());
    route_emitted_distress(
        dir.path(),
        "run-mirror",
        Some("harness-mirror"),
        Some("x-mirror"),
        HelpClass::Wait,
        "ci pending",
        None,
        0,
        "turn-mirror",
    );
    let rows = journal_text(&home);
    assert!(
        rows.contains("\"route\":\"timer\"") && rows.contains("\"turn\":\"turn-mirror\""),
        "no timer row in the sweep's journal: {rows}"
    );
    assert!(
        rows.contains("\"to\":\"harness-mirror\""),
        "the wake target is not the harness session id: {rows}"
    );
}

/// A holder's own held help is no recipient. Under either of the
/// sender's ids it records `holder-self` and starts no child, so it
/// mails itself nothing and resumes itself never.
#[test]
fn a_holders_own_held_help_sends_nothing_to_itself() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let (_roots, home) = PinnedRoots::under(dir.path());
    std::fs::create_dir_all(dir.path().join("claims")).expect("claims root");
    let holder = "harness-own-holder";
    let acquired = crate::claims::acquire(
        "node:x-own-holder",
        "target-session:harness-own-holder",
        crate::claims::AcquireOpts {
            pid: Some(std::process::id()),
            identity: Some((holder.to_string(), "claude".to_string())),
            root: None,
            events_dir: Some(dir.path().join("claim-events")),
            ..Default::default()
        },
    );
    assert!(
        matches!(acquired, crate::claims::AcquireOutcome::Acquired(_)),
        "the claim was not acquired: {acquired:?}"
    );
    let _stub = StubbedRun::install(reached);
    let node = Some("x-own-holder");
    // Loop-check files under the manifest's run id and names the harness id.
    route_emitted_distress(
        dir.path(),
        "run-own-holder",
        Some(holder),
        node,
        HelpClass::Held,
        "parked by the lead",
        None,
        0,
        "turn-own-a",
    );
    // The stop hook files under the harness id.
    route_emitted_distress(
        dir.path(),
        holder,
        Some(holder),
        node,
        HelpClass::Held,
        "parked by the lead",
        None,
        1,
        "turn-own-b",
    );
    let self_mail = calls_mentioning(holder) + calls_mentioning("run-own-holder");
    assert_eq!(self_mail, 0, "the holder mailed or resumed itself");
    let rows = journal_text(&home);
    assert_eq!(
        rows.matches("\"route\":\"holder-self\"").count(),
        2,
        "one holder-self row per help: {rows}"
    );
    assert!(
        !rows.contains("\"route\":\"off-session\""),
        "routed the holder to itself: {rows}"
    );
    // No claim names a holder for this node. The route takes the ladder
    // from its first rung, and an empty ladder files from that rung.
    route_emitted_distress(
        dir.path(),
        "run-no-holder",
        Some("harness-no-sender"),
        Some("x-no-holder"),
        HelpClass::Held,
        "claim held",
        None,
        0,
        "turn-own-c",
    );
    assert_eq!(
        calls_mentioning("x-no-holder"),
        1,
        "one filing for the unreachable holder"
    );
    let filings = RUN_CALLS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|argv| argv.join(" ").contains("x-no-holder"))
        .map(|argv| argv.join(" "))
        .collect::<Vec<String>>();
    assert!(
        filings
            .iter()
            .all(|filing| filing.contains("ladder rung 0")),
        "the route skipped the ladder and filed from its top: {filings:?}"
    );
}

/// An unreachable holder takes the lead ladder like any other help, so
/// the user page is never its first stop. A lead recipient climbs one
/// rung, and the top rung files.
#[test]
fn an_unreachable_holder_takes_the_ladder_before_the_user_page() {
    assert_eq!(
        unresolved_step(Recipient::Holder, 0),
        UnresolvedStep::TakeLadder
    );
    assert_eq!(
        unresolved_step(Recipient::EvidenceHolder, 0),
        UnresolvedStep::TakeLadder
    );
    assert_eq!(
        unresolved_step(Recipient::Lead, 0),
        UnresolvedStep::Climb,
        "a lead recipient climbs instead of starting over"
    );
    assert_eq!(
        unresolved_step(Recipient::Ladder, LADDER_TOP - 1),
        UnresolvedStep::Climb
    );
    assert_eq!(
        unresolved_step(Recipient::Ladder, LADDER_TOP),
        UnresolvedStep::Page
    );
}

/// Every class has a fixture line: the completeness gate that fails a
/// new enum arm with no fixture, naming the class.
#[test]
fn every_class_has_a_fixture_line() {
    let all = [
        HelpClass::StalePlan,
        HelpClass::MissingPrereq,
        HelpClass::CiRed,
        HelpClass::Stuck,
        HelpClass::Held,
        HelpClass::Wait,
        HelpClass::EnvDenied,
        HelpClass::GateDeadlock,
        HelpClass::GateUnsatisfiable,
        HelpClass::Question,
        HelpClass::Budget,
        HelpClass::Unclassified,
    ];
    let fixture_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/distress");
    for class in all {
        let needle = format!("class=\\\"{}\\\"", class.as_str());
        let mut found = false;
        let entries = std::fs::read_dir(&fixture_dir)
            .unwrap_or_else(|e| panic!("fixture dir unreadable: {e}"));
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let body = std::fs::read_to_string(&path).unwrap_or_default();
            if body.contains(&needle) {
                found = true;
                break;
            }
        }
        assert!(
            found,
            "class {} has no fixture line in tests/fixtures/distress/",
            class.as_str()
        );
    }
}

/// The checked-in page matches the rendered page; HELP_ROUTING_BLESS=1
/// rewrites it instead.
#[test]
fn checked_in_routing_page_matches_the_renderer() {
    let page_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/architecture/help-routing.md");
    let rendered = render_routing_page();
    if std::env::var("HELP_ROUTING_BLESS").ok().as_deref() == Some("1") {
        if let Some(parent) = page_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&page_path, &rendered).unwrap();
        return;
    }
    let checked_in = std::fs::read_to_string(&page_path).unwrap_or_default();
    assert_eq!(
        checked_in, rendered,
        "docs/architecture/help-routing.md is stale; rerun with HELP_ROUTING_BLESS=1"
    );
}

#[test]
fn route_body_names_the_asking_harness_session() {
    let session = "9a063cd3-69d4-415a-ada5-649b0164189c";
    let body = route_body(
        "run-id",
        Some(session),
        HelpClass::Question,
        "turn",
        "help",
        None,
        "",
        None,
    );
    assert!(body.ends_with(&format!("\nasker: {session}")));
    let body = route_body(
        "run-id",
        None,
        HelpClass::Question,
        "turn",
        "help",
        None,
        "",
        None,
    );
    assert!(body.ends_with("\nasker: none"));
}

#[test]
fn a_deferred_nodes_help_arms_no_route() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let (_roots, home) = PinnedRoots::under(dir.path());
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", dir.path().to_str().unwrap());
    let graph = crate::graph_get::graph_path_for(dir.path());
    crate::graph_store::seed_rows(
        &graph,
        &[serde_json::json!({
            "id":"x-park", "slug":"x-park", "title":"parked", "type":"bug",
            "status":"deferred", "priority":"p2",
            "deferred_at":"2026-06-05T00:00:00Z", "deferred_reason":"waiting"
        })],
    )
    .unwrap();
    for class in [HelpClass::Wait, HelpClass::Question] {
        route_emitted_distress(
            dir.path(),
            "run",
            Some("worker"),
            Some("x-park"),
            class,
            "waiting",
            None,
            0,
            "turn-park",
        );
    }
    for route in ["timer", "off-session"] {
        let row = aged_row(
            3600,
            "run",
            "x-park",
            json!({"route":route,"class":"wait","turn":"turn-park","backoff_secs":0,"delivery":"queued"}),
        );
        act_on_route_row(&home, dir.path(), &row, now_epoch(), &mut |node| {
            node_is_deferred(dir.path(), node)
        });
    }
    assert!(!journal_text(&home).contains("turn-park"));
}

/// The ask door refuses a question on a done node, so an unread help there
/// ends in one `closed` row and starts no child on any later sweep.
#[test]
fn a_done_nodes_help_closes_instead_of_asking_every_sweep() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let (_roots, home) = PinnedRoots::under(dir.path());
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", dir.path().to_str().unwrap());
    let _run = StubbedRun::install(mail_refused_resume_failed);
    crate::graph_store::seed_rows(
        &crate::graph_get::graph_path_for(dir.path()),
        &[json!({
            "id":"x-shut", "slug":"x-shut", "title":"shipped", "type":"bug",
            "status":"done", "priority":"p2", "completed_at":"2026-06-05T00:00:00Z"
        })],
    )
    .unwrap();
    journal_row(
        &home,
        &aged_row(
            7200,
            "run-shut",
            "x-shut",
            json!({"route":"climbed","class":"gate-deadlock","to":"lead-gone",
                   "delivery":"queued","ladder":2,"turn":"turn-shut"}),
        ),
    );
    for _ in 0..2 {
        sweep(&home, dir.path());
    }
    let journal = journal_text(&home);
    assert_eq!(
        journal.matches("\"route\":\"closed\"").count(),
        1,
        "{journal}"
    );
    assert_eq!(calls_mentioning("x-shut"), 0);
}

#[test]
fn sweep_reads_deferred_status_once_and_only_for_actionable_rows() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let (_roots, home) = PinnedRoots::under(dir.path());
    let mut reads = 0;
    let mut check = |expected| {
        sweep_with_deferred_read(&home, dir.path(), || {
            reads += 1;
            read_deferred_nodes(dir.path())
        });
        assert_eq!(reads, expected);
    };
    for (run, data) in [
        ("retired", json!({"route":"fired"})),
        ("future", json!({"route":"timer", "backoff_secs":86400})),
        ("invalid", json!({"route":"off-session", "delivery":"none"})),
        ("", json!({"route":"timer", "backoff_secs":0})),
    ] {
        journal_row(&home, &aged_row(0, run, "x-park", data));
    }
    check(0);
    let graph = crate::graph_get::graph_path_for(dir.path());
    crate::graph_store::seed_rows(
        &graph,
        &[json!({
            "id":"x-park", "slug":"x-park", "title":"parked", "type":"bug",
            "status":"deferred", "priority":"p2",
            "deferred_at":"2026-06-05T00:00:00Z", "deferred_reason":"waiting"
        })],
    )
    .unwrap();
    for run in ["due-one", "due-two"] {
        journal_row(
            &home,
            &aged_row(
                3600,
                run,
                "x-park",
                json!({"route":"timer", "backoff_secs":0}),
            ),
        );
    }
    check(1);
    assert_eq!(
        journal_text(&home).matches("\"route\":\"fired\"").count(),
        1
    );
}

/// The ask door as far as a help needs it: it files the row it was asked for.
fn files_the_ask(argv: &[String], _cwd: &str) -> (i32, String, String) {
    record(argv);
    let after = |flag: &str| {
        let at = argv.iter().position(|arg| arg == flag)?;
        argv.get(at + 1).cloned()
    };
    let (Some(file), Some(subject)) = (after("--question-file"), after("--subject")) else {
        return (1, String::new(), String::new());
    };
    let text = std::fs::read_to_string(file).unwrap();
    let qid = format!("q-aa{}", crate::loopcheck::digest8(&subject));
    let class = text
        .contains("class: gate-override")
        .then_some("gate-override");
    let row = json!({"ts": crate::loopcheck::now_rfc3339_utc(), "type": "operator_question",
        "source": "test", "data": {"question_id": qid, "question": text, "subject": subject,
        "class": class, "node": after("--node")}});
    let home = crate::paths::AgentsHome::from_env();
    crate::provider_cap::append_questions_row(&crate::provider_cap::questions_path(&home), &row)
        .unwrap();
    (0, qid, String::new())
}

/// The key of a help with no node is its session and its reason, so the same
/// help files once however often it is said or climbs, and another reason is
/// another question. Only a lead sees either.
#[test]
fn a_help_with_no_node_files_one_question_per_reason_for_a_lead() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let (_roots, home) = PinnedRoots::under(dir.path());
    let _state = crate::claims::EnvVarGuard::set("FNO_STATE_DIR", dir.path().to_str().unwrap());
    let ask = |reason: &str, turn: &str| {
        let class = HelpClass::Stuck;
        file_user_question(dir.path(), "s-free", None, class, reason, None, 0, 3, turn)
    };
    {
        let _run = StubbedRun::install(mail_refused_resume_failed);
        assert!(
            !ask("the vault is locked", "turn-0"),
            "a refused ask stays open"
        );
    }
    let _run = StubbedRun::install(files_the_ask);
    assert!(ask("the vault is locked", "turn-1"));
    assert!(ask("the vault is locked", "turn-2"));
    let climbs = json!({"route":"off-session","class":"stuck","to":"lead-gone",
        "delivery":"queued","ladder":2,"turn":"turn-3","reason":"the vault is locked"});
    journal_row(&home, &aged_row(7200, "s-free", "", climbs));
    sweep(&home, dir.path());
    assert!(journal_text(&home).contains("\"route\":\"climbed\""));
    assert_eq!(calls_mentioning("blocker:help:s-free:"), 1);
    assert!(ask("the key expired", "turn-4"));
    let index = crate::provider_cap::questions_path(&home);
    let (asked, _) = crate::question_intake::question_rows(&index);
    assert_eq!(asked.len(), 2, "{asked:?}");
    for row in asked.values() {
        assert!(row.pointer("/data/node").unwrap().is_null(), "{row}");
        assert!(!crate::question_ladder::envelope_on_board(row), "{row}");
    }
}
