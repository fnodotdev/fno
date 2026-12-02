use super::*;

#[test]
fn only_open_rows_get_guesses_and_low_ones_stay_off_the_write_list() {
    let done = json!({"id": "x-1", "status": "done", "title": "mux pane keeper"});
    assert!(!is_open(&done));
    let open = json!({"id": "x-2", "status": "idea", "title": "mux pane keeper portal"});
    assert!(is_open(&open));
    let (high, low) = split(&open);
    assert_eq!(
        high,
        vec!["area:mux".to_string(), "audience:user".to_string()]
    );
    assert!(low.is_empty());
    let vague = json!({"id": "x-3", "status": "idea", "title": "the review merge"});
    let (high, low) = split(&vague);
    assert!(high.is_empty() && !low.is_empty());
}
