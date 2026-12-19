use super::*;

const IDS: [&str; 2] = ["x-1111", "x-2222"];
const KEY: &str = "0a1b2c3d4e5f";
const REASON: &str = "NoProgress";

fn req(stalled: Vec<&str>, live: Option<bool>) -> EscalationRequest {
    EscalationRequest {
        stalled: stalled.into_iter().map(str::to_owned).collect(),
        key: KEY.to_owned(),
        reason: REASON.to_owned(),
        live,
        unknown_reason: None,
        verdict: None,
        scope: None,
        session_id: None,
        route: None,
        route_cwd: None,
    }
}

#[test]
fn the_default_route_is_the_ladder_and_skips_the_relay_mail() {
    let (mail_relay, nudge) = relay_mail(None);
    assert!(!mail_relay);
    let nudge = nudge.expect("the ladder carries the teaching line");
    assert!(nudge.contains("questions.route=ladder (default)"));
    assert!(nudge.contains("fno inbox outstanding ask"));
    let (mail_relay, nudge) = relay_mail(Some("direct"));
    assert!(!mail_relay);
    assert!(nudge.unwrap().starts_with("questions.route=direct:"));

    let ans = render(&req(IDS.to_vec(), Some(true)));
    assert!(ans.ok);
    assert!(!ans.mail_relay);
    assert!(ans.nudge.is_some());
}

#[test]
fn an_unknown_route_degrades_to_the_ladder_and_names_the_value() {
    let (mail_relay, nudge) = relay_mail(Some("relay"));
    assert!(!mail_relay);
    let nudge = nudge.expect("unknown carries the teaching line");
    assert!(nudge.contains("reads 'relay'"));
    assert!(nudge.contains("so ladder applies"));
    assert!(nudge.contains("fno inbox outstanding ask"));
}

fn question(req: &EscalationRequest) -> String {
    render(req).question.expect("ok case carries a question")
}

fn with_verdict(mut r: EscalationRequest, verdict: &str, scope: Option<&str>) -> EscalationRequest {
    r.verdict = Some(verdict.to_owned());
    r.scope = scope.map(str::to_owned);
    r
}

#[test]
fn a_failed_verdict_read_is_named_not_silent() {
    let text = question(&with_verdict(
        req(IDS.to_vec(), Some(true)),
        "unreadable registry unreadable: disk",
        Some("x-bbbb"),
    ));
    assert!(text.contains("verdict unreadable: registry unreadable: disk."));
    assert!(!text.contains("--succeed"));
}

#[test]
fn empty_set_is_refused() {
    let ans = render(&req(vec![], None));
    assert!(!ans.ok);
    let msg = ans.message.expect("refusal names itself");
    assert!(msg.contains("lead escalation refused"));
    assert!(msg.contains("empty"));
}

fn registry_row(sid: &str, scope: Option<&str>) -> crate::state::RegistryEntry {
    crate::state::RegistryEntry {
        name: "lead".to_owned(),
        harness_session_id: Some(sid.to_owned()),
        role_scope: scope.map(str::to_owned),
        ..Default::default()
    }
}

#[test]
fn scoped_marker_names_the_teamed_session_only() {
    let rows = vec![registry_row("lead-a-session", Some("fno"))];
    assert_eq!(
        scoped_marker(&rows, "lead-a-session"),
        "lead-escalation:fno"
    );
    assert_eq!(scoped_marker(&rows, "no-such-session"), MARKER);
}
