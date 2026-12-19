use serde_json::{json, Value};
use std::ffi::OsString;
use std::path::Path;

fn records() -> Vec<Value> {
    vec![
        json!({"id": "readyrule", "harness": "claude", "auth": "managed", "global": true}),
        json!({"id": "makers", "harness": "claude", "auth": "managed", "global": true}),
    ]
}

fn capacity(target_source: &str, evidence: &str) -> Value {
    json!({
        "accounts": {"readyrule": "low", "makers": "ok"},
        "sources": {"readyrule": "window", "makers": target_source},
        "evidence": {"readyrule": "proven", "makers": evidence}
    })
}

#[test]
fn a_fresh_shared_managed_target_is_chosen_in_record_order() {
    let mut rows = records();
    rows.insert(
            1,
            json!({"id": "other", "harness": "claude", "auth": "managed", "global": true, "config_dir": "~/.claude-alt"}),
        );
    assert_eq!(
        super::decide(
            &capacity("window", "mismatch"),
            &rows,
            None,
            1000,
            None,
            90.0
        ),
        super::Decision::Cutover {
            from: "readyrule".into(),
            to: "makers".into()
        }
    );
}

#[test]
fn a_project_only_proven_source_cannot_trigger_global_cutover() {
    let mut rows = records();
    rows[0]["global"] = json!(false);
    assert_eq!(
        super::decide(
            &capacity("window", "mismatch"),
            &rows,
            None,
            1000,
            None,
            90.0
        ),
        super::Decision::Skip("slot_unproven")
    );
}

#[test]
fn a_stale_or_unusable_target_is_never_selected() {
    for source in ["stale", "refresh:unauthorized"] {
        assert_eq!(
            super::decide(
                &capacity(source, "mismatch"),
                &records(),
                None,
                1000,
                None,
                90.0
            ),
            super::Decision::Skip("no_target")
        );
    }
}

#[test]
fn identity_and_cooldown_fail_closed() {
    let mut cap = capacity("window", "mismatch");
    cap["evidence"]["readyrule"] = json!("mismatch");
    assert_eq!(
        super::decide(&cap, &records(), None, 1000, None, 90.0),
        super::Decision::Skip("slot_unproven")
    );
    let cap = capacity("window", "mismatch");
    assert_eq!(
        super::decide(&cap, &records(), Some(880), 1000, None, 90.0),
        super::Decision::Skip("cooldown")
    );
}

#[test]
fn failed_use_emits_a_failure_tick_without_a_stamp() {
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let state_dir = dir.path().join("state");
    let config = dir.path().join("config.toml");
    let global_dir = dir.path().join("global");
    std::fs::create_dir_all(&global_dir).unwrap();
    std::fs::write(
            global_dir.join("config.toml"),
            "[[accounts.records]]\nid = \"readyrule\"\nharness = \"claude\"\nauth = \"managed\"\n[[accounts.records]]\nid = \"makers\"\nharness = \"claude\"\nauth = \"managed\"\n",
        )
        .unwrap();
    std::fs::write(
            &config,
            format!(
                "state_dir = {:?}\n[slot_cutover]\nenabled = true\n{}",
                state_dir.display().to_string(),
                "[[accounts.records]]\nid = \"readyrule\"\nharness = \"claude\"\nauth = \"managed\"\n[[accounts.records]]\nid = \"makers\"\nharness = \"claude\"\nauth = \"managed\"\n"
            ),
        )
        .unwrap();
    let usage = dir.path().join("usage.json");
    std::fs::write(&usage, "{}").unwrap();
    let providers = state_dir.join("providers");
    std::fs::create_dir_all(&providers).unwrap();
    std::fs::write(providers.join(".active-claude"), "readyrule\n").unwrap();
    let _refresh = crate::route_capacity::RefreshStub::install(|| {
        serde_json::json!({
            "readyrule": {"probed_at": 1000, "partial": false, "windows": [
                {"label": "session", "used_pct": 95.0, "resets_at": null}]},
            "makers": {"probed_at": 1000, "partial": false, "windows": [
                {"label": "session", "used_pct": 10.0, "resets_at": null}]},
        })
        .as_object()
        .cloned()
    });
    // The switch fails, and so does every fno command the tick runs.
    let stub = crate::write_exec_stub(dir.path(), "fno-stub.sh", "#!/bin/sh\nexit 1\n");
    let _env = SavedEnv::set(&config, &usage, &stub, &global_dir.join("settings.json"));
    let home = crate::paths::AgentsHome::at(dir.path().join("agents"));
    let tried = std::cell::RefCell::new(Vec::new());
    super::tick_once(
        &home,
        dir.path(),
        1000,
        |to| {
            tried.borrow_mut().push(to.to_string());
            false
        },
        |_, _| {},
    );
    assert_eq!(*tried.borrow(), ["makers"]);
    let text = crate::events::committed_journal_text(&home.events_jsonl());
    let event: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(event["data"]["arm"], "slot_cutover");
    assert_eq!(event["data"]["skip_reason"], "use_failed");
    assert_eq!(event["data"]["acted"], 0);
    assert!(!home.root().join("slot-cutover.json").exists());
}

struct SavedEnv {
    config: Option<OsString>,
    state: Option<OsString>,
    bin: Option<OsString>,
    global: Option<OsString>,
}

impl SavedEnv {
    fn set(config: &Path, state: &Path, bin: &Path, global: &Path) -> Self {
        let saved = Self {
            config: std::env::var_os("FNO_CONFIG"),
            state: std::env::var_os("FNO_RUNTIME_STATE_PATH"),
            bin: std::env::var_os("FNO_BIN"),
            global: std::env::var_os("FNO_GLOBAL_SETTINGS_PATH"),
        };
        std::env::set_var("FNO_CONFIG", config);
        std::env::set_var("FNO_RUNTIME_STATE_PATH", state);
        std::env::set_var("FNO_BIN", bin);
        std::env::set_var("FNO_GLOBAL_SETTINGS_PATH", global);
        saved
    }
}

impl Drop for SavedEnv {
    fn drop(&mut self) {
        for (key, value) in [
            ("FNO_CONFIG", self.config.take()),
            ("FNO_RUNTIME_STATE_PATH", self.state.take()),
            ("FNO_BIN", self.bin.take()),
            ("FNO_GLOBAL_SETTINGS_PATH", self.global.take()),
        ] {
            if let Some(value) = value {
                std::env::set_var(key, value);
            } else {
                std::env::remove_var(key);
            }
        }
    }
}
