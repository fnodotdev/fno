use super::*;
use crate::convert::ConvertHost;

fn plan() -> ConvertPlan {
    ConvertPlan {
        name: "lead-delivery".to_string(),
        harness: "pi".to_string(),
        strategy: "keeper-rebind".to_string(),
        preserves_id: true,
        session_id: "11111111-2222-3333-4444-555555555555".to_string(),
        host: ConvertHost::KeeperPane {
            session: "fno".to_string(),
            pane_id: 2313,
            keeper_socket: "/state/mux/panes/fno-2313.sock".to_string(),
            keeper_pid: 900,
            child_pid: 4242,
        },
        steps: vec![],
    }
}

fn identify(child_pid: u32, session_id: &str, keeper_pid: u32) -> serde_json::Value {
    serde_json::json!({
        "keeper_pid": keeper_pid,
        "child_pid": child_pid,
        "argv": ["pi", "--session-id", session_id],
    })
}

#[test]
fn the_hand_off_addresses_the_live_pane_and_the_target() {
    let seen = std::cell::RefCell::new(Vec::new());
    let run = |session: &str, pane: u64, target: &str| {
        seen.borrow_mut()
            .push((session.to_string(), pane, target.to_string()));
        Ok(())
    };
    hand_off(
        &plan(),
        std::path::Path::new("/state/mux/threads/lead-delivery.sock"),
        &run,
    )
    .expect("the hand-off runs");
    assert_eq!(
        seen.into_inner(),
        vec![(
            "fno".to_string(),
            2313,
            "/state/mux/threads/lead-delivery.sock".to_string()
        )]
    );
}

#[test]
fn a_moved_keeper_holding_another_child_or_session_refuses() {
    let wrong_child = verify_moved(
        &plan(),
        &identify(9999, "11111111-2222-3333-4444-555555555555", 900),
        "/state/mux/threads/worker.sock",
    )
    .expect_err("another child refuses");
    assert!(wrong_child.contains("9999"), "{wrong_child}");
    assert!(wrong_child.contains("4242"), "{wrong_child}");

    let wrong_session = verify_moved(
        &plan(),
        &identify(4242, "another-session", 900),
        "/state/mux/threads/worker.sock",
    )
    .expect_err("refuses");
    assert!(wrong_session.contains("another-session"), "{wrong_session}");
}

#[test]
fn a_moved_keeper_answering_nothing_refuses_rather_than_guessing() {
    let silent = verify_moved(
        &plan(),
        &serde_json::json!({}),
        "/state/mux/threads/worker.sock",
    )
    .expect_err("refuses");
    assert!(silent.contains("child pid"), "{silent}");

    let no_session = verify_moved(
        &plan(),
        &serde_json::json!({"keeper_pid": 900, "child_pid": 4242, "argv": ["pi"]}),
        "/state/mux/threads/worker.sock",
    )
    .expect_err("refuses");
    assert!(no_session.contains("session id"), "{no_session}");
}
