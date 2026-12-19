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
