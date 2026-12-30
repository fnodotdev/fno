// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use crate::agents_config::parse_config;

fn policy(mode: Mode, allow: &[Action]) -> Policy {
    Policy {
        mode,
        allow: allow.to_vec(),
        source: "test".to_string(),
        allow_source: "test".to_string(),
    }
}

#[test]
fn autonomy_policy_matrix_answers_every_mode_and_class() {
    use Action::{Law, Merge, Restart};
    use Disposition::{Ask, Auto, ConfigDecides};
    let all = [Restart, Merge, Law];
    let cases: [(Policy, [Disposition; 3]); 4] = [
        (policy(Mode::Ask, &[]), [Ask, Ask, Ask]),
        (policy(Mode::Ask, &all), [Auto, ConfigDecides, Auto]),
        (policy(Mode::Balanced, &[]), [Auto, ConfigDecides, Ask]),
        (policy(Mode::Yolo, &[]), [Auto, Auto, Auto]),
    ];
    for (policy, want) in cases {
        for (action, want) in all.into_iter().zip(want) {
            assert_eq!(policy.disposition(action), want, "{policy:?} {action:?}");
        }
    }
    // An allow list names one class and widens no other.
    let one = policy(Mode::Ask, &[Restart]);
    assert_eq!(one.disposition(Restart), Auto);
    assert_eq!(one.disposition(Merge), Ask);
    // An allow list is for ask: it never narrows balanced.
    assert_eq!(policy(Mode::Balanced, &[Merge]).disposition(Restart), Auto);
}

#[test]
fn autonomy_policy_merge_keeps_an_explicit_no_in_every_mode() {
    for (disposition, unset, yes, no) in [
        (Disposition::Ask, false, false, false),
        (Disposition::ConfigDecides, false, true, false),
        (Disposition::Auto, true, true, false),
    ] {
        assert_eq!(merge_value(disposition, None), unset, "{disposition:?}");
        assert_eq!(merge_value(disposition, Some(true)), yes, "{disposition:?}");
        assert_eq!(merge_value(disposition, Some(false)), no, "{disposition:?}");
    }
}

#[test]
fn autonomy_policy_a_bad_value_never_widens() {
    for bad in ["\"nonsense\"", "true", "3"] {
        let table = parse_config(&format!("mode = {bad}")).unwrap();
        assert_eq!(parse_mode(table.get("mode").unwrap()), Mode::Ask, "{bad}");
    }
    let table = parse_config("allow = [\"merge\", \"everything\", 3]").unwrap();
    assert_eq!(
        parse_allow(table.get("allow").unwrap()),
        vec![Action::Merge]
    );
    let table = parse_config("allow = \"merge\"").unwrap();
    assert!(parse_allow(table.get("allow").unwrap()).is_empty());
}

/// Build a main checkout + linked worktree, `main_body` as the main
/// checkout's own config and `worktree_body` in the worktree's own file.
/// `None` when git is unavailable, mirroring the skip in `paths.rs`.
fn linked_worktree(name: &str, main_body: &str, worktree_body: &str) -> Option<PathBuf> {
    fn git(dir: &Path, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    std::process::Command::new("git")
        .arg("--version")
        .output()
        .ok()?;
    let base =
        std::env::temp_dir().join(format!("fno-autonomy-merge-{}-{name}", std::process::id()));
    std::fs::remove_dir_all(&base).ok();
    let main = base.join("main");
    std::fs::create_dir_all(&main).ok()?;
    git(&main, &["init", "-q"]).then_some(())?;
    git(&main, &["config", "user.email", "t@t"]);
    git(&main, &["config", "user.name", "t"]);
    git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]);
    std::fs::create_dir_all(main.join(".fno")).ok()?;
    std::fs::write(main.join(".fno/config.toml"), main_body).ok()?;
    let linked = base.join("wt");
    git(
        &main,
        &["worktree", "add", "-q", linked.to_str()?, "-b", "feat"],
    )
    .then_some(())?;
    if !worktree_body.is_empty() {
        std::fs::create_dir_all(linked.join(".fno")).ok()?;
        std::fs::write(linked.join(".fno/config.toml"), worktree_body).ok()?;
    }
    Some(linked)
}

/// `autonomy.mode`/`autonomy.allow` decide only the MERGE disposition
/// main-checkout-only (the fleet-restart/law dispositions stay worktree-
/// first via `resolve`, unchanged): a worktree that widens its own file to
/// `yolo` must not arm an unasked merge the main checkout never granted.
#[test]
fn resolve_for_merge_is_main_checkout_only_from_a_worktree() {
    let Some(linked) = linked_worktree(
        "merge-scope",
        "[autonomy]\nmode = \"ask\"\nallow = []\n",
        "[autonomy]\nmode = \"yolo\"\nallow = [\"merge\"]\n",
    ) else {
        return;
    };
    let policy = resolve_for_merge(&linked);
    assert_eq!(
        policy.disposition(Action::Merge),
        Disposition::Ask,
        "the worktree's yolo must not override the main checkout's ask"
    );
    // Nor does it widen the ordinary resolve: the main checkout's ask holds.
    assert_eq!(
        resolve(&linked).disposition(Action::Merge),
        Disposition::Ask
    );
}

/// An unreadable main-checkout config still fails closed from a worktree.
#[test]
fn resolve_for_merge_vetoes_on_an_unreadable_main_checkout() {
    let Some(linked) = linked_worktree("merge-unreadable", "placeholder = true\n", "") else {
        return;
    };
    let main_config = linked
        .parent()
        .unwrap()
        .join("main")
        .join(".fno/config.toml");
    std::fs::remove_file(&main_config).unwrap();
    std::fs::create_dir(&main_config).unwrap();
    let policy = resolve_for_merge(&linked);
    assert_eq!(policy.mode, Mode::Ask);
    assert!(policy.allow.is_empty());
}
