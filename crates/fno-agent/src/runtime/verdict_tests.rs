use super::*;
use std::io::Write;
use std::path::Path;

fn readings() -> VerdictReadings {
    VerdictReadings {
        fires: 0,
        last_actionable: None,
        max_iterations: 40,
        respawn_count: 0,
        respawn_ceiling: 4,
        compactions: 0,
        compaction_ceiling: Some(3),
        block_cap: None,
        compactions_measurable: true,
        checkins: 0,
        checkins_expected: false,
        checkins_stale: false,
        last_checkin_epoch: None,
        nudges: 0,
        terminations: Vec::new(),
        inherited_undelivered: 0,
        inherited_closed_in_window: 0,
        filed_closed_in_window: 0,
        lifetime_partial: false,
    }
}

#[test]
fn ac4_filed_nodes_never_make_a_lead_read_stalled() {
    let mut r = readings();
    r.last_actionable = Some(0);
    r.inherited_undelivered = 5;
    r.inherited_closed_in_window = 1;
    let (v, _) = verdict(&r);
    assert_eq!(v, Verdict::Converging);
}

/// The input tree the self-assembling command reads: config, graph, manifest,
/// journal. Spaces and the agents home resolve through a `DeclaredRoot`
/// pin, the config anchors on `--cwd`, and the graph path rides that
/// config - no ambient resolution, so a parallel test's pins never race.
fn input_tree(lead_config: &str) -> (crate::paths::DeclaredRoot, PathBuf, PathBuf, PathBuf) {
    let root_pin = crate::paths::DeclaredRoot::declare("kvh");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let graph = root.join("home/graph.json");
    std::fs::create_dir_all(graph.parent().unwrap()).unwrap();
    std::fs::create_dir_all(root.join(".fno")).unwrap();
    let config = root.join(".fno/config.toml");
    std::fs::write(
            &config,
            format!(
                "[paths]\ngraph_json = {:?}\n[[work.workspaces.t.projects]]\nname = \"fno\"\n{lead_config}",
                graph.display()
            ),
        )
        .unwrap();
    // The explicit pin beats cwd anchoring AND an ambient FNO_CONFIG a
    // concurrent unlocked test may have left behind (the crate's env
    // locks are fragmented; see the note on the backlog node).
    std::env::set_var("FNO_CONFIG", &config);
    // graph_json_path ignores the retired paths.graph_json config key and
    // resolves through FNO_HOME, so the home pin rides the env like the
    // config pin does: leaked deliberately, same posture as FNO_CONFIG.
    std::env::set_var("FNO_HOME", graph.parent().unwrap());
    crate::graph_store::seed_rows(
            &graph,
            &[
                json!({"id": "x-bbbb", "type": "epic", "project": "fno", "created_at": "2026-09-01T00:00:00Z"}),
                json!({"id": "x-old", "parent": "x-bbbb", "created_at": "2026-09-05T00:00:00Z"}),
                json!({"id": "x-new", "parent": "x-bbbb", "created_at": "2026-09-12T00:00:00Z"}),
            ],
        )
        .unwrap();
    let manifest = root.join("leads/x-bbbb.md");
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(
            &manifest,
            "---\nfno_id: kg1\nscope: x-bbbb\nharness_session_id: hs1\ncreated_at: 2026-09-10T00:00:00Z\nbudget_max_iterations: 2\nrespawn_count: 0\nrespawn_ceiling: 4\n---\nbody\n",
        )
        .unwrap();
    let journal = root.join("events.jsonl");
    let mut fh = std::fs::File::create(&journal).unwrap();
    for i in 0..3 {
        writeln!(
            fh,
            "{}",
            json!({"ts": format!("2026-09-10T0{i}:00:00Z"), "type": "lead_loop_check",
                       "source": "loop", "data": {"session_id": "kg1", "actionable": 0}})
        )
        .unwrap();
    }
    drop(fh);
    // Leak the tempdir: the config pin points inside it, so the tree must
    // outlive the test (a few KB per run, bounded by test count).
    let root = dir.keep();
    (root_pin, root, manifest, journal)
}

fn verdict_args(root: &Path, manifest: &Path, journal: &Path) -> Vec<String> {
    vec![
        "--cwd".to_string(),
        root.display().to_string(),
        "--scope".to_string(),
        "x-bbbb".to_string(),
        "--manifest".to_string(),
        manifest.display().to_string(),
        "--events-path".to_string(),
        journal.display().to_string(),
        "--json".to_string(),
    ]
}

#[test]
fn a_garbage_ceiling_config_refuses_the_read_instead_of_reading_absent() {
    // Same posture the count flags had: a mistyped ceiling must not
    // degrade into an absent bound that prints as a clean reading. The
    // refusal is a config refusal now, exit 1 naming the key.
    let (_pin, root, manifest, journal) = input_tree("[lead]\ncompaction_ceiling = \"1O\"\n");
    assert_eq!(
        run_lead_verdict(&verdict_args(&root, &manifest, &journal)),
        1
    );
}
