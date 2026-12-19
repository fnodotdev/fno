use super::*;

fn policy(mode: Mode, allow: &[Action]) -> Policy {
    Policy {
        mode,
        allow: allow.to_vec(),
        source: "test".to_string(),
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
