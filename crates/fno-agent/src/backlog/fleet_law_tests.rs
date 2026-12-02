use super::{active_laws_for, Delivered, END_MARKER, MARKER};
use crate::fleet_incident::{self, RecordMetadata};
use crate::paths::AgentsHome;

// The production writer, the one the machine arm uses: a test that
// hand-rolls the file is a second writer the reader never agreed to.
fn write_machine(home: &AgentsHome, scopes: &[&str], reason: &str) {
    fleet_incident::write_transition_with_metadata(
        &fleet_incident::fleet_stop_path(home),
        "stopped",
        Some(reason),
        Some("gavin"),
        scopes.iter().map(|s| s.to_string()).collect(),
        RecordMetadata::default(),
    )
    .expect("the machine record writes");
}

fn write_target(home: &AgentsHome, name: &str, target: &str, scopes: &[&str], reason: &str) {
    fleet_incident::write_transition_with_metadata(
        &fleet_incident::targets_dir(home).join(format!("{name}.json")),
        "stopped",
        Some(reason),
        Some("gavin"),
        scopes.iter().map(|s| s.to_string()).collect(),
        RecordMetadata {
            target: Some(target.to_string()),
            ..RecordMetadata::default()
        },
    )
    .expect("the target record writes");
}

fn laws(home: &AgentsHome) -> Option<Delivered> {
    let subject = crate::fleet_incident::Subject {
        session_ids: Vec::new(),
        node: None,
        territory: None,
        cwd: std::path::Path::new("/tmp/x"),
    };
    active_laws_for(home, &subject, Some("o/r"))
}

#[test]
fn armed_machine_wide_hold_renders_the_line() {
    let dir = tempfile::TempDir::new_in(std::env::temp_dir()).unwrap();
    let home = AgentsHome::at(dir.path());
    write_machine(
        &home,
        &["tests"],
        "machine-wide all-stop armed by the operator.",
    );
    let delivered = laws(&home).expect("an armed hold renders a block");
    assert!(delivered.block.contains(MARKER) && delivered.block.contains(END_MARKER));
    let line = delivered
        .block
        .lines()
        .find(|l| l.starts_with("- fleet-stop"))
        .expect("the hold line");
    assert!(
        line.contains("machine-wide, scope: tests"),
        "the rendered line was: {line}"
    );
    assert!(line.contains("machine-wide all-stop armed by the operator."));
    assert_eq!(
        delivered.subjects,
        vec!["fleet-stop (machine-wide, scope: tests)".to_string()]
    );
}

#[test]
fn targeted_hold_binds_only_its_named_subject() {
    let dir = tempfile::TempDir::new_in(std::env::temp_dir()).unwrap();
    let home = AgentsHome::at(dir.path());
    write_target(
        &home,
        "territory-fnh",
        "territory:fnh",
        &["builds"],
        "territory build stop.",
    );
    let subject_in = crate::fleet_incident::Subject {
        session_ids: Vec::new(),
        node: None,
        territory: Some("fnh".to_string()),
        cwd: std::path::Path::new("/tmp/x"),
    };
    let subject_out = crate::fleet_incident::Subject {
        session_ids: Vec::new(),
        node: None,
        territory: Some("elsewhere".to_string()),
        cwd: std::path::Path::new("/tmp/x"),
    };
    let delivered =
        active_laws_for(&home, &subject_in, Some("o/r")).expect("the named seat renders");
    let line = delivered
        .block
        .lines()
        .find(|l| l.starts_with("- fleet-stop:territory:fnh"))
        .expect("the targeted line");
    assert!(
        line.contains("hold, scope: builds"),
        "the rendered line was: {line}"
    );
    assert!(line.contains("territory build stop."));
    assert!(active_laws_for(&home, &subject_out, Some("o/r")).is_none());
}

#[test]
fn unreadable_breaker_fails_closed_in_prose() {
    let dir = tempfile::TempDir::new_in(std::env::temp_dir()).unwrap();
    let home = AgentsHome::at(dir.path());
    std::fs::create_dir_all(fleet_incident::fleet_stop_path(&home).parent().unwrap()).unwrap();
    std::fs::write(fleet_incident::fleet_stop_path(&home), "not json").unwrap();
    let delivered = laws(&home).expect("an unreadable breaker still warns");
    assert!(delivered.block.contains("unreadable"));
    assert!(delivered.block.contains("treat every hold as armed"));
}
