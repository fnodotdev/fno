use super::*;

const SID: &str = "a1b2c3d4-0000-4000-8000-000000000001";

fn row(pid: u32, command: &str) -> ProcRow {
    ProcRow {
        pid,
        ppid: 1,
        state: 'S',
        elapsed_s: 1,
        cpu_pct: 0.0,
        rss_kb: 1,
        command: command.into(),
    }
}

/// One answer over a staged machine: `me` is pid 10, the known codex host 20.
fn ask(
    harness: &str,
    in_container: bool,
    table: &[ProcRow],
    held: bool,
    loaded: Result<Vec<String>, &'static str>,
) -> Option<String> {
    refusal(
        harness,
        SID,
        &Probe {
            in_container,
            table,
            me: 10,
            claude_holder: &|_| {
                if held {
                    SessionHolder::Unmeasured("no record dir".into())
                } else {
                    SessionHolder::NotHeld("none".into())
                }
            },
            codex_host_pid: &|| Some(20),
            codex_loaded: &|| loaded.clone(),
            codex_holder: &|_| SessionHolder::NotHeld("none".into()),
            files_readable: &|_| true,
            process_gone: &|_| false,
        },
    )
}

/// The codex answer for one rollout read, with a host that loaded nothing.
fn ask_rollout(table: &[ProcRow], rollout: SessionHolder, readable: bool) -> Option<String> {
    refusal(
        "codex",
        SID,
        &Probe {
            in_container: false,
            table,
            me: 10,
            claude_holder: &|_| SessionHolder::NotHeld("none".into()),
            codex_host_pid: &|| Some(20),
            codex_loaded: &|| Ok(Vec::new()),
            codex_holder: &|_| rollout.clone(),
            files_readable: &|_| readable,
            process_gone: &process_gone,
        },
    )
}

#[test]
fn every_way_of_not_knowing_refuses_and_only_an_empty_machine_allows() {
    let me = row(10, "fno-agent reentry-plan");
    let quiet = [
        me.clone(),
        row(11, &format!("fno-agent resume-argv codex {SID}")),
    ];
    let none: Result<Vec<String>, &'static str> = Ok(Vec::new());
    for harness in ["claude", "codex", "opencode", "gemini"] {
        assert_eq!(
            ask(harness, false, &quiet, false, none.clone()),
            None,
            "{harness}"
        );
    }
    let boxed = ask("claude", true, &quiet, false, none.clone()).unwrap_or_default();
    assert!(boxed.contains(&format!("claude --resume {SID}")), "{boxed}");
    let short_names = [row(10, "fno-agent")];
    assert!(ask("claude", false, &short_names, false, none.clone()).is_some());
    assert!(ask("claude", false, &[], false, none.clone()).is_some());
    let resumed = [me.clone(), row(12, &format!("claude --resume {SID}"))];
    assert!(ask("claude", false, &resumed, false, none.clone()).is_some());
    assert!(ask("claude", false, &quiet, true, none.clone()).is_some());
    let optioned = [
        me.clone(),
        row(14, &format!("codex resume -m some-model {SID}")),
    ];
    assert!(ask("codex", false, &optioned, false, none.clone()).is_some());
    let server = [me.clone(), row(13, "opencode serve --port 1")];
    assert!(ask("opencode", false, &server, false, none.clone()).is_some());

    let known = [me.clone(), row(20, "/x/codex app-server --listen unix://")];
    assert_eq!(ask("codex", false, &known, false, none.clone()), None);
    assert!(ask("codex", false, &known, false, Err("io-error")).is_some());
    assert!(ask("codex", false, &known, false, Err("rpc-error")).is_some());
    assert!(ask("codex", false, &known, false, Ok(vec![SID.into()])).is_some());
    // A server we cannot ask is left out only when the rollout read proves it.
    let alive = std::process::id();
    let unknown = [me.clone(), row(alive, "codex app-server --listen stdio://")];
    let free = || SessionHolder::NotHeld("none".into());
    assert_eq!(ask_rollout(&unknown, free(), true), None);
    assert!(ask_rollout(&unknown, free(), false).is_some());
    assert!(ask_rollout(&unknown, SessionHolder::Unmeasured("no lsof".into()), true).is_some());
    // One that ended after the table was read holds nothing. No pid is this high.
    let ended = [me.clone(), row(i32::MAX as u32, "codex app-server -c a=b")];
    assert_eq!(ask_rollout(&ended, free(), false), None);
    let held = || SessionHolder::Held {
        pid: Some(21),
        proven: false,
        why: "pid 21 holds codex rollout".into(),
    };
    assert!(ask_rollout(&unknown, held(), true).is_some());
    assert!(ask_rollout(&[me], held(), true).is_some());
}
