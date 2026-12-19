use super::*;

fn row_by_name<'a>(rows: &'a [SpawnerStatus], name: &str) -> &'a SpawnerStatus {
    rows.iter()
        .find(|r| r.name == name)
        .unwrap_or_else(|| panic!("spawner row {name:?} missing"))
}

#[test]
fn master_switch_off_vetoes_every_other_row() {
    // The master switch reads through the settings stack; a root whose
    // .fno config.toml carries autonomy.enabled=false vetoes every gated
    // row to rank "autonomy".
    let dir = std::env::temp_dir().join(format!("fno-aut-veto-{}", std::process::id()));
    std::fs::create_dir_all(dir.join(".fno")).unwrap();
    std::fs::write(
        dir.join(".fno").join("config.toml"),
        "[autonomy]\nenabled = false\n",
    )
    .unwrap();
    let rows = collect_status(Some(&dir));
    for name in [
        "post-merge ritual",
        "pr_watch (headless PR poll)",
        "groom (_spawn_groom_worker)",
        "evals runner",
        "lead loop",
    ] {
        let r = row_by_name(&rows, name);
        assert_eq!(r.armed, Some(false), "{name}");
        assert_eq!(r.rank, "autonomy", "{name}");
    }
    std::fs::remove_dir_all(&dir).ok();
}
