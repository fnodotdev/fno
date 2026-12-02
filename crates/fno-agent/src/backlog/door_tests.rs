use super::*;

#[test]
fn join_is_idempotent_and_the_ceiling_refuses() {
    let dir = tempfile::TempDir::new().unwrap();
    open_batch("code", "feature/a", "/tmp/wt-a", 2, dir.path()).unwrap();
    let once = join_batch("code", "x-node0001", "s", dir.path()).unwrap();
    let twice = join_batch("code", "x-node0001", "s", dir.path()).unwrap();
    assert_eq!(member_ids(&once).len(), 1);
    assert_eq!(member_ids(&twice).len(), 1, "idempotent re-join");
    join_batch("code", "x-node0002", "s", dir.path()).unwrap();
    let (message, code) = join_batch("code", "x-node0003", "s", dir.path()).unwrap_err();
    assert_eq!(code, 4, "the full exit");
    assert!(message.contains("is full"), "{message}");
}
