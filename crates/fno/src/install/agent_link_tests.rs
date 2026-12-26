use super::*;
use crate::update_prebuilt::swap_into;

fn dir_with(files: &[(&str, &[u8])]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in files {
        std::fs::write(dir.path().join(name), bytes).unwrap();
    }
    dir
}

/// A release with the link lands over an install of two programs, and the
/// release of two programs goes back over it. `fno` keeps its own bytes.
#[test]
fn a_release_lands_with_the_link_and_the_way_back_lands_two_programs() {
    let linked = dir_with(&[("fno", b"new")]);
    place(linked.path()).unwrap();
    let pair = dir_with(&[("fno", b"old"), ("fno-agent", b"old agent")]);
    let bin = tempfile::tempdir().unwrap();
    let read = |name| std::fs::read(bin.path().join(name)).unwrap();

    for _ in 0..2 {
        swap_into(pair.path(), bin.path()).unwrap();
        assert!(!is_link(bin.path()));
        assert_eq!(
            (read("fno"), read("fno-agent")),
            (b"old".to_vec(), b"old agent".to_vec())
        );

        swap_into(linked.path(), bin.path()).unwrap();
        assert!(is_link(bin.path()));
        assert_eq!(read("fno"), b"new");
    }
    assert_eq!(std::fs::read_dir(bin.path()).unwrap().count(), 2);
}

#[test]
fn the_link_never_stands_beside_an_fno_that_does_not_know_it() {
    let sorted = |from: &Path| {
        let mut names = ["fno", "fno-agent", "other"].map(String::from);
        sort_for_landing(&mut names, from);
        names.iter().position(|n| n == AGENT)
    };
    let dir = dir_with(&[("fno", b"x"), ("fno-agent", b"y")]);
    assert_eq!(sorted(dir.path()), Some(0));
    place(dir.path()).unwrap();
    assert_eq!(sorted(dir.path()), Some(2));
}

#[test]
fn another_folder_follows_the_kind_of_its_source() {
    let pair = dir_with(&[("fno", b"x"), ("fno-agent", b"y")]);
    let linked = dir_with(&[("fno", b"x")]);
    place(linked.path()).unwrap();
    let wired = tempfile::tempdir().unwrap();
    symlink(pair.path().join(AGENT), wired.path().join(AGENT)).unwrap();

    assert_eq!(kind_differs(linked.path(), pair.path()), Some(true));
    assert_eq!(kind_differs(linked.path(), linked.path()), Some(false));
    assert_eq!(kind_differs(linked.path(), wired.path()), Some(false));
    assert_eq!(kind_differs(pair.path(), linked.path()), Some(true));
    assert_eq!(kind_differs(pair.path(), wired.path()), None);
}

/// Two copies of one build join. Anything else stays as it is.
#[test]
fn only_two_programs_of_one_clean_build_become_the_link() {
    let answer = |rev: &str, dirty: bool, tail: &str| {
        format!(
            r#"echo '{{"package":"1.0.0","crates_rev":"{rev}","dirty":{dirty},"profile":"release"{tail}}}'"#
        )
    };
    let agent = r#","build":"fno-agent 1.0.0""#;
    for (fno, twin, joins) in [
        (answer("aa", false, agent), answer("aa", false, agent), true),
        (
            answer("bb", false, agent),
            answer("aa", false, agent),
            false,
        ),
        (answer("aa", true, agent), answer("aa", true, agent), false),
        (
            answer("unknown", false, agent),
            answer("unknown", false, agent),
            false,
        ),
        // An `fno` from before the link prints no agent build.
        (answer("aa", false, ""), answer("aa", false, agent), false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        crate::write_exec_stub(dir.path(), "fno", &format!("#!/bin/sh\n{fno}\n"));
        crate::write_exec_stub(
            dir.path(),
            "fno-agent",
            &format!("#!/bin/sh\n# twin\n{twin}\n"),
        );
        assert_eq!(join_same_build(dir.path()).unwrap(), joins, "{fno}");
        assert_eq!(is_link(dir.path()), joins, "{fno}");
    }
}
