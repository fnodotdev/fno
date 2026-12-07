use super::*;

fn paths() -> ProbePaths {
    ProbePaths {
        health: Some("/health".into()),
        metrics: Some("/metrics".into()),
        ..ProbePaths::default()
    }
}

fn state(health: Reply, metrics: Reply) -> Option<ServerState> {
    let health = std::cell::RefCell::new(Some(health));
    let metrics = std::cell::RefCell::new(Some(metrics));
    state_of("http://s", &paths(), Some("start-it"), &|url| {
        let cell = if url.ends_with("/health") {
            &health
        } else {
            &metrics
        };
        cell.borrow_mut().take().expect("one read per path")
    })
}

#[test]
fn waiting_above_zero_reads_full() {
    let body = "splash_frontend_waiting 2\n".to_string();
    assert_eq!(
        state(Reply::Body(200, String::new()), Reply::Body(200, body)),
        Some(ServerState::Full { waiting: 2.0 })
    );
}

#[test]
fn an_idle_server_reads_up() {
    let body = "splash_frontend_waiting 0\n".to_string();
    assert_eq!(
        state(Reply::Body(200, String::new()), Reply::Body(200, body)),
        None
    );
}

#[test]
fn a_refused_health_read_marks_the_lane_down_with_its_start_hint() {
    assert_eq!(
        state(Reply::Refused, Reply::TimedOut),
        Some(ServerState::Down {
            start: Some("start-it".into())
        })
    );
}

#[test]
fn a_metrics_timeout_never_skips_and_names_the_timeout() {
    let Some(ServerState::LoadUnread { reason }) =
        state(Reply::Body(200, String::new()), Reply::TimedOut)
    else {
        panic!("a metrics timeout must read as load_unread");
    };
    assert!(reason.contains("timed out"), "{reason}");
}
