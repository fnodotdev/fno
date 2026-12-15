use super::*;
use std::fs;
use tempfile::TempDir;

/// Redirect every store the resolver reads into a temp root and restore
/// the process env on drop, mirroring the birth.rs guard.
struct StoreGuard {
    home: PathBuf,
    state: PathBuf,
}

impl StoreGuard {
    fn new() -> StoreGuard {
        let tmp = TempDir::new().expect("temp dir");
        let home = tmp.path().join("home");
        let state = tmp.path().join("state");
        fs::create_dir_all(home.join(".claude").join("projects")).expect("projects root");
        fs::create_dir_all(&state).expect("state root");
        std::env::set_var("HOME", &home);
        std::env::set_var("FNO_STATE_DIR", &state);
        std::env::remove_var("FNO_CONFIG");
        std::env::remove_var("FNO_AGENT_SELF");
        std::env::remove_var("FNO_CODEX_SESSIONS_DIR");
        std::env::remove_var("CODEX_HOME");
        std::env::remove_var("FNO_OPENCODE_STORAGE_DIR");
        StoreGuard { home, state }
    }

    fn write_brief(&self, node_id: &str, body: &str) {
        let dir = self.state.join("briefs");
        fs::create_dir_all(&dir).expect("briefs dir");
        fs::write(dir.join(format!("{node_id}.md")), body).expect("brief");
    }

    fn write_claude_transcript(&self, sid: &str, records: &[Value]) {
        self.write_claude_transcript_named(sid, records)
    }

    fn write_claude_transcript_named(&self, stem: &str, records: &[Value]) {
        let proj = self
            .home
            .join(".claude")
            .join("projects")
            .join("-tmp-workspace");
        fs::create_dir_all(&proj).expect("project dir");
        let lines: Vec<String> = records
            .iter()
            .map(|r| serde_json::to_string(r).expect("record"))
            .collect();
        fs::write(proj.join(format!("{stem}.jsonl")), lines.join("\n")).expect("transcript");
    }
}

impl Drop for StoreGuard {
    fn drop(&mut self) {
        // TempDir removes the tree; only the env vars need restoring.
        std::env::remove_var("FNO_STATE_DIR");
    }
}

fn node(fields: &[(&str, Value)]) -> Value {
    let mut m = serde_json::Map::new();
    m.insert("id".into(), Value::from("x-1"));
    for (k, v) in fields {
        m.insert((*k).into(), v.clone());
    }
    Value::Object(m)
}

fn claude_turn(role: &str, text: &str, ts: &str) -> Value {
    serde_json::json!({
        "type": role,
        "timestamp": ts,
        "message": {"role": role, "content": [{"type": "text", "text": text}]}
    })
}

#[test]
fn explicit_rung_wins_verbatim_and_unclamped() {
    let _g = StoreGuard::new();
    let big = "路".repeat(4000); // 12000 bytes, over the 8192 budget
    let brief = resolve_dispatch_brief(&node(&[("dispatch_brief", Value::from(big.clone()))]));
    assert_eq!(brief.tag, "explicit");
    assert_eq!(brief.text.as_deref(), Some(big.as_str()));
}

#[test]
fn sidecar_rides_and_clamps_on_a_codepoint_boundary() {
    let g = StoreGuard::new();
    let big = "γ".repeat(6000); // 12000 bytes
    g.write_brief("x-1", &big);
    let brief = resolve_dispatch_brief(&node(&[
        ("has_brief", Value::from(true)),
        (
            "details",
            Value::from("unused: the sidecar outranks synthesis"),
        ),
    ]));
    assert_eq!(brief.tag, "sidecar");
    let text = brief.text.expect("sidecar text");
    assert!(text.ends_with(TRUNC_MARKER));
    assert!(text.as_bytes().len() <= BRIEF_MAX_BYTES);
    // The last kept codepoint is whole, never a split multibyte char.
    text.chars().next_back().expect("non-empty");
}

#[test]
fn synth_envelope_names_provenance_and_never_fabricates() {
    let g = StoreGuard::new();
    let brief = resolve_dispatch_brief(&node(&[
        ("title", Value::from("Ship the thing")),
        ("details", Value::from("short details")),
        ("source_harness", Value::from("claude")),
        ("source_session_id", Value::from("sess-abcd1234")),
        ("source_cwd", Value::from("/tmp/wk")),
        ("slug", Value::from("ship-the-thing")),
    ]));
    assert_eq!(brief.tag, "synth-details");
    let text = brief.text.expect("synth text");
    assert!(text.starts_with("<fno_spawn "));
    assert!(text.contains("from=\"sess-abcd1234\""));
    assert!(text.contains("harness=\"claude\""));
    assert!(text.contains("node=\"x-1 ship-the-thing\""));
    assert!(text.contains("source=\"synth-details\""));
    assert!(text.contains("title: Ship the thing"));
    assert!(text.contains("details:\nshort details"));
    assert!(text.ends_with("</fno_spawn>"));
    // The live dispatcher handle outranks the historical filer.
    std::env::set_var("FNO_AGENT_SELF", "live-lead-99");
    let live = resolve_dispatch_brief(&node(&[
        ("details", Value::from("short details")),
        ("source_session_id", Value::from("sess-abcd1234")),
    ]))
    .text
    .expect("live synth text");
    assert!(live.contains("from=\"live-lead-99\""));
    std::env::remove_var("FNO_AGENT_SELF");
    drop(g);
}

#[test]
fn window_keeps_only_records_near_created_at() {
    let g = StoreGuard::new();
    g.write_claude_transcript(
        "11111111-2222-3333-4444-555555555555",
        &[
            claude_turn("user", "birth the node", "2026-01-01T00:00:00Z"),
            claude_turn("assistant", "node born", "2026-01-01T00:01:30Z"),
            claude_turn("user", "much later chatter", "2026-01-01T00:10:00Z"),
        ],
    );
    let brief = resolve_dispatch_brief(&node(&[
        ("details", Value::from("thin")),
        ("source_harness", Value::from("claude")),
        (
            "source_session_id",
            Value::from("11111111-2222-3333-4444-555555555555"),
        ),
        ("source_cwd", Value::from("/tmp/wk")),
        ("created_at", Value::from("2026-01-01T00:00:20Z")),
    ]));
    assert_eq!(brief.tag, "synth-details+tail");
    let text = brief.text.expect("tail text");
    assert!(text.contains("birth the node"));
    assert!(text.contains("node born"));
    assert!(!text.contains("much later chatter"));
}

fn lead_team(scope: &str, level: u8, sid: &str) -> crate::territory::Team {
    crate::territory::Team {
        scope: scope.to_string(),
        level,
        holder: format!("lead-{scope}"),
        holder_session: Some(sid.to_string()),
    }
}

fn lead_world(teams: Vec<crate::territory::Team>) -> crate::owner_ladder::World {
    let mut projects = std::collections::HashMap::new();
    projects.insert("fno-books".to_string(), "fno-books".to_string());
    crate::owner_ladder::World {
        teams,
        entries: vec![serde_json::json!({"id": "fb-4908", "project": "fno-books"})],
        projects: Ok(projects),
        beats: Default::default(),
        load: Default::default(),
        now: 0,
    }
}

#[test]
fn an_unknown_handle_routes_to_the_project_lead_not_the_head_lead() {
    let w = lead_world(vec![
        lead_team("fnh,fno", 0, "sid-head"),
        lead_team("fno-books", 1, "sid-books"),
    ]);
    assert_eq!(
        node_lead_session("fb-4908", &w),
        Some(("sid-books".to_string(), "fno-books".to_string()))
    );
}

#[test]
fn a_node_with_no_project_lead_never_climbs_to_the_head_lead() {
    let w = lead_world(vec![lead_team("fnh,fno", 0, "sid-head")]);
    assert_eq!(node_lead_session("fb-4908", &w), None);
}

#[test]
fn handle_known_matches_name_short_id_and_session() {
    let row = crate::state::RegistryEntry {
        name: "twain".into(),
        short_id: "a75c0825".into(),
        ..Default::default()
    };
    let rows = [row];
    assert!(handle_known(&rows, "twain"));
    assert!(handle_known(&rows, "a75c0825"));
    assert!(!handle_known(&rows, "8e0f05fb"));
}
