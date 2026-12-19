use super::*;

#[test]
fn socket_path_refuses_names_that_escape_the_dir() {
    assert_eq!(socket_in("/m", "main"), Some(PathBuf::from("/m/main.sock")));
    assert_eq!(socket_in("/m", "../x"), None);
    assert_eq!(socket_in("/m", ""), None);
}
