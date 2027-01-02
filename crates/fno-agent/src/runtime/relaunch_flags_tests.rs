use super::*;

fn live_plugin() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(".claude-plugin")).unwrap();
    std::fs::write(dir.path().join(".claude-plugin/plugin.json"), "{}").unwrap();
    dir
}

fn words(text: &str) -> Vec<String> {
    text.split(' ').map(str::to_string).collect()
}

#[test]
fn saved_flags_ride_a_relaunch_with_one_value_per_flag() {
    let plugin = live_plugin();
    let p = plugin.path().to_string_lossy().into_owned();
    let mut saved = words(
        "--name old-name --model old-model --settings old.json --effort high \
         --plugin-dir PLUGIN --setting-sources=project,local --add-dir /a --add-dir /b \
         --strict-mcp-config --resume old-id --fallback-model=old-fallback",
    );
    saved
        .iter_mut()
        .filter(|t| *t == "PLUGIN")
        .for_each(|t| *t = p.clone());
    saved.push("--append-system-prompt".into());
    saved.push("- keep the --model you have".into());

    // A move: no value of the old route is left, and the rest is.
    let launch = words("claude --bg --resume id --name w --settings new.json --effort low");
    let moved = with_saved_flags(launch.clone(), &saved, false);
    let mut want = launch;
    want.extend(["--plugin-dir".to_string(), p.clone()]);
    want.extend(words(
        "--setting-sources=project,local --add-dir /a --add-dir /b \
         --strict-mcp-config --append-system-prompt",
    ));
    want.push("- keep the --model you have".into());
    assert_eq!(moved, want);

    // The way back: the old route and nothing of the new one.
    let back = with_saved_flags(words("claude --bg --resume id --name w"), &saved, true);
    assert_eq!(flag_value(&back, "--settings"), Some("old.json"));
    assert_eq!(flag_value(&back, "--model"), Some("old-model"));
    assert_eq!(
        flag_value(&back, "--setting-sources"),
        Some("project,local")
    );
    for once in ["--resume", "--name", "--settings", "--model", "--effort"] {
        assert_eq!(back.iter().filter(|t| *t == once).count(), 1, "{once}");
    }
    assert!(!back.iter().any(|t| t.contains("new")), "{back:?}");
}

#[test]
fn a_worker_file_is_the_route_it_was_written_from() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, env: Value| {
        let path = dir.path().join(name);
        std::fs::write(&path, serde_json::json!({ "env": env }).to_string()).unwrap();
        path.to_string_lossy().into_owned()
    };
    let route = file(
        "route.json",
        serde_json::json!({"ANTHROPIC_MODEL": "m-1", "FNO_ROUTE_PROVIDER": "zai"}),
    );
    let worker = file(
        "worker.json",
        serde_json::json!({
            "ANTHROPIC_MODEL": "m-1", "FNO_ROUTE_PROVIDER": "zai",
            "FNO_WORKER_NAME": "w", "GIT_AUTHOR_NAME": "dev",
        }),
    );
    let other = file(
        "other.json",
        serde_json::json!({"ANTHROPIC_MODEL": "m-2", "FNO_ROUTE_PROVIDER": "zai"}),
    );
    assert!(same_route_file(&worker, &route));
    assert!(!same_route_file(&worker, &other));
    assert!(!same_route_file(&worker, "/no/such/file.json"));
    let identity = identity_env(&worker);
    assert_eq!(identity.len(), 2);
    assert!(identity.contains_key("FNO_WORKER_NAME"));
}

#[test]
fn a_dead_plugin_dir_is_swapped_for_the_current_root_and_a_live_one_kept() {
    let stage = live_plugin();
    let live = live_plugin();
    let root = stage.path().to_path_buf();
    let launch = words("claude --bg --resume id");
    let dead = words("--plugin-dir /gone/0.0.21 --add-dir /a");
    let got = with_saved_flags_at(launch.clone(), &dead, true, &|| Some(root.clone()));
    assert_eq!(flag_value(&got, "--plugin-dir"), root.to_str());
    assert!(!got.iter().any(|t| t.contains("/gone")), "{got:?}");

    let kept = vec![
        "--plugin-dir".to_string(),
        live.path().display().to_string(),
    ];
    let got = with_saved_flags_at(launch.clone(), &kept, true, &|| Some(root.clone()));
    assert_eq!(flag_value(&got, "--plugin-dir"), live.path().to_str());

    let got = with_saved_flags_at(launch, &dead, true, &|| None);
    assert_eq!(got, words("claude --bg --resume id --add-dir /a"));
}
