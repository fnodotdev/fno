use super::*;

#[test]
fn generation_starts_at_one_on_empty_journals() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (rc, gen) = {
        let result = next_verification_generation(tmp.path(), &"a".repeat(40));
        match result {
            Ok(n) => (0, n),
            Err(_) => (1, 0),
        }
    };
    assert_eq!(rc, 0);
    assert_eq!(gen, 1);
}

#[test]
fn bad_candidate_sha_refuses() {
    let tmp = tempfile::TempDir::new().unwrap();
    assert!(next_verification_generation(tmp.path(), "zzz").is_err());
}
