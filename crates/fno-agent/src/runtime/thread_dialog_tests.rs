use super::*;

const TWO: &str = "Bash command\n\n  rm -rf build\n  Remove the build directory\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No";
const THREE: &str = "Bash command\n\n  git push\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again for git push commands in /w\n   3. No, and tell Claude what to do differently (esc)";
// Captured off a live claude 2.1.341 thread (paths shortened): the command
// sits between dashed rules nine lines up, outside the 8-line menu region.
// `rm -rf` on a project subdir and on a home child both show this ordinary
// menu; the dangerous-removal safety check did not fire for either.
const LIVE: &str = "  ⎿  $ rm -rf /w/sub\n──────────\n Bash command\n Remove probe subdirectory\n╌╌╌╌╌╌╌╌╌╌\n rm -rf /w/sub\n╌╌╌╌╌╌╌╌╌╌\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and always allow access to /w/sub from this project\n   3. Yes, and switch to auto mode · auto mode handles these prompts for you\n   4. No\n tab to amend · ctrl+x r to report unwanted prompt · esc to cancel\n────── probe ─";
const WRAPPED: &str = " Do you want to proceed?\n   1. Yes\n   2. Yes, and don't ask again for\n      Bash(cargo test:*)\n      Bash(git status:*)\n   3. No";

#[test]
fn a_menu_or_an_unreadable_screen_is_never_an_idle_prompt() {
    assert!(!at_idle_prompt(TWO));
    assert!(!at_idle_prompt(""));
}

#[test]
fn a_numbered_picker_takes_a_key() {
    assert_eq!(classify(THREE), Dialog::Picker);
}

#[test]
fn a_grant_screen_names_each_missing_grant_and_takes_no_key() {
    let s = "computer-use needs permission.\nGrant Accessibility and Screen Recording in System Settings.";
    let Dialog::Grant(missing) = classify(s) else {
        panic!("expected a grant dialog");
    };
    assert_eq!(missing, vec!["Accessibility", "Screen Recording"]);
    assert!(grant_remedy(&missing).contains("Accessibility and Screen Recording"));
}

#[test]
fn plain_text_is_unknown() {
    assert_eq!(classify("working on it..."), Dialog::Unknown);
}

#[test]
fn a_two_option_menu_maps_deny_to_its_own_number_and_refuses_always() {
    let m = read_menu(TWO).unwrap();
    assert_eq!(key_for(&m, "allow_once").unwrap(), "1");
    assert_eq!(key_for(&m, "deny").unwrap(), "2");
    assert!(matches!(
        key_for(&m, "allow_always"),
        Err(Refusal::NoOption { .. })
    ));
    assert_eq!(asked_line(&m).unwrap(), "'rm -rf build'");
}

#[test]
fn a_three_option_menu_maps_each_action_to_its_number() {
    let m = read_menu(THREE).unwrap();
    assert_eq!(key_for(&m, "allow_once").unwrap(), "1");
    assert_eq!(key_for(&m, "allow_always").unwrap(), "2");
    assert_eq!(key_for(&m, "deny").unwrap(), "3");
}

#[test]
fn the_live_four_option_menu_maps_each_action_and_names_its_command() {
    let m = read_menu(LIVE).unwrap();
    assert_eq!(key_for(&m, "allow_once").unwrap(), "1");
    assert_eq!(key_for(&m, "allow_always").unwrap(), "2");
    assert_eq!(key_for(&m, "deny").unwrap(), "4");
    assert_eq!(asked_line(&m).unwrap(), "'rm -rf /w/sub'");
    // No top rule: the dialog edge is unknown, so the transcript line above
    // it never becomes the asked line.
    let ruleless = "  ⎿  $ git status\n Bash command\n rm -rf /w/sub\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and always allow access to /w/sub from this project\n   3. Yes, and switch to auto mode\n   4. No\n tab to amend\n────── probe ─";
    assert_eq!(
        asked_line(&read_menu(ruleless).unwrap()).unwrap(),
        "'rm -rf /w/sub'"
    );
}

#[test]
fn a_wrapped_option_does_not_end_the_menu() {
    let m = read_menu(WRAPPED).unwrap();
    assert_eq!(m.options.len(), 3);
    assert_eq!(key_for(&m, "deny").unwrap(), "3");
}

#[test]
fn only_the_plain_yes_is_a_one_time_allow() {
    let s = "Do you want to proceed?\n 1. Yes, allow reading from /x during this session\n 2. Yes, and bypass permissions\n 3. No";
    let m = read_menu(s).unwrap();
    assert!(matches!(
        key_for(&m, "allow_once"),
        Err(Refusal::NoOption { .. })
    ));
    assert_eq!(key_for(&m, "deny").unwrap(), "3");
    let dup = "Do you want to proceed?\n 1. Yes\n 2. Yes\n 3. No";
    assert!(matches!(
        key_for(&read_menu(dup).unwrap(), "allow_once"),
        Err(Refusal::Ambiguous { .. })
    ));
}

#[test]
fn numbered_text_with_no_question_is_not_a_menu() {
    assert!(read_menu("Steps:\n 1. Yes\n 2. No").is_none());
    assert!(read_menu("1. Yes\n 2. No\nDo you want to proceed?").is_none());
    assert!(read_menu("working on it...").is_none());
}

#[test]
fn an_old_menu_in_scrollback_is_not_the_live_menu() {
    let s = format!("{TWO}\n\nreply\nmore\nmore\nmore\nmore\nmore\nmore\nmore\nmore");
    assert!(read_menu(&s).is_none());
}

const IDLE: &str = "all done\n\n ❯ ";

#[test]
fn deny_on_a_two_option_menu_types_its_own_number_and_nothing_else() {
    let t = fake::serve("a1b2c3d4", &[TWO, TWO, IDLE]);
    let key = answer_prompt(t.dir.path(), "a1b2c3d4", "deny").unwrap();
    assert_eq!(key, "2");
    assert_eq!(t.typed(), b"2");
}

#[test]
fn a_screen_that_changed_before_the_key_types_nothing() {
    let t = fake::serve("a1b2c3d4", &[TWO, THREE]);
    let err = answer_prompt(t.dir.path(), "a1b2c3d4", "allow_once").unwrap_err();
    assert_eq!(err, Refusal::Changed);
    assert!(t.typed().is_empty());
}

#[test]
fn an_action_the_menu_lacks_types_nothing() {
    let t = fake::serve("a1b2c3d4", &[TWO]);
    let err = answer_prompt(t.dir.path(), "a1b2c3d4", "allow_always").unwrap_err();
    assert!(matches!(err, Refusal::NoOption { .. }), "{err}");
    assert!(t.typed().is_empty());
}

#[test]
fn no_menu_and_an_unreadable_dialog_type_nothing() {
    let t = fake::serve("a1b2c3d4", &["working on it..."]);
    assert_eq!(
        answer_prompt(t.dir.path(), "a1b2c3d4", "deny").unwrap_err(),
        Refusal::NoMenu
    );
    assert!(t.typed().is_empty());
    let empty = tempfile::tempdir().unwrap();
    assert!(matches!(
        answer_prompt(empty.path(), "a1b2c3d4", "deny").unwrap_err(),
        Refusal::Unreadable(_)
    ));
}

#[test]
fn a_grant_screen_is_refused_with_its_remedy_and_types_nothing() {
    let t = fake::serve(
        "a1b2c3d4",
        &["Grant Accessibility in System Settings.\n 1. Yes\n 2. No"],
    );
    let err = answer_prompt(t.dir.path(), "a1b2c3d4", "allow_once").unwrap_err();
    assert_eq!(err, Refusal::Grant(vec!["Accessibility"]));
    assert_eq!(err.exit_code(), 3);
    assert!(t.typed().is_empty());
}

#[test]
fn a_prompt_that_still_shows_after_the_key_is_not_reported_answered() {
    let t = fake::serve("a1b2c3d4", &[TWO]);
    let err = answer_prompt(t.dir.path(), "a1b2c3d4", "allow_once").unwrap_err();
    assert_eq!(err, Refusal::StillShowing);
    assert_eq!(t.typed(), b"1");
}

#[test]
fn a_secret_that_straddles_the_cut_leaves_no_head_behind() {
    let secret = "q9Zk3Lm7Xv2Bn8Wc4Rt6Yh1Jd5Fg0";
    let pad = "a".repeat(74);
    let s =
        format!("Bash command\n  {pad} {secret} tail\n\n Do you want to proceed?\n 1. Yes\n 2. No");
    let line = asked_line(&read_menu(&s).unwrap()).unwrap();
    assert!(!line.contains("q9Zk"), "{line}");
    assert!(line.contains("[reda"), "{line}");
}

#[test]
fn the_asked_line_is_cut_and_redacts_secret_looking_tokens() {
    let s = "Bash command\n  curl TOKEN=abc123 sk-live-9f8e7d6c5b4a39281716\n\n Do you want to proceed?\n 1. Yes\n 2. No";
    let line = asked_line(&read_menu(s).unwrap()).unwrap();
    assert!(line.contains("TOKEN=[redacted]"), "{line}");
    assert!(!line.contains("sk-live"), "{line}");
    let long = format!(
        "Bash command\n  {}\n\n Do you want to proceed?\n 1. Yes\n 2. No",
        "ab ".repeat(60)
    );
    assert!(asked_line(&read_menu(&long).unwrap()).unwrap().len() < 100);
}
