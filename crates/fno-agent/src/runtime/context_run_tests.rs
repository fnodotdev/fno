// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    fn new(group_name: &str, group: Value, producers: &[(&str, &str)]) -> Fixture {
        let dir = tempfile::tempdir().expect("tempdir");
        let hooks = dir.path().join("hooks");
        std::fs::create_dir_all(&hooks).expect("hooks dir");
        let declaration = json!({"groups": {group_name: group}});
        std::fs::write(
            hooks.join("context-hooks.json"),
            serde_json::to_vec_pretty(&declaration).expect("declaration json"),
        )
        .expect("write declaration");
        for (name, body) in producers {
            crate::write_exec_stub(&hooks, name, body);
        }
        Fixture { dir }
    }

    fn native_cmd(&self, rows: Value) -> Vec<String> {
        let native_json = json!({
            "cells": [{
                "harness": "claude",
                "entry_state": "startup",
                "compiled": {"source_manifest": rows},
            }]
        });
        let path = self.dir.path().join("native-fixture.json");
        std::fs::write(&path, native_json.to_string()).expect("write native fixture");
        vec!["cat".to_string(), path.display().to_string()]
    }

    fn run(&self, group_name: &str, payload: Value, producer_bound_ms: u64) -> CoreOutput {
        self.run_bounded(group_name, payload, producer_bound_ms, None)
    }

    fn run_bounded(
        &self,
        group_name: &str,
        payload: Value,
        producer_bound_ms: u64,
        group_deadline_ms: Option<u64>,
    ) -> CoreOutput {
        run_core(&CoreInput {
            group_name,
            plugin_root: self.dir.path(),
            payload: serde_json::to_vec(&payload).expect("payload json"),
            producer_bound: Duration::from_millis(producer_bound_ms),
            native_bound: Duration::from_secs(2),
            native_cmd: Some(self.native_cmd(json!([]))),
            host_dir: self.dir.path(),
            role: crate::owner_ladder::Role::User,
            group_deadline: group_deadline_ms.map(Duration::from_millis),
        })
    }

    fn manifest(&self, out: &CoreOutput) -> Vec<Value> {
        out.snapshot
            .as_ref()
            .expect("snapshot present")
            .get("data")
            .expect("data")
            .get("source_manifest")
            .and_then(Value::as_array)
            .cloned()
            .expect("manifest")
    }
}

fn echo_group(producers: Value) -> Value {
    json!({"harness": "claude", "event": "SessionStart", "producers": producers})
}

fn producer_row(manifest: &[Value], id: &str) -> Value {
    manifest
        .iter()
        .find(|row| row.get("source_id").and_then(Value::as_str) == Some(id))
        .cloned()
        .unwrap_or_else(|| panic!("no row for {id}"))
}

#[test]
fn exact_directive_text_survives_in_declared_order() {
    let fx = Fixture::new(
            "g",
            echo_group(json!([
                {"id": "raw", "argv": ["${PLUGIN_ROOT}/hooks/raw.sh"]},
                {"id": "json", "argv": ["${PLUGIN_ROOT}/hooks/json.sh"]}
            ])),
            &[
                ("raw.sh", "#!/bin/sh\nprintf 'hello world'"),
                (
                    "json.sh",
                    "#!/bin/sh\nprintf '{\"hookSpecificOutput\":{\"hookEventName\":\"SessionStart\",\"additionalContext\":\"abc\"}}'",
                ),
            ],
        );
    let out = fx.run("g", json!({"session_id": "s1", "source": "startup"}), 5000);
    let parsed: Value = serde_json::from_str(&out.stdout).expect("stdout json");
    assert_eq!(
        parsed["hookSpecificOutput"]["additionalContext"],
        "hello world\n\nabc"
    );
    let rows = fx.manifest(&out);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["source_id"], "raw");
    assert_eq!(rows[0]["bytes"], 11);
}

#[test]
fn a_nonreturning_producer_is_killed_without_changing_others_output() {
    let fx = Fixture::new(
        "g",
        echo_group(json!([
            {"id": "sleeper", "argv": ["${PLUGIN_ROOT}/hooks/sleeper-x21e1.sh"]},
            {"id": "echoer", "argv": ["${PLUGIN_ROOT}/hooks/echoer.sh"]}
        ])),
        &[
            ("sleeper-x21e1.sh", "#!/bin/sh\nsleep 30"),
            ("echoer.sh", "#!/bin/sh\nprintf 'alive'"),
        ],
    );
    let out = fx.run("g", json!({"session_id": "s1"}), 1000);
    assert!(out.stdout.contains("alive"));
    let row = producer_row(&fx.manifest(&out), "sleeper");
    assert_eq!(row["status"], "unreadable");
    assert_eq!(row["error"], "timed out after 1s");
    // The sleeper's whole process group is gone, not just reaped later.
    let marker = "sleeper-x21e1.sh";
    let mut gone = false;
    for _ in 0..40 {
        let probe = Command::new("ps")
            .args(["-axo", "command="])
            .output()
            .expect("ps");
        let text = String::from_utf8_lossy(&probe.stdout).to_string();
        if !text.contains(marker) {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(gone, "sleeper process still alive after the bound");
}

#[test]
fn a_producer_that_prints_then_times_out_still_delivers_the_text() {
    // Scarlett's remaining gap: a producer that prints its directive and
    // then does slower work (a mail drain that marks mail read, then runs
    // mail-teach) must not lose the already-printed text to the kill that
    // follows once it outruns its own producer_bound.
    let fx = Fixture::new(
        "g",
        echo_group(json!([
            {"id": "mail_drain", "argv": ["${PLUGIN_ROOT}/hooks/mail-drain.sh"]}
        ])),
        &[(
            "mail-drain.sh",
            "#!/bin/sh\nprintf 'one unread message'\nsleep 2",
        )],
    );
    let out = fx.run("g", json!({"session_id": "s1"}), 1000);
    assert!(
        out.stdout.contains("one unread message"),
        "the text printed before the timeout was dropped: {:?}",
        out.stdout
    );
    let row = producer_row(&fx.manifest(&out), "mail_drain");
    assert_eq!(row["status"], "unreadable");
    assert_eq!(row["error"], "timed out after 1s");
}

#[test]
fn an_exiting_producer_is_unreadable_but_others_deliver_and_exit_is_zero() {
    let fx = Fixture::new(
        "g",
        echo_group(json!([
            {"id": "fails", "argv": ["${PLUGIN_ROOT}/hooks/fails.sh"]},
            {"id": "echoer", "argv": ["${PLUGIN_ROOT}/hooks/echoer.sh"]}
        ])),
        &[
            ("fails.sh", "#!/bin/sh\nexit 3"),
            ("echoer.sh", "#!/bin/sh\nprintf 'still here'"),
        ],
    );
    let out = fx.run("g", json!({"session_id": "s1"}), 5000);
    let row = producer_row(&fx.manifest(&out), "fails");
    assert_eq!(row["status"], "unreadable");
    assert_eq!(row["error"], "hook exited 3");
    assert!(out.stdout.contains("still here"));
    let data = out
        .snapshot
        .as_ref()
        .expect("snapshot")
        .get("data")
        .unwrap();
    assert_eq!(data["measurement_complete"], false);
    assert!(data["measurement_errors"]
        .as_array()
        .expect("errors")
        .iter()
        .any(|e| e.as_str().unwrap_or("").contains("fails: hook exited 3")));
}

#[test]
#[allow(clippy::indexing_slicing)]
fn a_group_deadline_still_delivers_a_finished_producer_beside_a_slow_one() {
    // The live SessionStart group's own regression: a bounded group wait
    // must not make an already-finished producer's output (here standing in
    // for a mail drain that already advanced its own read cursor) wait on
    // a sibling that is merely slow, not hung - the sibling is well inside
    // its own producer_bound, so it is never killed, only left unread.
    let fx = Fixture::new(
        "g",
        echo_group(json!([
            {"id": "mail_drain", "argv": ["${PLUGIN_ROOT}/hooks/mail-drain.sh"]},
            {"id": "slow", "argv": ["${PLUGIN_ROOT}/hooks/slow.sh"]}
        ])),
        &[
            ("mail-drain.sh", "#!/bin/sh\nprintf 'one unread message'"),
            ("slow.sh", "#!/bin/sh\nsleep 1\nprintf 'late'"),
        ],
    );
    let started = Instant::now();
    let out = fx.run_bounded(
        "g",
        json!({"session_id": "s1"}),
        5000, // well above the group deadline: slow.sh is never killed
        Some(200),
    );
    assert!(
        started.elapsed() < Duration::from_millis(900),
        "the group deadline did not bound the wait: {:?}",
        started.elapsed()
    );
    assert!(
        out.stdout.contains("one unread message"),
        "the finished producer's output was dropped: {:?}",
        out.stdout
    );
    assert!(
        !out.stdout.contains("late"),
        "the slow producer should not have finished in time"
    );
    let row = producer_row(&fx.manifest(&out), "slow");
    assert_eq!(row["status"], "unreadable");
    assert_eq!(row["error"], "still running past the group's bounded wait");
}

#[test]
fn sources_filter_gates_compact_only_producers() {
    let fx = Fixture::new(
        "g",
        echo_group(json!([
            {"id": "always", "argv": ["${PLUGIN_ROOT}/hooks/always.sh"]},
            {"id": "oncompact", "argv": ["${PLUGIN_ROOT}/hooks/oncompact.sh"], "sources": ["compact"]}
        ])),
        &[
            ("always.sh", "#!/bin/sh\nprintf 'a'"),
            ("oncompact.sh", "#!/bin/sh\nprintf 'c'"),
        ],
    );
    let startup = fx.run("g", json!({"session_id": "s1", "source": "startup"}), 5000);
    assert_eq!(fx.manifest(&startup).len(), 1);
    let compact = fx.run("g", json!({"session_id": "s1", "source": "compact"}), 5000);
    let rows = fx.manifest(&compact);
    assert_eq!(rows.len(), 2);
    let data = compact.snapshot.as_ref().unwrap().get("data").unwrap();
    assert_eq!(data["entry_state"], "post_compact");
}

/// AC6 + AC7 shape: the audience parse and the role filter. AC7's
/// `--role` door is a thin print of the same role read the filter
/// takes; the hook legs are bash, gated by `bash -n` in verify.
#[test]
fn ac6_ac7_audience_parse_and_role_filter() {
    let doc: Value = serde_json::json!({
        "harness": "claude",
        "event": "SessionStart",
        "producers": [
            {"id": "all", "argv": ["/bin/true"]},
            {"id": "lead-user", "argv": ["/bin/true"], "audience": ["lead", "user"]},
            {"id": "warn", "argv": ["/bin/true"], "warning": true},
            {"id": "warn-false", "argv": ["/bin/true"], "warning": false}
        ]
    });
    let group = parse_group("t", &doc, "t.json").unwrap();
    assert_eq!(group.producers.len(), 4);
    let find = |id: &str| group.producers.iter().find(|p| p.id == id).unwrap().clone();
    let all = find("all");
    assert!(all.audience.is_none());
    assert!(!all.warning);
    let lu = find("lead-user");
    assert_eq!(
        lu.audience.as_ref().unwrap(),
        &vec!["lead".to_string(), "user".to_string()]
    );
    assert!(find("warn").warning);
    assert!(!find("warn-false").warning);

    // The filter: the audience list omits worker, so a worker session
    // drops it; the no-audience producer always runs.
    assert!(audience_includes_role(
        &all,
        crate::owner_ladder::Role::Worker
    ));
    assert!(audience_includes_role(&lu, crate::owner_ladder::Role::Lead));
    assert!(audience_includes_role(&lu, crate::owner_ladder::Role::User));
    assert!(!audience_includes_role(
        &lu,
        crate::owner_ladder::Role::Worker
    ));
}
