use super::*;

fn row(id: &str, priority: &str, title: &str) -> Value {
    json!({"id": id, "priority": priority, "title": title, "parent": "x-epic"})
}

#[test]
fn one_subject_forms_a_group_and_the_parent_epic_alone_forms_none() {
    let g = groups(&[
        row("x-aaaa", "p1", "lead check-in names idea children by id"),
        row("x-bbbb", "p2", "lead check-in idea children offer line"),
        row("x-cccc", "p1", "retry the websocket handshake"),
    ]);
    let lines = render_lines(&g);
    assert_eq!(lines.len(), 1, "{g:?}");
    assert!(lines.concat().contains("batch: x-aaaa + x-bbbb"));
    assert!(lines
        .concat()
        .ends_with("fno backlog contain x-aaaa x-bbbb"));
}
