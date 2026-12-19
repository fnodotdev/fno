use super::*;

#[test]
fn a_second_sweep_of_one_skill_refuses_while_the_first_runs() {
    let dir = tempfile::tempdir().unwrap();
    let first = try_take(dir.path(), "blueprint").unwrap();
    assert!(matches!(first, SweepLock::Held(_)));
    match try_take(dir.path(), "blueprint").unwrap() {
        SweepLock::Busy(path) => assert_eq!(path, lock_path(dir.path(), "blueprint")),
        SweepLock::Held(_) => panic!("a second blueprint sweep took the lock"),
    }
    assert!(matches!(
        try_take(dir.path(), "review").unwrap(),
        SweepLock::Held(_)
    ));
    drop(first);
    assert!(matches!(
        try_take(dir.path(), "blueprint").unwrap(),
        SweepLock::Held(_)
    ));
}
