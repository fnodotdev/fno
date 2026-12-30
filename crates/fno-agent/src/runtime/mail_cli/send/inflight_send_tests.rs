use super::*;

#[test]
fn a_second_sender_in_the_window_still_arrives_live() {
    let session = "ffffabcd-1111-2222-3333-444455556666";
    crate::mail_hold::tests::with_hold_env(|_home| {
        assert!(crate::mail_inflight::mark(session, "fmail-0badc0de1234"));
        let wrapped = "`@lead · fmail-0badc0de5678`\nsecond";
        let mut typed = false;
        let state = inject_with_inflight_mark(session, wrapped, || {
            typed = true;
            DeliveryState::Injected
        });
        assert!(typed && state.reached(), "the second send was held back");
        assert!(crate::mail_hold::gate(session, Some(wrapped), chrono::Utc::now()).deliver);
    });
}
