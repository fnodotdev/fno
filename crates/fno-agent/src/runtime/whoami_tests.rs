use super::*;

fn ident(harness: &str) -> crate::spawn_context::OwnedIdentity {
    crate::spawn_context::OwnedIdentity {
        session_id: Some("879d8d26-claude-id".into()),
        harness: Some(harness.into()),
        disposition: OwnedDisposition::Proven,
        markers_present: vec![],
        rejected: vec![],
    }
}

/// Save-and-restore the ambient names a test touches, so sibling tests
/// in this binary never read a stranger's stamp.
struct CleanEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);
impl CleanEnv {
    fn scrub(names: &[&'static str]) -> Self {
        let saved = names.iter().map(|n| (*n, std::env::var_os(n))).collect();
        for n in names {
            std::env::remove_var(n);
        }
        CleanEnv(saved)
    }
}
impl Drop for CleanEnv {
    fn drop(&mut self) {
        for (n, v) in self.0.drain(..) {
            match v {
                Some(v) => std::env::set_var(n, v),
                None => std::env::remove_var(n),
            }
        }
    }
}

#[test]
fn foreign_line_names_the_inherited_family_it_cannot_unexport() {
    let _env = CleanEnv::scrub(&[
        "CLAUDE_CODE_SESSION_ID",
        "CODEX_THREAD_ID",
        "CODEX_SESSION_ID",
        "OPENCODE_SESSION_ID",
        "CODEX_COMPANION_SESSION_ID",
        "CODEX_COMPANION_TRANSCRIPT_PATH",
    ]);
    std::env::set_var("CLAUDE_CODE_SESSION_ID", "879d8d26-claude-id");
    std::env::set_var("CODEX_THREAD_ID", "thread-x");
    std::env::set_var("CODEX_SESSION_ID", "root-y");

    let line = foreign_identity_line(&ident("claude")).expect("line renders");

    assert!(line.contains("inherited codex name"), "{line}");
    assert!(line.contains("-u CODEX_THREAD_ID"), "{line}");
    // Never offers to strip this session's own markers.
    assert!(!line.contains("CLAUDE_CODE_SESSION_ID"), "{line}");
}

#[test]
fn opencode_session_is_never_told_to_delete_its_own_marker() {
    let _env = CleanEnv::scrub(&[
        "CLAUDE_CODE_SESSION_ID",
        "CODEX_THREAD_ID",
        "CODEX_SESSION_ID",
        "OPENCODE_SESSION_ID",
        "CLAUDE_SESSION_ID",
    ]);
    std::env::set_var("OPENCODE_SESSION_ID", "ses_9f2a");

    assert!(foreign_identity_line(&ident("opencode")).is_none());
}

#[test]
fn the_context_line_formats_thousands_with_commas() {
    assert_eq!(with_commas(1_000_000), "1,000,000");
    assert_eq!(with_commas(307_850), "307,850");
    assert_eq!(with_commas(999), "999");
}

#[test]
fn guide_topics_read_headings_in_order() {
    let text = "# using-fno guide\n\npreamble\n\n## Mail\n\nbody\n\n## fno-app\n\napp body\n";
    assert_eq!(
        guide_topics(text),
        vec![
            ("mail".to_string(), "Mail".to_string()),
            ("fno-app".to_string(), "fno-app".to_string())
        ]
    );
}

#[test]
fn guide_section_prints_one_topic_and_none_for_unknown() {
    let text = "# g\n\npre\n\n## Mail\n\none\n\n## Mesh\n\ntwo\n";
    let mail = guide_section(text, "mail").expect("mail section");
    assert!(mail.starts_with("## Mail"), "{mail}");
    assert!(mail.contains("one"), "{mail}");
    assert!(!mail.contains("two"), "{mail}");
    assert!(guide_section(text, "nope").is_none());
}

#[test]
fn guide_root_prefers_env_over_pointer_over_stage() {
    let dir = std::env::temp_dir().join(format!("fno-guide-root-{}", std::process::id()));
    std::fs::create_dir_all(dir.join("skills/using-fno")).expect("mkdir");
    std::fs::write(dir.join("skills/using-fno/GUIDE.md"), "guide text").expect("write");
    assert_eq!(
        guide_root_from(&[Some(dir.as_path()), None, None]),
        Some(dir.clone())
    );
    assert_eq!(
        guide_root_from(&[None, None, Some(dir.as_path())]),
        Some(dir.clone())
    );
    assert_eq!(guide_root_from(&[None, None, None]), None);
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn guide_render_without_any_root_refuses_naming_the_routes_tried() {
    let _env = CleanEnv::scrub(&[
        "CLAUDE_PLUGIN_ROOT",
        "CODEX_PLUGIN_ROOT",
        "FNO_HOME",
        "HOME",
        "CODEX_HOME",
        "CLAUDE_CONFIG_DIR",
    ]);
    std::env::set_var("HOME", "/nonexistent-fno-guide-home");
    assert_eq!(guide_render(None), 2);
}
