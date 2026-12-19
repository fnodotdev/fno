use super::*;

/// Bytes match byte for byte across chunk edges and a long line; a
/// replayed or skipped offset changes nothing; the cap writes one marker.
#[test]
fn store_appends_in_order_and_marks_the_cap() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Store::create(dir.path(), "w-1", 100 * 1024).unwrap();
    let long = format!("{{\"line\":\"{}\"}}\n", "x".repeat(70 * 1024));
    let (a, b) = long.as_bytes().split_at(65536);
    s.append(0, a).unwrap();
    s.append(0, b"forged").unwrap();
    s.append(9, b"skip").unwrap();
    s.append(65536, b).unwrap();
    assert_eq!(std::fs::read(s.path()).unwrap(), long.as_bytes());
    use std::os::unix::fs::PermissionsExt as _;
    assert_eq!(
        std::fs::metadata(s.path()).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let at = long.len() as u64;
    s.append(at, &vec![b'y'; 64 * 1024]).unwrap();
    assert!(s.capped());
    let body = std::fs::read_to_string(s.path()).unwrap();
    assert!(body.ends_with(MARKER) && body.matches("fno-sandbox-truncated").count() == 1);
    assert!(
        Store::create(dir.path(), "w-1", 1).is_err(),
        "one id, one file"
    );
    assert!(Store::create(dir.path(), "../x", 1).is_err());
}
