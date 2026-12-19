use super::*;

fn ctx() -> Ctx {
    Ctx {
        projects: vec!["acmecorp".into(), "fno".into()],
        user: Some("jdoe42".into()),
        host: Some("privatehost".into()),
        home: Some("/srv/report-user-home".into()),
    }
}

const FIXTURE: &str = "token=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8 mail jane@example.com \
        at /Users/jane/x/y session 0f8e2f4a-1b2c-4d5e-8f90-123456789abc \
        in acmecorp, vault internal/notes/a.md, login jdoe42, host privatehost session ses_abc123Private /srv/report-user-home/private.txt";

#[test]
fn draft_masks_every_private_class() {
    let draft = build(&Source::Text(FIXTURE), None, &ctx(), "o/r", None).unwrap();
    for leaked in [
        "ghp_",
        "example.com",
        "/Users/",
        "0f8e2f4a",
        "acmecorp",
        "internal/",
        "jdoe42",
        "privatehost",
        "ses_abc123Private",
        "/srv/report-user-home",
    ] {
        assert!(
            !draft.title.contains(leaked) && !draft.body.contains(leaked),
            "{leaked}"
        );
    }
    assert_eq!(draft.counts.values().sum::<usize>(), 10);
    assert!(draft.url_has_body && draft.url.len() <= LINK_MAX_CHARS);
    let padded = format!("{FIXTURE} {}", "word ".repeat(2000));
    let long = build(&Source::Text(&padded), None, &ctx(), "o/r", None).unwrap();
    assert!(!long.url_has_body && !long.url.contains("&body="));
}

#[test]
fn a_surviving_secret_refuses_the_draft() {
    let planted = "ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8";
    let refusal = check_clean("[bug] x", planted, &ctx()).unwrap_err();
    assert!(refusal.contains("secret") && !refusal.contains("ghp_"));
    assert!(check_clean("[bug] x", "token=[redacted]", &ctx()).is_ok());
}
