use super::*;

#[test]
fn closed_assignment_is_finished_but_unmarked_live_assignment_is_not() {
    assert_eq!(
        unfinished(
            &[(String::from("x-a"), String::from("ready"))],
            &[String::from("x-a")],
            &[],
            false,
        ),
        None
    );
    assert_eq!(
        unfinished(
            &[(String::from("x-a"), String::from("ready"))],
            &[],
            &[],
            false,
        ),
        Some((String::from("x-a"), String::from("ready")))
    );
}
