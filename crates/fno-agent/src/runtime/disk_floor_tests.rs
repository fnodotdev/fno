use super::*;

#[test]
fn floor_term_refuses_below_and_names_the_floor() {
    let term = disk_floor_term(Some(0.15), 20.0).expect("below floor refuses");
    assert!(term.contains("min_free_disk_gb floor 20.0GB"), "{term}");
    assert_eq!(disk_floor_term(Some(34.0), 20.0), None);
    assert_eq!(disk_floor_term(Some(0.1), 0.0), None, "<= 0 disables");
    assert_eq!(disk_floor_term(None, 20.0), None, "unreadable fails open");
}

#[test]
fn gate_refuses_under_the_floor_and_names_floor_and_janitor() {
    let td = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(td.path());
    let refusal = crate::spawn_gate::check_disk_floor(&home, 1e12).unwrap_err();
    let receipt = refusal.receipt.expect("receipt");
    assert_eq!(receipt["reason"], "disk_floor");
    assert_eq!(receipt["min_free_disk_gb"], 1e12);
    assert!(receipt["janitor"].as_str().unwrap().contains("janitor"));
    assert!(crate::spawn_gate::check_disk_floor(&home, 0.0).is_ok());
}
