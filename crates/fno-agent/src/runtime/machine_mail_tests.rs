use super::{mail_argv, MailArm};

fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

#[test]
fn events_push_uses_named_fallback_and_scheduler_origin_without_a_session() {
    assert_eq!(
        mail_argv(MailArm::EventsPush, None, "parent", "body"),
        strings(&[
            "agents",
            "mail",
            "send",
            "--from-name",
            "events-push",
            "--origin",
            "scheduler",
            "--",
            "parent",
            "body",
        ])
    );
}
