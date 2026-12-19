//! Contracts for gh shim removal: fno never replaces gh, so install and
//! update write no gh file, and a shim an older install left behind goes,
//! with the real gh it displaced moved back into place.

use crate::gh_proxy::*;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// An executable fixture in dir.
fn fixture(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, body).unwrap();
    let mut mode = std::fs::metadata(&p).unwrap().permissions();
    mode.set_mode(mode.mode() | 0o111);
    std::fs::set_permissions(&p, mode).unwrap();
    p
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn wrapper_reads_back_as_a_shim_with_or_without_quoting() {
    let dir = tempfile::tempdir().unwrap();
    for binary in ["/opt/fno/bin/fno-agent", "/Users/a b/it's/fno-agent"] {
        let shim = dir.path().join("gh");
        std::fs::write(&shim, wrapper(Path::new(binary))).unwrap();
        assert!(is_wrapper(&shim), "{binary}");
    }
    assert_eq!(shell_quote("/a/b"), "/a/b");
    assert_eq!(shell_quote("it's"), "'it'\"'\"'s'");
    let foreign = dir.path().join("other");
    std::fs::write(&foreign, "#!/bin/sh\nexec /usr/bin/gh \"$@\"\n").unwrap();
    assert!(!is_wrapper(&foreign));
}

#[test]
fn removal_restores_the_displaced_gh_and_deletes_a_bare_shim() {
    let dir = tempfile::tempdir().unwrap();
    let home_bin = dir.path().join("home-bin");
    let state = dir.path().join("github-cli");
    let system = dir.path().join("system");
    for d in [&home_bin, &state, &system] {
        std::fs::create_dir_all(d).unwrap();
    }
    let agent = Path::new("/opt/fno/bin/fno-agent");
    fixture(&home_bin, "gh", &wrapper(agent));
    fixture(&home_bin, "gh.pre-fno", "real gh bytes");
    fixture(&state, "gh", &wrapper(agent));
    fixture(&system, "gh", "system gh bytes");
    let path = std::env::join_paths([&home_bin, &system])
        .unwrap()
        .into_string()
        .unwrap();

    let lines = remove_shims_in(&path, Some(&state));

    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(
        std::fs::read_to_string(home_bin.join("gh")).unwrap(),
        "real gh bytes"
    );
    assert!(!home_bin.join("gh.pre-fno").exists());
    assert!(listing(&state).is_empty(), "the bare shim is gone");
    assert_eq!(
        std::fs::read_to_string(system.join("gh")).unwrap(),
        "system gh bytes",
        "a real gh is never touched"
    );
    assert!(shims_in(&path, Some(&state)).is_empty());
}

#[test]
fn removal_writes_no_gh_file_where_none_is_ours() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let state = dir.path().join("github-cli");
    std::fs::create_dir_all(&bin).unwrap();
    fixture(&bin, "gh", "real gh bytes");
    let before = listing(&bin);

    let lines = remove_shims_in(&bin.to_string_lossy(), Some(&state));

    assert!(lines.is_empty(), "{lines:?}");
    assert_eq!(listing(&bin), before);
    assert!(!state.exists(), "no shim dir is created");
}
