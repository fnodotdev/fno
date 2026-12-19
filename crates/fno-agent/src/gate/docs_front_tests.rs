use super::*;

#[test]
fn the_hidden_alias_maps_to_the_advertised_spelling() {
    assert_eq!(canonical("link"), Some("link"));
    assert_eq!(canonical("bind"), Some("link"));
    assert_eq!(canonical("surface"), Some("surface"));
    assert_eq!(canonical("gate"), Some("gate"));
    assert_eq!(canonical("unlink"), None);
}

#[test]
fn release_tags_read_like_the_gate_script() {
    assert!(is_release_tag("v0.4.9"));
    assert!(is_release_tag("fno-app-v0.0.1"));
    assert!(is_release_tag("v10.20.30"));
    assert!(!is_release_tag("v0.4"));
    assert!(!is_release_tag("nightly"));
    assert!(!is_release_tag("v0.4.9rc1"));
    assert!(!is_release_tag("Bin-v0.1.0"));
    assert!(!is_release_tag("-v0.1.0"));
}

#[test]
fn front_matter_fields_set_in_place_or_created() {
    let stamped = with_field("hello\n", "since", "v0.5.0");
    assert_eq!(stamped, "---\nsince: v0.5.0\n---\nhello\n");
    let replaced = with_field(&stamped, "since", "v0.6.0");
    assert!(replaced.starts_with("---\nsince: v0.6.0\n---\nhello\n"));
    let appended = with_field(&replaced, "replaces", "guides/x");
    assert!(appended.contains("since: v0.6.0\nreplaces: guides/x\n"));
    let quoted = with_field("hello\n", "nav", "Reference");
    assert_eq!(quoted, "---\nnav: Reference\n---\nhello\n");
}

#[test]
fn derive_release_picks_the_newest_unpublished_tag() {
    let dir = tempfile::tempdir().unwrap();
    let docs = dir.path().join(DOCS_DIR);
    std::fs::create_dir_all(docs.join("guides")).unwrap();
    std::fs::write(docs.join("live.mdx"), "---\nsince: v0.4.8\n---\n").unwrap();
    std::fs::write(docs.join("guides/next.mdx"), "---\nsince: v0.4.9\n---\n").unwrap();
    std::fs::write(docs.join("guides/newer.mdx"), "---\nsince: v0.5.0\n---\n").unwrap();
    std::fs::create_dir_all(docs.join("images")).unwrap();
    std::fs::write(docs.join("images/skip.mdx"), "---\nsince: v9.9.9\n---\n").unwrap();
    let live = vec!["v0.4.8".to_string()];
    assert_eq!(derive_release(&docs, &live).as_deref(), Some("v0.5.0"));
    // Everything live: no derivation, the caller refuses.
    let all_live = vec![
        "v0.4.8".to_string(),
        "v0.4.9".to_string(),
        "v0.5.0".to_string(),
    ];
    assert_eq!(derive_release(&docs, &all_live), None);
}

#[test]
fn page_paths_accept_the_documented_shapes() {
    let docs = Path::new("/web/fno-sh-docs");
    let (stem, path) = page_paths(docs, "guides/x.mdx").unwrap();
    assert_eq!(stem, "guides/x");
    assert_eq!(path, docs.join("guides/x.mdx"));
    let (stem, path) = page_paths(docs, "fno-sh-docs/guides/x.mdx").unwrap();
    assert_eq!(stem, "guides/x");
    assert_eq!(path, docs.join("guides/x.mdx"));
    assert!(page_paths(docs, "guides/x").is_err());
    assert!(page_paths(docs, "").is_err());
}

#[test]
fn link_reads_the_page_positional_before_the_flags() {
    let tail: Vec<String> = ["guides/x.mdx", "--nav", "Guides", "--pr", "4327"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let (page, flag_tail) = peel_page(&tail).unwrap().expect("a page leads the tail");
    assert_eq!(page, "guides/x.mdx");
    let expected_rest: Vec<String> = ["--nav", "Guides", "--pr", "4327"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    assert_eq!(flag_tail, expected_rest.as_slice());
    // Flags first: the refusal names the shape, never "unknown flag".
    let flags_first: Vec<String> = ["--nav", "Guides"].iter().map(|s| s.to_string()).collect();
    let err = peel_page(&flags_first).unwrap_err().to_string();
    assert!(
        err.contains("name the page before the flags"),
        "the refusal names the shape: {err}"
    );
    // No page at all: the caller prints the usage line.
    assert!(peel_page(&[]).unwrap().is_none());
}

fn git_in(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

#[test]
fn a_checkout_behind_origin_main_refuses_writes_and_warns_on_reads() {
    let dir = tempfile::tempdir().unwrap();
    let origin = dir.path().join("origin");
    let clone = dir.path().join("clone");
    std::fs::create_dir_all(&origin).unwrap();
    git_in(&origin, &["init", "-q", "-b", "main"]);
    git_in(&origin, &["config", "user.email", "t@t"]);
    git_in(&origin, &["config", "user.name", "t"]);
    git_in(&origin, &["commit", "-q", "--allow-empty", "-m", "one"]);
    git_in(
        dir.path(),
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    assert_eq!(commits_behind(&clone), Some(0));
    assert!(guard_fresh(&clone, true, false).is_ok());
    git_in(&origin, &["commit", "-q", "--allow-empty", "-m", "two"]);
    assert_eq!(commits_behind(&clone), Some(1));
    assert!(matches!(
        guard_fresh(&clone, true, false),
        Err(DocsError::Refused(_))
    ));
    assert!(guard_fresh(&clone, true, true).is_ok());
    assert!(guard_fresh(&clone, false, false).is_ok());
    assert_eq!(commits_behind(dir.path()), None);
}
