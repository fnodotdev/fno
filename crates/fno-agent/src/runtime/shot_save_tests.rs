use super::*;

#[test]
fn parse_reads_the_short_and_vault_shapes() {
    let short = parse_shot_name("chat-after-dark", &[]).expect("the short shape parses");
    assert_eq!(short.view, "chat");
    assert_eq!(short.role, "after");
    assert_eq!(short.theme, "dark");
    let vault = parse_shot_name("zz-cafe-chat-before-dark", &["zz", "cafe"])
        .expect("the vault shape parses");
    assert_eq!(vault.view, "chat");
    assert_eq!(vault.role, "before");
    // A head token in the name is ignored by the parse.
    let keyed = parse_shot_name("x-1-313522b78d12-chat-after-light", &["x", "1"])
        .expect("a head-keyed name parses");
    assert_eq!(keyed.view, "chat");
    assert_eq!(keyed.theme, "light");
}

#[test]
fn parse_refuses_the_junk_shapes() {
    // No view token.
    assert!(parse_shot_name("before-dark", &[]).is_err());
    // No role token beside the theme.
    assert!(parse_shot_name("chat-dark", &[]).is_err());
    // No theme token at the end.
    assert!(parse_shot_name("chat-after", &[]).is_err());
}

#[test]
fn a_save_stages_a_publishable_copy_under_the_checkout() {
    let t = std::env::temp_dir().join(format!("shot-save-stage-{}", std::process::id()));
    let vault = t.join("vault");
    let checkout = t.join("checkout");
    // The vault mux dir is deliberately absent: the save creates it.
    std::fs::create_dir_all(&checkout).unwrap();
    let src = checkout.join("chat-after-dark.png");
    std::fs::write(&src, b"png-bytes").unwrap();
    let png = src.to_string_lossy().into_owned();
    let staging = staging_dir(&checkout);
    // run_shot_save owns this setup step; the test mirrors it.
    std::fs::create_dir_all(&staging).unwrap();
    let code = save_shots(
        "x-9",
        "abc123def456",
        &[png.as_str()],
        &vault,
        Some(&staging),
    );
    assert_eq!(code, 0);
    assert!(
        vault.join("x-9-abc123def456-chat-after-dark.png").is_file(),
        "the vault evidence copy is written beside the staging copy"
    );
    let staged = checkout.join(".fno/visual-log/x-9-abc123def456-chat-after-dark.png");
    assert_eq!(
        std::fs::read(&staged).unwrap(),
        b"png-bytes",
        "the staging copy carries the shot bytes under the head-keyed name"
    );
    let _ = std::fs::remove_dir_all(&t);
}

#[test]
fn a_contested_save_stages_nothing() {
    let t = std::env::temp_dir().join(format!("shot-save-contested-{}", std::process::id()));
    let vault = t.join("vault");
    let checkout = t.join("checkout");
    for d in [&vault, &checkout] {
        std::fs::create_dir_all(d).unwrap();
    }
    let src = checkout.join("chat-after-dark.png");
    std::fs::write(&src, b"different-bytes").unwrap();
    let png = src.to_string_lossy().into_owned();
    let existing = vault.join("x-9-abc123def456-chat-after-dark.png");
    std::fs::write(&existing, b"earlier-bytes").unwrap();
    let staging = staging_dir(&checkout);
    std::fs::create_dir_all(&staging).unwrap();
    let code = save_shots(
        "x-9",
        "abc123def456",
        &[png.as_str()],
        &vault,
        Some(&staging),
    );
    assert_eq!(code, 1);
    assert!(
        !staging_dir(&checkout)
            .join("x-9-abc123def456-chat-after-dark.png")
            .exists(),
        "contested bytes publish nothing"
    );
    let _ = std::fs::remove_dir_all(&t);
}

#[test]
fn the_head_comes_from_the_pr_and_a_cwd_on_another_head_refuses() {
    let pr = "074b96bb0b1111111111111111111111111111aa";
    let main = "621e3b23ab041111111111111111111111111111";
    let refused = pick_head(None, Some(main), PrHead::Head(7, pr.to_string()))
        .expect_err("a cwd off the PR head refuses")
        .to_string();
    assert!(
        refused.contains("621e3b23ab04")
            && refused.contains("074b96bb0b11")
            && refused.contains("--head="),
        "the refusal names both heads and the flag: {refused}"
    );
    assert_eq!(
        pick_head(None, Some(pr), PrHead::Head(7, pr.to_string())).as_deref(),
        Ok(pr),
        "a cwd on the PR head names the shots by it"
    );
    assert_eq!(
        pick_head(Some(main), Some(pr), PrHead::NoPr).as_deref(),
        Ok(main),
        "the flag names the head over the cwd"
    );
    assert!(pick_head(None, Some(main), PrHead::Unread(7)).is_err());
    assert!(pick_head(None, Some(main), PrHead::NoNode("x-15".into())).is_err());
    assert_eq!(
        pick_head(None, Some(main), PrHead::NoPr).as_deref(),
        Ok(main),
        "a node with no PR yet names the shots by the cwd head"
    );
}

#[test]
fn the_vault_anchor_is_the_nodes_checkout_not_job_tmp() {
    let t = std::env::temp_dir().join(format!("shot-save-anchor-{}", std::process::id()));
    let checkout = t.join("repo");
    let job_tmp = t.join("jobs").join("tmp");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::create_dir_all(&job_tmp).unwrap();
    let node_cwd = checkout.to_string_lossy().into_owned();
    assert_eq!(vault_anchor(&job_tmp, Some(&node_cwd)), checkout);
    // A node whose checkout is gone, or that records none, keeps the cwd.
    let gone = t.join("gone").to_string_lossy().into_owned();
    assert_eq!(vault_anchor(&job_tmp, Some(&gone)), job_tmp);
    assert_eq!(vault_anchor(&job_tmp, None), job_tmp);
    let _ = std::fs::remove_dir_all(&t);
}

#[test]
fn a_job_tmp_cwd_files_shots_under_the_nodes_project_or_refuses() {
    let home = Path::new("/home/w");
    let vroot = Path::new("/vault");
    let job_tmp = home.join(".claude/jobs/3a6d/tmp");
    assert_eq!(
        pick_mux_dir(Some("fno"), Some(vroot), &job_tmp, Some(home)),
        MuxDir::Project(vroot.join("internal/fno/mux")),
        "the node's project names the folder, never the job dir's `.claude`"
    );
    assert_eq!(
        pick_mux_dir(None, Some(vroot), &job_tmp, Some(home)),
        MuxDir::HarnessFolder
    );
    assert_eq!(
        pick_mux_dir(
            Some("other"),
            Some(vroot),
            Path::new("/code/fno"),
            Some(home)
        ),
        MuxDir::Anchor,
        "a checkout keeps naming the folder itself, whatever the node's project"
    );
}
