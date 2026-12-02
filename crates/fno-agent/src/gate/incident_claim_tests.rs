use super::*;
use crate::AgentsHomeEnvGuard;

fn fixture() -> (tempfile::TempDir, crate::paths::AgentsHome) {
    let dir = tempfile::TempDir::new().unwrap();
    let home = crate::paths::AgentsHome::at(dir.path().join("agents"));
    std::fs::create_dir_all(home.root()).unwrap();
    std::fs::create_dir_all(dir.path().join("db/mail/bus")).unwrap();
    (dir, home)
}

fn live_registry(home: &crate::paths::AgentsHome) {
    let row = serde_json::json!({
        "name": "quill", "harness": "claude", "status": "live",
        "harness_session_id": "aaaa1111-1111-1111-1111-111111111111",
        "short_id": "aaaa1111",
        "cwd": "/tmp/quill", "log_path": "/tmp/quill.log",
    });
    std::fs::write(
        home.registry_json(),
        serde_json::to_string(&serde_json::json!({"schema_version": 1, "agents": [row]})).unwrap(),
    )
    .unwrap();
}

fn bus_lines(dir: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(dir.join("db/mail/bus/messages.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

#[test]
fn the_claim_command_names_one_owner_end_to_end() {
    let (dir, home) = fixture();
    let _guard = AgentsHomeEnvGuard::set(home.root());
    live_registry(&home);

    // Refusals that write nothing come first: the strict parse and the
    // unsafe incident name both refuse before any state exists.
    assert_eq!(run_claim(&args(&["graph-outage"])), 2, "--pr is required");
    assert_eq!(run_claim(&args(&["--pr", "0", "graph-outage"])), 2);
    assert_eq!(
        run_claim(&args(&["--pr", "12", "a", "b"])),
        2,
        "one incident per claim"
    );
    assert_eq!(run_claim(&args(&["--bogus", "x"])), 2);
    let error = claim_incident(&home, "../escape", 3050, None, None).unwrap_err();
    assert!(error.contains("unsafe"), "{error}");
    assert!(
        !home.fleet_claims_dir().exists(),
        "a refused name creates no state"
    );

    // The first claim writes the durable record and announces the owner
    // on the fleet-incident channel, so every lead and worker sees it.
    let first = claim_incident(&home, "graph-outage", 3050, Some("quill"), None).expect("claims");
    assert_eq!(first.claim.pr, 3050);
    assert_eq!(first.claim.claimed_by, "quill");
    let on_disk: IncidentClaim =
        serde_json::from_slice(&std::fs::read(&first.file).unwrap()).unwrap();
    assert_eq!(on_disk, first.claim, "the file is the ownership truth");
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&first.file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let lines = bus_lines(dir.path());
    assert_eq!(lines.len(), 1, "one claim is one bus line: {lines:?}");
    assert_eq!(lines[0]["from"], "fno/fleet-incident");
    assert_eq!(lines[0]["to"], "fleet:all");
    assert_eq!(lines[0]["meta"]["subject"], "claim graph-outage");
    let body = lines[0]["body"].as_str().unwrap();
    assert!(body.contains("quill") && body.contains("3050"), "{body}");
    assert_eq!(
        first.announced,
        Some(lines[0]["id"].as_str().unwrap().to_string())
    );

    // A second claim refuses and names the owner; nothing is written.
    let before = std::fs::read(&first.file).unwrap();
    let error = claim_incident(&home, "graph-outage", 3051, Some("finch"), None).unwrap_err();
    assert!(error.contains("quill"), "names the owner: {error}");
    assert!(error.contains("3050"), "names the owner's PR: {error}");
    assert!(error.contains("deleting"), "names the release: {error}");
    assert_eq!(
        std::fs::read(&first.file).unwrap(),
        before,
        "a refused claim writes nothing"
    );

    // An unreadable claim refuses instead of overwriting the evidence.
    std::fs::write(&first.file, b"garbage").unwrap();
    let error = claim_incident(&home, "graph-outage", 3050, None, None).unwrap_err();
    assert!(error.contains("unparseable"), "{error}");
    assert_eq!(std::fs::read(&first.file).unwrap(), b"garbage");
}
