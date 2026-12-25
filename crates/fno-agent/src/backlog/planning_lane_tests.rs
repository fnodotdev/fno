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
    // A think row closed on an idea node is finished: the node stays an
    // idea after a think, and the close receipt is the planner's own.
    assert_eq!(
        unfinished(
            &[(String::from("x-a"), String::from("idea"))],
            &[String::from("x-a")],
            &[],
            false,
        ),
        None
    );
    // A done node finishes any assignment on it, marker or none.
    assert_eq!(
        unfinished(
            &[(String::from("x-a"), String::from("done"))],
            &[],
            &[],
            false,
        ),
        None
    );
    // A written plan on an idea node is not yet complete.
    assert_eq!(
        unfinished(
            &[(String::from("x-a"), String::from("idea"))],
            &[],
            &[String::from("x-a")],
            false,
        ),
        Some((String::from("x-a"), String::from("idea")))
    );
}
