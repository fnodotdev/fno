use super::*;

fn row(command: &str, elapsed_s: u64) -> ProcRow {
    ProcRow {
        pid: 1,
        ppid: 1,
        state: 'S',
        elapsed_s,
        cpu_pct: 0.0,
        rss_kb: 0,
        command: command.to_string(),
    }
}

/// The daemon's reserve over its whole life: OBS arms stream, a quiet
/// tick changes nothing, a person's clear stays cleared while OBS runs,
/// and an OBS restart arms again. A user reserve and an operator stop
/// are never replaced, and a prompt that names the bundle is no app.
#[test]
fn the_daemon_reserve_follows_the_app_and_yields_to_people() {
    let dir = std::env::temp_dir().join(format!("fno-reserve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let home = AgentsHome::at(dir.clone());
    let path = fleet_incident::fleet_stop_path(&home);
    let cwd = dir.clone();
    let now = chrono::Utc::now().timestamp();
    let obs = [row(
        "/Applications/OBS.app/Contents/MacOS/OBS --startstreaming",
        600,
    )];
    let prompt = [row(
        "/usr/local/bin/claude -p look at /Applications/OBS.app/Contents/MacOS/OBS",
        600,
    )];

    assert_eq!(
        auto_tick(&home, &cwd, &prompt, now),
        None,
        "a prompt is no app"
    );
    let armed = auto_tick(&home, &cwd, &obs, now).expect("OBS arms the reserve");
    assert!(armed.contains("OBS is running"), "{armed}");
    let Verdict::Stopped(record) = fleet_incident::read_at(&path) else {
        panic!("the reserve holds");
    };
    assert_eq!(record.holds, vec!["spawns", "tests"]);
    assert_eq!(
        auto_tick(&home, &cwd, &obs, now),
        None,
        "a fresh reserve is not renewed"
    );

    // A person's clear while OBS runs stays cleared; a restart re-arms.
    fleet_incident::write_transition_with_metadata(
        &path,
        "clear",
        Some("streaming done"),
        Some("user"),
        vec![],
        RecordMetadata::default(),
    )
    .unwrap();
    assert_eq!(auto_tick(&home, &cwd, &obs, now), None);
    let restarted = [row("/Applications/OBS.app/Contents/MacOS/OBS", 0)];
    assert!(auto_tick(&home, &cwd, &restarted, now + 60).is_some());

    // The app quits: the daemon lifts its own reserve.
    let lifted = auto_tick(&home, &cwd, &[], now + 120).expect("the quit lifts it");
    assert!(lifted.starts_with("reserve clear"), "{lifted}");

    // The daemon's reserve never replaces the user's; a reserve never
    // replaces an operator stop.
    assert!(may_replace(RESERVE_ORIGIN, Some(RESERVE_AUTO_ORIGIN)));
    assert!(!may_replace(RESERVE_AUTO_ORIGIN, Some(RESERVE_ORIGIN)));
    fleet_incident::write_transition_with_metadata(
        &path,
        "stopped",
        Some("incident"),
        Some("operator"),
        vec![],
        RecordMetadata::default(),
    )
    .unwrap();
    let over = fleet_incident::write_transition_with_metadata(
        &path,
        "stopped",
        Some("streaming"),
        Some("user"),
        preset_holds("stream").unwrap(),
        RecordMetadata {
            origin: Some(RESERVE_ORIGIN.to_string()),
            ..RecordMetadata::default()
        },
    );
    assert!(
        over.is_err(),
        "the writer refuses a reserve over an operator stop"
    );
    assert_eq!(auto_tick(&home, &cwd, &obs, now + 180), None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The list is the config's, and a name matches whole words: `OBS` is
/// not `Jobs`, `Premiere Pro` is `Adobe Premiere Pro 2025`, and an entry
/// with `=stream` arms the stream preset.
#[test]
fn the_watched_apps_come_from_a_list_and_match_whole_words() {
    let apps = parse_apps(&["OBS=stream", "Premiere Pro", " ", "Ableton Live=edit"]);
    assert_eq!(apps.len(), 3, "a blank entry is dropped");
    let hit = |cmd: &str| app_of(cmd, &apps).map(|a| (a.name.as_str(), a.preset));
    assert_eq!(
        hit("/Applications/OBS.app/Contents/MacOS/OBS"),
        Some(("OBS", "stream"))
    );
    assert_eq!(
            hit("/Applications/Adobe Premiere Pro 2025/Adobe Premiere Pro 2025.app/Contents/MacOS/Adobe Premiere Pro 2025"),
            Some(("Premiere Pro", "edit"))
        );
    assert_eq!(
        hit("/Applications/Ableton Live 12.app/Contents/MacOS/Live"),
        Some(("Ableton Live", "edit"))
    );
    assert_eq!(hit("/Applications/Jobs.app/Contents/MacOS/Jobs"), None);
    assert!(
        parse_apps::<&str>(&[]).is_empty(),
        "an empty list watches nothing"
    );
}
