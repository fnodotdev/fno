use super::*;

#[test]
fn only_fno_jobs_are_fno_job_names() {
    assert!(is_fno_job_name("sh.fno.pr-watcher.ba7b41ec"));
    assert!(!is_fno_job_name("0"));
    assert!(!is_fno_job_name("application.com.apple.Terminal.123"));
}

#[test]
fn only_a_named_non_aqua_manager_refuses() {
    assert!(!is_non_aqua_manager("Aqua\n"));
    assert!(!is_non_aqua_manager(""));
    for name in ["Background", "System", "LoginWindow"] {
        assert!(is_non_aqua_manager(name), "{name} must refuse");
    }
}

#[test]
fn job_pid_reads_the_print_line() {
    assert_eq!(job_pid("state = running\n\tpid = 68578\n"), Some(68578));
    assert_eq!(job_pid("state = waiting\n"), None);
}

#[test]
fn suffix_pins_the_shared_vectors() {
    // Pinned in crates/fno/src/setup/setup_services.rs too; both must agree.
    assert_eq!(suffix_for("/home/u"), "f9e409c5");
    assert_eq!(suffix_for("/tmp/fno-a"), "ecbdc45b");
    assert_eq!(suffix_for("/tmp/fno-b"), "ea340a9b");
}

#[test]
fn distinct_homes_derive_distinct_suffixes() {
    let a = suffix_for("/tmp/fno-a");
    let b = suffix_for("/tmp/fno-b");
    assert_ne!(a, b);
    assert_eq!(a.len(), 8);
    assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
}

#[test]
fn the_same_home_derives_the_same_suffix() {
    assert_eq!(suffix_for("/home/u"), suffix_for("/home/u"));
}

#[test]
fn labels_carry_the_suffix() {
    // No env seam is set in the unit-test process: HOME-derived shape.
    let pw = pr_watcher_label();
    let gr = groom_label();
    assert!(pw.starts_with("sh.fno.pr-watcher."));
    assert!(gr.starts_with("sh.fno.groom."));
    assert_eq!(pw.rsplit('.').next().unwrap().len(), 8);
    assert_eq!(gr.rsplit('.').next().unwrap().len(), 8);
}
