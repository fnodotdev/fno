use super::*;

const SOON: Duration = Duration::from_secs(1);

fn at(code: Option<i32>, waited: Duration) -> Next {
    decide("u", code, waited, SOON)
}

#[test]
fn link_dial_redials_only_a_lost_connection_inside_the_budget() {
    for lost in [Some(SSH_LOST), Some(FAR_RETRY), None] {
        assert_eq!(at(lost, SOON), Next::Redial(SOON));
        assert!(matches!(at(lost, BUDGET), Next::Stop(reason) if reason.contains("gave up on u")));
    }
    assert_eq!(at(Some(FAR_LEFT), SOON), Next::Done);
    for (code, says) in [
        (FAR_USAGE, "fno doctor update"),
        (FAR_GONE, "gone"),
        (13, "exit 13"),
    ] {
        assert!(
            matches!(at(Some(code), SOON), Next::Stop(reason) if reason.contains(says)),
            "exit {code} must stop and name {says}"
        );
    }
}
