use super::*;

#[test]
fn live_vocabulary_const_predicate_and_serde_names_agree_per_variant() {
    // (variant, serde name, holds a live process)
    let all = [
        (AgentStatus::Spawning, "spawning", true),
        (AgentStatus::Ready, "ready", true),
        (AgentStatus::Idle, "idle", true),
        (AgentStatus::Busy, "busy", true),
        (AgentStatus::Live, "live", true),
        (AgentStatus::Restarting, "restarting", true),
        (AgentStatus::Orphaned, "orphaned", false),
        (AgentStatus::Failed, "failed", false),
        (AgentStatus::Exited, "exited", false),
        (AgentStatus::PermanentDead, "permanent_dead", false),
    ];
    for (status, word, liveish) in all {
        assert_eq!(
            status.as_str(),
            word,
            "{word}: as_str is not the variant's serde name"
        );
        let wire = serde_json::to_value(&status).expect("AgentStatus serializes");
        assert_eq!(wire.as_str(), Some(word), "{word}: serde rename drifted");
        assert_eq!(
            status_is_liveish(&status),
            liveish,
            "{word}: predicate liveness drifted"
        );
        assert_eq!(
            AgentStatus::LIVE_STATUSES.contains(&word),
            liveish,
            "{word}: const membership drifted"
        );
    }
    // Every const word parses back to a live variant, so a serde rename
    // must land in the const in the same commit.
    for word in AgentStatus::LIVE_STATUSES {
        let parsed: AgentStatus = serde_json::from_value(serde_json::json!(word))
            .unwrap_or_else(|e| panic!("const word {word:?} is not a serde name: {e}"));
        assert!(
            status_is_liveish(&parsed),
            "const word {word:?} is not liveish"
        );
    }
}

#[test]
fn gate_node_from_params_reads_a_set_node_and_drops_a_blank_one() {
    assert_eq!(gate_node_from_params(&serde_json::json!({})), None);
    assert_eq!(
        gate_node_from_params(&serde_json::json!({"node": ""})),
        None
    );
    assert_eq!(
        gate_node_from_params(&serde_json::json!({"node": "  "})),
        None
    );
    assert_eq!(
        gate_node_from_params(&serde_json::json!({"node": 5})),
        None,
        "a non-string node is not a node"
    );
    assert_eq!(
        gate_node_from_params(&serde_json::json!({"node": "x-8888"})),
        Some("x-8888".to_string())
    );
    assert_eq!(
        gate_node_from_params(&serde_json::json!({"node": " x-7777 "})),
        Some("x-7777".to_string())
    );
}

#[test]
fn a_spawn_preflight_names_a_missing_cwd_over_the_binary() {
    let base = std::env::temp_dir().join(format!(
        "fno-preflight-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let missing = base.join("gone");
    let reason =
        spawn_not_found_reason("claude", &missing, None).expect("a missing cwd is a named reason");
    assert!(
        reason.contains(&missing.display().to_string()),
        "reason names the cwd: {reason}"
    );
    assert!(reason.contains("cwd is missing"), "{reason}");
}

#[test]
fn a_spawn_preflight_names_a_binary_off_path() {
    let dir = std::env::temp_dir();
    let reason = spawn_not_found_reason("fno-no-such-cli-preflight-probe", &dir, None)
        .expect("an unresolvable binary is a named reason");
    assert!(reason.contains("not found on PATH"), "{reason}");
    assert!(
        reason.contains("fno-no-such-cli-preflight-probe"),
        "{reason}"
    );
}

#[test]
fn a_spawn_preflight_passes_a_real_pair() {
    let dir = std::env::temp_dir();
    assert_eq!(spawn_not_found_reason("sh", &dir, None), None);
}

#[test]
fn a_spawn_preflight_resolves_against_the_child_path_override() {
    let dir = std::env::temp_dir().join(format!(
        "fno-preflight-bin-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = crate::write_exec_stub(&dir, "fno-fake-cli-probe", "#!/bin/sh\nexit 0\n");
    // The parent PATH lacks the fake; the child PATH override finds it.
    assert_eq!(
        spawn_not_found_reason(
            "fno-fake-cli-probe",
            &dir,
            Some(fake.parent().unwrap().as_os_str())
        ),
        None
    );
    let reason = spawn_not_found_reason("fno-fake-cli-probe", &dir, None)
        .expect("the parent PATH misses the fake");
    assert!(reason.contains("not found on PATH"), "{reason}");
}

#[test]
fn phase_rows() {
    for seed in [
        "$fno:review high --comment",
        "/fno:review x",
        "/code-review this diff",
        "/review x-1",
    ] {
        let refusal = review_session_gate(&GateInput {
            seed: Some(seed.to_string()),
            ..Default::default()
        })
        .expect(seed);
        assert_eq!(refusal.exit_code, EXIT_REVIEW_SESSION);
        let receipt = refusal.receipt.as_ref().unwrap();
        assert_eq!(receipt["reason"], "review_session");
        let remedy = receipt["remedy"].as_str().unwrap();
        assert!(remedy.contains("/fno:review"));
        assert!(remedy.contains("$fno:review"));
        assert!(verdict_line(&refusal)
            .starts_with("spawn-gate: refused on review (review_session, exit 89)"));
    }

    for (seed, phase) in [
        ("/fno:triage deep", Some("review")),
        ("/code-review this diff", Some("do")),
    ] {
        let refusal = review_session_gate(&GateInput {
            seed: Some(seed.to_string()),
            session_phase: phase.map(str::to_string),
            ..Default::default()
        })
        .expect(seed);
        assert_eq!(refusal.exit_code, EXIT_REVIEW_SESSION);
    }

    for seed in [
        "/fno:think why",
        "/fno:target x-1",
        "review the diff",
        "/Users/x/review",
        "",
    ] {
        assert!(review_session_gate(&GateInput {
            seed: Some(seed.to_string()),
            ..Default::default()
        })
        .is_none());
    }
    assert!(review_session_gate(&GateInput::default()).is_none());

    let src = include_str!("spawn_gate.rs");
    let loop_at = src
        .find("\n    loop {\n")
        .expect("run_gate's queue loop must be present");
    let bind_at = src
        .find("let mut axes_read = serde_json::Map::new();")
        .expect("axes_read binding must be present");
    assert!(
        bind_at > loop_at,
        "axes_read must reset per pass: it sits before the queue loop"
    );
    assert!(
        !src[loop_at..bind_at].lines().any(|l| l.starts_with('}')),
        "axes_read binding drifted outside the queue loop"
    );
}

/// The no_wait specimen renders the verdict line the plan pins: axis and
/// breach named, figures from the receipt in key order.
#[test]
fn verdict_rows() {
    let refusal = Refusal::with_receipt(
        EXIT_NO_WAIT,
        serde_json::json!({
            "status": "refused",
            "reason": "no_wait",
            "axis": "max_live",
            "axes_read": {"cpu": "admit", "slots": "15/15 queued"},
            "held_on": "max_live",
            "max_live": 15,
            "count": 15,
            "current_count": 15,
            "slot_rows": ["w1", "w2"],
            "waiting_on_operator": [],
        }),
    );
    assert_eq!(
            verdict_line(&refusal),
            "spawn-gate: refused on max_live (no_wait, exit 76): max_live=15, count=15, current_count=15"
        );

    let refusal = Refusal::with_receipt(
        EXIT_TERRITORY_CAP,
        serde_json::json!({
            "status": "refused",
            "reason": "territory_cap",
            "territory": "team-x",
            "count": 3,
            "current_count": 3,
            "max_live_per_territory": 3,
            "live_blueprints": ["bp-a", "bp-b"],
        }),
    )
    .ev("axis", serde_json::json!("territory"));
    assert_eq!(
            verdict_line(&refusal),
            "spawn-gate: refused on territory (territory_cap, exit 86): territory=team-x, count=3, current_count=3, max_live_per_territory=3"
        );

    let refusal = Refusal::code(EXIT_FLEET_STOP);
    assert_eq!(
        verdict_line(&refusal),
        "spawn-gate: refused on fleet-stop (fleet-stop, exit 82)"
    );

    let refusal = Refusal::code(42);
    assert_eq!(
        verdict_line(&refusal),
        "spawn-gate: refused on unknown (unknown, exit 42)"
    );

    let refusal = Refusal::code(EXIT_LEAD_SHARE)
        .ev("reason", serde_json::json!("lead_share"))
        .ev("lead", serde_json::json!("abc12345"))
        .ev("held", serde_json::json!(5))
        .ev("share", serde_json::json!(3))
        .ev("max_live", serde_json::json!(15))
        .ev("leads", serde_json::json!(2));
    assert_eq!(
            verdict_line(&refusal),
            "spawn-gate: refused on lead_share (lead_share, exit 80): lead=abc12345, held=5, share=3, max_live=15, leads=2"
        );

    let m = MemoryReading {
        avail: Some(35.9),
        swap: Some(85.5),
        swapin_bps: None,
    };
    let line = ram_readings_line(&m, 2.0, 90.0);
    assert!(
        line.starts_with("spawn-gate note: ram readings:"),
        "got: {line}"
    );
    assert!(!line.starts_with("spawn-gate:"), "got: {line}");

    const NEEDLE: &str = concat!("spawn-gate", ": ");
    const BARRED: [&str; 9] = [
        "proceeding",
        "readings",
        "not refusing",
        "admitting",
        "non-fatal",
        "forced past",
        "ignored",
        "uncounted",
        "degraded",
    ];
    for file in [
        include_str!("spawn_gate.rs"),
        include_str!("spawn_gate_lanes.rs"),
    ] {
        for line in file.lines() {
            if line.contains(NEEDLE) {
                for word in BARRED {
                    assert!(
                        !line.contains(word),
                        "pass-path word {word:?} beside the verdict marker in: {line}"
                    );
                }
            }
        }
    }
}

/// A territory refusal: the event's axis wins over the receipt's, and
/// the live_blueprints array never enters the figures.

/// No receipt and no event: the line still names the exit.

/// A receipt-less refusal keeps its measurements in the event; the
/// verdict falls back to the event's scalars so the breach is named.

/// The readings of an admitted spawn carry the note prefix, never the
/// verdict marker.

/// The marker is the refusal wire format (advance.py and
/// dispatch_launch.rs both key on it). A pass-path word beside the
/// marker breaks the readers, so the source itself is scanned.

/// A refusal receipt carries only the readings of the pass that refused.
/// No fixture can flip the CPU payload between queue
/// passes (the test seam is one static env var), so the plan's fallback
/// pins it structurally: the binding must sit inside run_gate's queue
/// loop, not before it.

/// The receipt names swap when the ceiling fires beside live swap-ins.
#[test]
fn ram_floor_rows() {
    let term = ram_floor_term(
        Some(24.0),
        4.0,
        Some(92.6),
        Some(SWAPIN_REFUSE_BYTES_PER_S),
        90.0,
    );
    assert_eq!(term.as_ref().map(|(r, _)| *r), Some("swap_pressure"));
    let msg = term.unwrap().1;
    assert!(msg.contains("swap"), "the failing term must be named");
    assert!(msg.contains("MiB/s"), "the message names the swap-in rate");

    let term = ram_floor_term(
        Some(1.0),
        4.0,
        Some(95.0),
        Some(SWAPIN_REFUSE_BYTES_PER_S),
        90.0,
    );
    assert_eq!(term.as_ref().map(|(r, _)| *r), Some("ram_floor"));
    assert!(term.unwrap().1.contains("available"));

    assert_eq!(
        ram_floor_term(
            Some(24.0),
            4.0,
            Some(30.0),
            Some(SWAPIN_REFUSE_BYTES_PER_S),
            90.0
        ),
        None
    );

    assert_eq!(ram_floor_term(Some(24.0), 4.0, None, None, 90.0), None);
    assert_eq!(
        ram_floor_term(Some(1.0), 4.0, None, None, 90.0).map(|(r, _)| r),
        Some("ram_floor")
    );

    assert_eq!(
        ram_floor_term(Some(24.0), 4.0, Some(100.0), Some(f64::MAX), 0.0),
        None
    );

    assert_eq!(
        ram_floor_term(Some(24.0), 4.0, Some(94.7), Some(0.0), 90.0),
        None
    );

    let term = ram_floor_term(
        Some(24.11),
        4.0,
        Some(92.6),
        Some(8.0 * 1024.0 * 1024.0),
        90.0,
    );
    assert_eq!(term.as_ref().map(|(r, _)| *r), Some("swap_pressure"));
    let msg = term.unwrap().1;
    assert!(msg.contains("92.6"), "names the swap percent");
    assert!(msg.contains("MiB/s"), "names the swap-in rate");

    assert_eq!(
        ram_floor_term(Some(24.0), 4.0, Some(94.7), None, 90.0),
        None
    );

    let under = SWAPIN_REFUSE_BYTES_PER_S - 1.0;
    assert_eq!(
        ram_floor_term(Some(24.0), 4.0, Some(94.7), Some(under), 90.0),
        None
    );
    assert_eq!(
        ram_floor_term(
            Some(24.0),
            4.0,
            Some(94.7),
            Some(SWAPIN_REFUSE_BYTES_PER_S),
            90.0
        )
        .map(|(r, _)| r),
        Some("swap_pressure")
    );
}

/// Under BOTH terms failing, available is named (the floor an operator
/// tunes first).

/// Plenty of RAM, low swap: no term.

/// An unreadable swap read skips its term (fail open), while a failing
/// available term still refuses.

/// The swap ceiling disabled (`<= 0`) never fires, whatever the machine
/// reads.

/// Allocation alone never refuses: 94.7% against a cap of 90 with no
/// swap-ins admits, because macOS holds swap allocated after pressure
/// ends.

/// The thrash shape stays refused: over-cap swap WITH live swap-ins, and
/// the message names both the percent and the rate.

/// An unreadable swap-in rate fails open even with swap over the cap.

/// One byte per second under the floor admits; at the floor refuses.

/// the macOS swapusage line parses to percent used; a malformed
/// line and a zero total both read as unreadable.
#[test]
fn parse_rows() {
    let line = "total = 18432.00M  used = 17080.75M  free = 1351.25M  (encrypted)";
    let pct = parse_swapusage(line).unwrap();
    assert!((pct - 17080.75 / 18432.0 * 100.0).abs() < 0.01);
    assert_eq!(parse_swapusage("banana"), None);
    assert_eq!(parse_swapusage("total = 0.00M  used = 0.00M"), None);

    // (100000 + 200000 + 50000 + 25000) * 16384
    assert_eq!(parse_vm_stat(VM_STAT), Some(375_000 * 16_384));

    assert_eq!(parse_vm_stat(""), None);
    assert_eq!(parse_vm_stat("something else entirely\n"), None);
    // Header without any "Pages free" line: refuse to guess.
    assert_eq!(
        parse_vm_stat("Mach Virtual Memory Statistics: (page size of 16384 bytes)\n"),
        None
    );
    // Garbage page count: None, not a partial sum.
    let bad = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
Pages free: banana.\n";
    assert_eq!(parse_vm_stat(bad), None);

    let text = "MemTotal:       16384000 kB\nMemFree:         1000000 kB\n\
MemAvailable:    8000000 kB\n";
    assert_eq!(parse_meminfo(text), Some(8_000_000 * 1024));
    assert_eq!(parse_meminfo("MemTotal: 1 kB\n"), None);
    assert_eq!(parse_meminfo("MemAvailable: banana kB\n"), None);

    let (pages, size) = parse_vm_stat_swapins(VM_STAT).unwrap();
    assert_eq!(pages, 19_235_608);
    assert_eq!(size, 16_384);
    // Header but no Swapins line: not a swap-in reading, refuse to guess.
    assert_eq!(
        parse_vm_stat_swapins("Mach Virtual Memory Statistics: (page size of 16384 bytes)\n"),
        None
    );
    assert_eq!(parse_vm_stat_swapins("Swapins: banana.\n"), None);

    assert_eq!(
        parse_proc_vmstat_pswpin("pgfault 123\npswpin 456\npswpout 789\n"),
        Some(456)
    );
    assert_eq!(parse_proc_vmstat_pswpin("pgfault 123\n"), None);
}

const ROOTS: [&str; 1] = ["/Users/x/.fno"];

fn roots() -> Vec<String> {
    ROOTS.iter().map(|r| r.to_string()).collect()
}

/// AC3-HP (Rust side): an active stop refuses at the FIRST boundary -
/// this call runs before `run_gate`'s `FNO_SPAWN_GATE=0` return, so the
/// bypass env cannot wave a spawn through. AC2-HP: the machine brake
/// door one step later refuses the same way and admits an expired one.
#[test]
fn fleet_incident_gate_refuses_a_stopped_record() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let td = tempfile::TempDir::new().unwrap();
    let saved = std::env::var_os("FNO_AGENT_HOME");
    std::env::set_var("FNO_AGENT_HOME", td.path());
    let path = crate::fleet_incident::fleet_stop_path(&crate::paths::AgentsHome::at(td.path()));
    std::fs::create_dir_all(td.path()).unwrap();
    let record = crate::fleet_incident::IncidentRecord {
        version: crate::fleet_incident::STATE_VERSION,
        state: "stopped".into(),
        generation: 3,
        changed_at: "2026-09-11T00:00:00Z".into(),
        changed_by: "op".into(),
        reason: "wedged lock".into(),
        holds: Vec::new(),
        source: Some("file".into()),
        target: None,
        expires_at: None,
        origin: None,
        mail: None,
        mail_session_id: None,
        now: false,
    };
    std::fs::write(&path, serde_json::to_string(&record).unwrap()).unwrap();

    // The stop holds an agent-origin caller only; the human's own typed
    // command is the recovery path and passes.
    std::env::set_var("FNO_AGENT_SELF", "incident-test-worker");
    assert_eq!(
        fleet_incident_gate().err().map(|r| r.exit_code),
        Some(EXIT_FLEET_STOP)
    );
    std::env::remove_var("FNO_AGENT_SELF");
    assert!(fleet_incident_gate().is_ok(), "no identity, no hold");
    match saved {
        Some(v) => std::env::set_var("FNO_AGENT_HOME", v),
        None => std::env::remove_var("FNO_AGENT_HOME"),
    }
    // The machine admission door one boundary later: armed refuses a
    // worker identity with the same exit code and a machine-runaway
    // reason; expired admits; no identity admits under the same armed
    // brake (the human's own typed command is never held here).
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("brake.json");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    std::env::set_var("FNO_MACHINE_BRAKE", &path);
    std::fs::write(
        &path,
        serde_json::json!({
            "until_epoch": now + 600,
            "reason": "machine runaway: load hot for 700s",
            "group": {"name": "claude", "count": 9, "ppid": 1},
        })
        .to_string(),
    )
    .unwrap();
    std::env::set_var("FNO_AGENT_SELF", "gate-admission-test");
    let refusal = crate::spawn_gate_admission::process_admission_gate()
        .err()
        .expect("armed brake refuses");
    assert_eq!(refusal.exit_code, EXIT_FLEET_STOP);
    // One line, and the hold's numbers (seconds left) ride the verdict
    // detail; the prose line is gone.
    let verdict = verdict_line(&refusal);
    assert!(!verdict.contains('\n'), "{verdict}");
    assert!(verdict.contains("machine-runaway"), "{verdict}");
    // The fixture arms the brake for 600s; two clock reads can straddle a
    // second boundary, so assert the shape, not the exact count.
    assert!(verdict.contains("s left"), "{verdict}");
    // No worker identity, no hold: the default door admits.
    std::env::remove_var("FNO_AGENT_SELF");
    assert!(
        crate::spawn_gate_admission::process_admission_gate().is_ok(),
        "a caller with no identity passes the armed brake"
    );
    std::env::set_var("FNO_AGENT_SELF", "gate-admission-test");
    std::fs::write(
        &path,
        serde_json::json!({
            "until_epoch": now - 10,
            "reason": "machine runaway: expired",
            "group": serde_json::Value::Null,
        })
        .to_string(),
    )
    .unwrap();
    assert!(
        crate::spawn_gate_admission::process_admission_gate().is_ok(),
        "an expired brake admits the spawn"
    );
    std::env::remove_var("FNO_AGENT_SELF");
    match std::env::var_os("FNO_MACHINE_BRAKE") {
        Some(v) if v == path.as_os_str() => std::env::remove_var("FNO_MACHINE_BRAKE"),
        _ => {}
    }
}

#[test]
fn lane_rows() {
    // An unknown harness declares nothing at all, which is the only thing
    // this gate refuses.
    assert_eq!(
        state_root_grant_gate("nosuchharness", "thread", &roots())
            .err()
            .map(|r| r.exit_code),
        Some(EXIT_STATE_ROOT_UNGRANTED)
    );
    assert_eq!(
        state_root_grant_gate("claude", "nosuchsubstrate", &roots())
            .err()
            .map(|r| r.exit_code),
        Some(EXIT_STATE_ROOT_UNGRANTED)
    );

    for (harness, substrate) in [
        ("opencode", "pane"),     // measured unsandboxed
        ("opencode", "headless"), // unmeasured, so not refused on a guess
        ("gemini", "headless"),
        ("gemini", "pane"),
        ("gemini", "thread"),
    ] {
        assert!(
            state_root_grant_gate(harness, substrate, &roots()).is_ok(),
            "{harness}/{substrate} declares a stance, so it must pass"
        );
    }

    for (harness, substrate) in [
        ("claude", "thread"),
        ("claude", "headless"),
        ("codex", "thread"),
        ("codex", "headless"),
        ("agy", "thread"),
        ("opencode", "thread"),
    ] {
        assert!(
            state_root_grant_gate(harness, substrate, &roots()).is_ok(),
            "{harness}/{substrate}"
        );
    }

    let contract = crate::harness_capabilities::HarnessContract::packaged().unwrap();
    for (name, caps) in &contract.harness {
        for substrate in ["pane", "thread", "headless"] {
            assert!(
                caps.state_root_stance(substrate).is_some(),
                "{name}/{substrate} declares no stance toward the state root"
            );
        }
    }

    assert!(state_root_grant_gate("gemini", "headless", &[]).is_ok());
}

/// The regression this gate nearly shipped. Its first trigger was "declares
/// no carrier", which refused every opencode pane and gemini spawn. Then an
/// opencode PANE worker was measured acquiring a claim and delivering mail
/// with no grant at all: it is unsandboxed, so it is never denied the root
/// and R3 does not reach it. A lane that works must not be refused.

/// Every harness and substrate the fleet dispatches must declare a stance.
/// Without this the gate's refusal is unreachable in practice and a lane
/// added later inherits silence instead of a loud refusal.

/// The one narrow fail-open case: no root resolved means there is nothing
/// to grant and nothing to refuse.

#[test]
fn fixture_rows() {
    let fixture_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/spawn_gate/gate_escape_spawn_cap_parity.json");
    let raw = std::fs::read_to_string(&fixture_path)
        .unwrap_or_else(|e| panic!("read fixture {}: {e}", fixture_path.display()));
    let fixture: serde_json::Value = serde_json::from_str(&raw).unwrap();
    for sc in fixture["scenarios"].as_array().unwrap() {
        let name = sc["name"].as_str().unwrap();
        let env = sc["env"].clone();
        let get = |k: &str| env.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
        let expect = sc["expect"].as_bool().unwrap();
        assert_eq!(spawn_cap_would_emit(get), expect, "row {name}");
    }

    let fixture_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/spawn_gate/spawn_gate_admission.json");
    let raw = std::fs::read_to_string(&fixture_path)
        .expect("the shared fixture must exist beside the Python suite");
    let doc: serde_json::Value = serde_json::from_str(&raw).expect("fixture is JSON");
    let cases = doc["cases"].as_array().expect("fixture carries cases");
    assert_eq!(cases.len(), 4, "one case per AC branch");
    for case in cases {
        let expected = case["payload"]["admission"]["verdict"].as_str().unwrap();
        let expected_reason = case
            .pointer("/payload/admission/reason")
            .and_then(Value::as_str)
            .expect("fixture carries the admission reason");
        let payload = serde_json::to_string(&case["payload"]).unwrap();
        let admission = check_cpu_axis(Some(&payload), None);
        assert_eq!(admission.verdict, expected, "case {} drifted", case["name"]);
        assert_eq!(
            admission.reason, expected_reason,
            "case {} must print the payload's sentence verbatim",
            case["name"]
        );
    }
}

const VM_STAT: &str = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
Pages free:                              100000.\n\
Pages active:                            500000.\n\
Pages inactive:                          200000.\n\
Pages speculative:                        50000.\n\
Pages throttled:                              0.\n\
Pages wired down:                        300000.\n\
Pages purgeable:                          25000.\n\
Swapins: 19235608.\n\
Swapouts: 3444531.\n";

/// The receipt's figure block: an unreadable instrument leaves every
/// figure JSON null - never a 0.0 a reader would take for a reading -
/// while the words (axis, detail, bound) survive intact.

/// The periodic held reprint prints the payload's holder clause
/// verbatim; an absent holder leaves the line exactly as before.
#[test]
fn held_rows() {
    let raw = r#"{"verdict":"hold","axis":"fleet_cpu_share","reason":"r","share_low":0.625,"share_high":0.625,"bound":"exact","fleet_cores":7.5,"machine_cores":7.5,"capacity_cores":12.0,"ceiling":0.5,"gap":null}"#;
    let mut admission: AdmissionPayload = serde_json::from_str(raw).unwrap();
    assert_eq!(
        held_progress_line(&admission, 40),
        "still held: fleet 62.5% over 50.0%, waited 40s"
    );
    admission.top_holder = Some("yes 16 procs 5.13 cores".to_string());
    assert_eq!(
        held_progress_line(&admission, 60),
        "still held: fleet 62.5% over 50.0%, waited 60s; top holder yes 16 procs 5.13 cores"
    );

    let rows = |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
    assert_eq!(
        held_rows_suffix(Some(&rows(&["w1", "w2"]))),
        "; the rows charged to you are w1, w2"
    );
    assert_eq!(
        held_rows_suffix(Some(&rows(&["w1", "w2", "w3", "w4", "w5", "w6", "w7"]))),
        "; the rows charged to you are w1, w2, w3, w4, w5..."
    );
    assert_eq!(held_rows_suffix(Some(&rows(&[]))), "");
    assert_eq!(held_rows_suffix(None), "");
}

/// Mirrors `test_no_wait_refuses_fast_when_the_mutex_is_contended` on the
/// Python side: a busy gate mutex IS queueing, so `--no-wait` must refuse on
/// it instead of falling through to the queue loop. The regression it pins
/// made every `--no-wait` caller wait the full `QUEUE_TIMEOUT` behind a
/// spawner that died mid-gate, then exit `EXIT_QUEUE_TIMEOUT`, so the
/// caller could not tell "cap is full" from "the gate is wedged".
#[test]
fn no_wait_refuses_fast_when_the_mutex_is_contended() {
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = crate::spawn_gate_admission::AgentSelfFixture::set();
    let _env = EnvPin::take(&["FNO_CLAIMS_ROOT", "FNO_SPAWN_GATE"]);
    let dir = std::env::temp_dir().join(format!("fno-gate-nowait-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("claims-root");
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &root);
    std::env::remove_var("FNO_SPAWN_GATE");
    // A high cap so the ONLY thing that can refuse here is the mutex.
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        "[agents]\nmax_live = 999\nmin_free_gb = 0\nmax_swap_pct = 0\n",
    )
    .unwrap();

    // Hold the mutex as somebody else. The claim defaults its pid to this
    // live test process, so it reads as a live holder.
    let held = claims::acquire(
        "gate:spawn",
        "spawn-gate:999999:ghost",
        claims::AcquireOpts {
            ttl_ms: Some(GATE_CLAIM_TTL_MS),
            root: Some(root.clone()),
            ..Default::default()
        },
    );
    assert!(
        matches!(held, claims::AcquireOutcome::Acquired(_)),
        "test setup: ghost must hold the mutex, got {held:?}"
    );
    // Positive control on the test's own premise: acquire must report the
    // mutex held by another. Assert that instead of assuming it: a free
    // mutex would let run_gate sail through, and this test would pass
    // while exercising none of the branch it exists to pin.
    let contended = claims::acquire(
        "gate:spawn",
        "spawn-gate:probe",
        claims::AcquireOpts {
            ttl_ms: Some(GATE_CLAIM_TTL_MS),
            root: Some(root.clone()),
            ..Default::default()
        },
    );
    assert!(
        matches!(contended, claims::AcquireOutcome::HeldByOther { .. }),
        "test premise broken: a dead-holder claim must still read as held, got {contended:?}"
    );
    let started = Instant::now();
    let got = run_gate(
        &dir,
        &dir.join("registry.json"),
        GateInput {
            name: "w2".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: false,
                no_wait: true,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let elapsed = started.elapsed();
    let _ = claims::release("gate:spawn", "spawn-gate:999999:ghost", Some(&root), None);

    assert_eq!(
        got.err().map(|r| r.exit_code),
        Some(EXIT_NO_WAIT),
        "must refuse with the no-wait code"
    );
    assert!(
        elapsed < QUEUE_TIMEOUT,
        "must refuse fast, not queue: took {elapsed:?}"
    );
}

/// Admit-and-reserve: a bg admit at cap-minus-one takes its seat claim
/// under the mutex, so a dispatch that outlives the mutex TTL cannot
/// lose the seat. A stealer that takes the lapsed mutex counts the
/// claim and refuses; release drops the seat and the lane frees again.
#[test]
fn a_bg_admit_holds_a_seat_claim_that_survives_a_lapsed_gate_mutex() {
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = crate::spawn_gate_admission::AgentSelfFixture::set();
    let _env = EnvPin::take(&[
        "FNO_CLAIMS_ROOT",
        "FNO_SPAWN_GATE",
        "FNO_TEST_FOOTPRINT_PAYLOAD",
    ]);
    let dir = std::env::temp_dir().join(format!("fno-gate-seat-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("claims-root");
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &root);
    std::env::remove_var("FNO_SPAWN_GATE");
    std::env::set_var(
        "FNO_TEST_FOOTPRINT_PAYLOAD",
        r#"{"admission":{"verdict":"admit","axis":"fleet_cpu_share","reason":"fixture","bound":"exact","ceiling":0.5}}"#,
    );
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        "[agents]\nmax_live = 999\nmin_free_gb = 0\nmax_swap_pct = 0\n\n\
             [agents.provider_limits.zai]\nlanes = 2\n",
    )
    .unwrap();
    let me = std::process::id();
    let start = crate::daemon::process_start_time(me).unwrap_or(0);
    let reg = dir.join("registry.json");
    std::fs::write(
            &reg,
            format!(
                r#"{{"schema_version":{},"entries":[{{"name":"zai-live","provider":"zai","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","pid":{me},"pid_start_time":{start}}}]}}"#,
                crate::state::REGISTRY_SCHEMA_VERSION
            ),
        )
        .unwrap();

    // Spawn A admits at 1 of 2 and keeps its guard: the gate mutex plus,
    // since this fix, the seat claim naming the worker.
    let mut guard_a = run_gate(
        &dir,
        &reg,
        GateInput {
            name: "seat-a".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: false,
                no_wait: true,
                ..Default::default()
            },
            route_provider: Some("zai".into()),
            ..Default::default()
        },
    )
    .expect("1 of 2 admits");
    let (seat_state, seat_record) = claims::status("worker:seat-a", Some(&root));
    assert!(
        matches!(seat_state, claims::ClaimState::Live),
        "the admit must mint the seat claim, got {seat_state:?}"
    );
    assert_eq!(
        seat_record
            .as_ref()
            .and_then(|rec| rec.metadata.get("model_provider"))
            .and_then(Value::as_str),
        Some("zai"),
        "the seat claim names the provider lane"
    );

    // The dispatch outlives the mutex TTL: age the gate:spawn claim past
    // its expiry while the live holder keeps the pid. This is the exact
    // state a stealer finds at admit-plus-TTL.
    let claims_dir = root.join(".fno").join("claims");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    crate::claim_store::seed_yaml_at_path(
            &claims_dir.join(format!("{}.lock", claims::encode_key("gate:spawn"))),
            &format!(
                "schema_version: {}\nkey: gate:spawn\nholder: spawn-gate:{}:seat-a\nacquired_at: {}\nexpires_at: {}\npid: {}\nhost: {}\n",
                claims::SCHEMA_VERSION,
                me,
                now - 10 * 60_000,
                now - 5 * 60_000,
                me,
                claims::hostname()
            ),
        );

    // Spawn B steals the lapsed mutex and counts the seat: 2 of 2 refuses.
    let refused = run_gate(
        &dir,
        &reg,
        GateInput {
            name: "seat-b".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: false,
                no_wait: true,
                ..Default::default()
            },
            route_provider: Some("zai".into()),
            ..Default::default()
        },
    )
    .expect_err("the stealer must refuse on the counted seat");
    assert_eq!(refused.exit_code, EXIT_PROVIDER_CAP);
    let receipt = refused.receipt.expect("cap refusal carries a receipt");
    assert_eq!(
        receipt["count"], 2,
        "the seat claim held the lane: {receipt}"
    );

    // Release drops the seat with the mutex; the lane frees for the next
    // spawn, so the seat never outlives its dispatch.
    guard_a.release();
    let (seat_state, _) = claims::status("worker:seat-a", Some(&root));
    assert!(
        matches!(seat_state, claims::ClaimState::Free),
        "release must drop the seat claim, got {seat_state:?}"
    );
    let mut guard_c = run_gate(
        &dir,
        &reg,
        GateInput {
            name: "seat-c".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: false,
                no_wait: true,
                ..Default::default()
            },
            route_provider: Some("zai".into()),
            ..Default::default()
        },
    )
    .expect("the freed lane admits again");
    guard_c.release();
    let _ = std::fs::remove_dir_all(&dir);
}

/// The forced arm obeys the same admit-and-reserve rule: a forced bg
/// spawn past a full lane still mints the seat the next count reads.
#[test]
fn a_forced_bg_admit_past_a_full_lane_mints_the_seat() {
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = crate::spawn_gate_admission::AgentSelfFixture::set();
    let _env = EnvPin::take(&[
        "FNO_CLAIMS_ROOT",
        "FNO_SPAWN_GATE",
        "FNO_TEST_FOOTPRINT_PAYLOAD",
    ]);
    let dir = std::env::temp_dir().join(format!("fno-gate-seatf-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("claims-root");
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &root);
    std::env::remove_var("FNO_SPAWN_GATE");
    std::env::set_var(
        "FNO_TEST_FOOTPRINT_PAYLOAD",
        r#"{"admission":{"verdict":"admit","axis":"fleet_cpu_share","reason":"fixture","bound":"exact","ceiling":0.5}}"#,
    );
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        "[agents]\nmax_live = 999\nmin_free_gb = 0\nmax_swap_pct = 0\n\n\
             [agents.provider_limits.zai]\nlanes = 2\n",
    )
    .unwrap();
    let me = std::process::id();
    let start = crate::daemon::process_start_time(me).unwrap_or(0);
    let row = |index: usize| {
        format!(
            r#"{{"name":"zai-{index}","provider":"zai","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","pid":{me},"pid_start_time":{start}}}"#
        )
    };
    let reg = dir.join("registry.json");
    std::fs::write(
        &reg,
        format!(
            r#"{{"schema_version":{},"entries":[{},{}]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION,
            row(0),
            row(1)
        ),
    )
    .unwrap();
    let mut guard = run_gate(
        &dir,
        &reg,
        GateInput {
            name: "seat-f".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: true,
                no_wait: true,
                ..Default::default()
            },
            route_provider: Some("zai".into()),
            ..Default::default()
        },
    )
    .expect("force admits past the full lane");
    let (seat_state, seat_record) = claims::status("worker:seat-f", Some(&root));
    assert!(
        matches!(seat_state, claims::ClaimState::Live),
        "the forced admit must mint the seat claim, got {seat_state:?}"
    );
    assert_eq!(
        seat_record
            .as_ref()
            .and_then(|rec| rec.metadata.get("model_provider"))
            .and_then(Value::as_str),
        Some("zai"),
        "the forced seat claim names the provider lane"
    );
    guard.release();
    let _ = std::fs::remove_dir_all(&dir);
}

/// workers hold its full share refuses exit 80 even with a fleet slot
/// free, when that slot is owed to a lead still under its share.
#[test]
fn lead_share_refuses_when_the_caller_holds_its_full_share() {
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = crate::spawn_gate_admission::AgentSelfFixture::set();
    let _env = EnvPin::take(&[
        "FNO_CLAIMS_ROOT",
        "FNO_SPAWN_GATE",
        "FNO_CONFIG",
        "FNO_TEST_FOOTPRINT_PAYLOAD",
    ]);
    let dir = std::env::temp_dir().join(format!("fno-gate-share-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("claims-root");
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("FNO_CLAIMS_ROOT", &root);
    std::env::remove_var("FNO_SPAWN_GATE");
    // A prior test's FNO_CONFIG can name a deleted TempDir; config
    // candidates then resolve to that dead path alone and max_live
    // defaults, so this test's own config.toml never gets read.
    std::env::remove_var("FNO_CONFIG");
    // Pin the CPU axis to an admit: the lead share under test sits AFTER
    // the CPU axis in gate order, so a busy machine (or a CI runner with
    // no probe installed) would refuse with 79 before reaching it.
    std::env::set_var(
        "FNO_TEST_FOOTPRINT_PAYLOAD",
        r#"{"admission":{"verdict":"admit","axis":"fleet_cpu_share","reason":"fixture","bound":"exact","ceiling":0.5}}"#,
    );
    let fnodir = dir.join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(
        fnodir.join("config.toml"),
        "[agents]\nmax_live = 4\nmin_free_gb = 0\nmax_swap_pct = 0\n",
    )
    .unwrap();

    let pid = std::process::id();
    let start = claims::process_create_time_ms(pid as i32).unwrap_or(0);
    let live = |name: &str, spawned_by: &str| {
        format!(
            r#"{{"name":"{name}","harness":"claude","provider":"zai","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","pid":{pid},"pid_start_time":{start},"spawned_by_session":"{spawned_by}"}}"#
        )
    };
    let teamed = |name: &str, session: &str| {
        format!(
            r#"{{"name":"{name}","harness":"claude","cwd":"/tmp","status":"live","created_at":"2026-01-01T00:00:00Z","role_level":1,"harness_session_id":"{session}"}}"#
        )
    };
    // 2 leads -> share 2; the caller holds its full share with 2 rows and
    // an unteamed session's row takes a third seat. The one free slot is
    // owed to lead-b, so there is none to borrow and the lead share refuses.
    let reg = dir.join("registry.json");
    std::fs::write(
        &reg,
        format!(
            r#"{{"schema_version":{},"entries":[{},{},{},{},{}]}}"#,
            crate::state::REGISTRY_SCHEMA_VERSION,
            teamed("lead-a", "session-aaaaaaaa"),
            teamed("lead-b", "session-bbbbbbbb"),
            live("w1", "session-aaaaaaaa"),
            live("w2", "session-aaaaaaaa"),
            live("w-other", "session-cccccccc"),
        ),
    )
    .unwrap();

    let got = run_gate(
        &dir,
        &reg,
        GateInput {
            name: "w3".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: false,
                no_wait: true,
                ..Default::default()
            },
            caller_session: Some("session-aaaaaaaa".into()),
            ..Default::default()
        },
    );
    let refusal = got.err().expect("the full share must refuse");
    assert_eq!(refusal.exit_code, EXIT_LEAD_SHARE, "{refusal:?}");
    assert_eq!(
        refusal.event.get("reason"),
        Some(&serde_json::json!("lead_share"))
    );
    assert_eq!(refusal.event.get("held"), Some(&serde_json::json!(2)));
    assert_eq!(refusal.event.get("share"), Some(&serde_json::json!(2)));
    assert_eq!(refusal.event.get("leads"), Some(&serde_json::json!(2)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// AC1-FR: the Rust gate and the Python mirror must return the same
/// slot count for the same synthetic registry+roster. Both suites read this
/// ONE fixture; a divergence in either gate's counting rule (e.g. re-adding
/// the roster to the slot count) fails its own assertion. A populated roster
/// is materialized deliberately: `slot_count` must ignore it, so a future
/// re-introduction of roster counting inflates the count and trips here.
#[test]
fn slot_count_agrees_with_python_gate_fixture() {
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _env = EnvPin::take(&["FNO_CLAIMS_ROOT", "FNO_CLAUDE_DAEMON_DIR"]);
    let fixture_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/spawn_gate/spawn_gate_slot_agreement.json");
    let raw = std::fs::read_to_string(&fixture_path)
        .unwrap_or_else(|e| panic!("read fixture {}: {e}", fixture_path.display()));
    let fixture: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let self_pid = std::process::id();
    // 2^22+17: realistically never a live pid (mirrors the Python fixture).
    let dead_pid: u32 = 4_194_321;
    let resolve = |v: &serde_json::Value| -> Option<u32> {
        match v.as_str() {
            Some("self") => Some(self_pid),
            Some("dead") => Some(dead_pid),
            _ => None, // absent pid = disk-only row
        }
    };
    let base = std::env::temp_dir().join(format!("fno-gate-agree-{self_pid}"));
    for (i, sc) in fixture["scenarios"].as_array().unwrap().iter().enumerate() {
        let dir = base.join(format!("s{i}"));
        std::fs::create_dir_all(&dir).unwrap();
        // Isolate the claims root: no real worker:<name> slot claim leaks in.
        std::env::set_var("FNO_CLAIMS_ROOT", dir.join("claims-root"));
        // Populate a roster the slot count must ignore.
        let daemon = dir.join("daemon");
        std::fs::create_dir_all(&daemon).unwrap();
        std::env::set_var("FNO_CLAUDE_DAEMON_DIR", &daemon);
        let mut rworkers = Vec::new();
        for (j, r) in sc["roster"].as_array().unwrap().iter().enumerate() {
            let short = r["short"]
                .as_str()
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("{:08x}", 0xaaaa_0000u32 + j as u32));
            let pidf = resolve(&r["pid"])
                .map(|p| format!(r#","pid":{p}"#))
                .unwrap_or_default();
            rworkers.push(format!(
                r#""{short}":{{"sessionId":"{short}-1-2-3-4"{pidf}}}"#
            ));
        }
        std::fs::write(
            daemon.join("roster.json"),
            format!(
                r#"{{"proto":1,"supervisorPid":1,"workers":{{{}}}}}"#,
                rworkers.join(",")
            ),
        )
        .unwrap();
        // Materialize the registry.
        let mut entries = Vec::new();
        for row in sc["registry"].as_array().unwrap() {
            let name = row["name"].as_str().unwrap();
            let status = row["status"].as_str().unwrap();
            let pidf = resolve(&row["pid"])
                .map(|p| format!(r#","pid":{p}"#))
                .unwrap_or_default();
            let csidf = row["short_id"]
                .as_str()
                .map(|s| format!(r#","short_id":"{s}""#))
                .unwrap_or_default();
            entries.push(format!(
                    r#"{{"name":"{name}","provider":"claude","cwd":"/tmp","status":"{status}","created_at":"2026-01-01T00:00:00Z"{pidf}{csidf}}}"#
                ));
        }
        let reg = dir.join("registry.json");
        std::fs::write(
            &reg,
            format!(
                r#"{{"schema_version":1,"entries":[{}]}}"#,
                entries.join(",")
            ),
        )
        .unwrap();

        let mut warnings = Vec::new();
        let got = slot_count(&reg, &mut warnings);
        let want = sc["expect_slot_count"].as_u64().unwrap() as usize;
        assert_eq!(
            got,
            want,
            "scenario {:?}: got {got}, want {want}",
            sc["name"].as_str().unwrap_or("?")
        );
    }
}
/// Snapshot-and-restore scope for the env vars a fixture pins: the
/// original value (or its absence) is put back on drop, panic included,
/// so a fixture cannot permanently discard an ambient pin.
pub(super) struct EnvPin(Vec<(&'static str, Option<std::ffi::OsString>)>);

impl EnvPin {
    pub(super) fn take(vars: &[&'static str]) -> Self {
        Self(
            vars.iter()
                .map(|var| (*var, std::env::var_os(var)))
                .collect(),
        )
    }
}

impl Drop for EnvPin {
    fn drop(&mut self) {
        for (var, saved) in &self.0 {
            match saved {
                Some(v) => std::env::set_var(var, v),
                None => std::env::remove_var(var),
            }
        }
    }
}

/// AC6-ERR (force): the force branch refuses the same blueprint
/// spawn - force never excuses the blueprint axis.
#[test]
fn the_force_branch_refuses_a_capped_blueprint_spawn() {
    let _g = claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let _id = crate::spawn_gate_admission::AgentSelfFixture::set();
    let _env = EnvPin::take(&["FNO_HOME", "FNO_NODE", "FNO_CLAIMS_ROOT", "FNO_SPAWN_GATE"]);
    let dir = tempfile::tempdir().unwrap();
    let fnodir = dir.path().join(".fno");
    std::fs::create_dir_all(&fnodir).unwrap();
    std::fs::write(fnodir.join("config.toml"), "schema_version = 1\n").unwrap();
    crate::graph_store::seed_rows(
        &dir.path().join("graph.json"),
        &[serde_json::json!({"id": "x-1", "project": "proj", "status": "idea"})],
    )
    .unwrap();
    std::env::set_var("FNO_HOME", dir.path());
    std::env::set_var("FNO_NODE", "x-1");
    std::env::set_var("FNO_CLAIMS_ROOT", dir.path().join("claims-root"));
    std::env::remove_var("FNO_SPAWN_GATE");
    let reg = dir.path().join("registry.json");
    let mut e = RegistryEntry::default();
    e.name = "bp-x-1-a".into();
    e.node = Some("x-1".into());
    e.pid = Some(std::process::id());
    e.status = AgentStatus::Busy;
    e.pid_start_time = crate::daemon::process_start_time(std::process::id());
    crate::state::update_registry(&reg, |r| r.entries.push(e)).unwrap();
    let got = run_gate(
        dir.path(),
        &reg,
        GateInput {
            name: "bp-x-2-slug".into(),
            substrate: "bg".into(),
            flags: GateFlags {
                force: true,
                no_wait: false,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let refusal = got.err().expect("the spawn must refuse");
    assert_eq!(
        refusal.exit_code, EXIT_BLUEPRINT_CAP,
        "{:?}",
        refusal.receipt
    );
    let receipt = refusal.receipt.clone().unwrap_or(serde_json::Value::Null);
    assert_eq!(
        receipt["reason"],
        serde_json::json!("blueprint_territory_cap"),
        "{receipt}"
    );
}
