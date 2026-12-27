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

#[test]
fn a_server_with_no_health_path_reads_down_when_its_origin_answers_nothing() {
    let bare = ProbePaths::default();
    let down = |reply: fn() -> Reply| state_of("http://s", &bare, Some("start-it"), &|_| reply());
    assert_eq!(
        down(|| Reply::TimedOut),
        Some(ServerState::Down {
            start: Some("start-it".into())
        })
    );
    assert_eq!(
        down(|| Reply::Refused),
        Some(ServerState::Down {
            start: Some("start-it".into())
        })
    );
    assert_eq!(down(|| Reply::Body(404, String::new())), None);
}

/// Pins `<dir>/.fno/config.toml` as the machine config, the one file that
/// may define a provider. The env guard drops before the lock.
fn pin_machine_config(
    dir: &std::path::Path,
) -> (
    crate::claims::EnvVarGuard,
    std::sync::MutexGuard<'static, ()>,
) {
    use crate::claims::{test_env_lock, EnvVarGuard};
    let lock = test_env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = dir.join(".fno/config.toml");
    let pin = EnvVarGuard::set("FNO_CONFIG", &path.display().to_string());
    (pin, lock)
}

#[test]
fn a_bare_declared_server_on_a_closed_port_is_probed_and_marked_down() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let dir = tempfile::tempdir().expect("tempdir");
    let cfg = dir.path().join(".fno");
    std::fs::create_dir_all(&cfg).expect("cfg dir");
    std::fs::write(
        cfg.join("config.toml"),
        format!(
            "[model_routing.providers.closedbox]\nprotocol = \"anthropic\"\nbase_url = \"http://127.0.0.1:{port}\"\napi_key_env = \"X\"\n"
        ),
    )
    .expect("write config");
    let _pin = pin_machine_config(dir.path());
    let states = server_states(dir.path(), ["closedbox"].into_iter(), &curl_reply);
    assert_eq!(
        states
            .get("closedbox")
            .and_then(|v| v.get("state"))
            .and_then(Value::as_str),
        Some("down")
    );
}

fn declared_provider(dir: &std::path::Path, name: &str, base_url: &str) {
    let cfg = dir.join(".fno");
    std::fs::create_dir_all(&cfg).expect("cfg dir");
    std::fs::write(
        cfg.join("config.toml"),
        format!(
            "[model_routing.providers.{name}]\nprotocol = \"anthropic\"\nbase_url = \"{base_url}\"\napi_key_env = \"X\"\n"
        ),
    )
    .expect("write config");
}

#[test]
fn a_gate_route_on_a_closed_port_blocks_with_a_down_reason() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    drop(listener);
    let dir = tempfile::tempdir().expect("tempdir");
    // A `/v1` suffix exercises the origin strip the probe reads through.
    let _pin = pin_machine_config(dir.path());
    declared_provider(
        dir.path(),
        "closedbox",
        &format!("http://127.0.0.1:{port}/v1"),
    );
    let reason = route_block_reason(dir.path(), "closedbox/model").expect("closed port blocks");
    assert!(reason.contains("refused or timed out"), "{reason}");
    assert!(reason.contains(&port.to_string()), "{reason}");
    // A route with no record probes nothing and answers None.
    assert!(route_block_reason(dir.path(), "ghost/nothing").is_none());
}

#[test]
fn a_bound_but_silent_server_times_the_gate_probe_out() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let dir = tempfile::tempdir().expect("tempdir");
    let _pin = pin_machine_config(dir.path());
    declared_provider(dir.path(), "silentbox", &format!("http://127.0.0.1:{port}"));
    let reason = route_block_reason(dir.path(), "silentbox")
        .expect("a bound-but-silent server blocks the launch");
    assert!(reason.contains("refused or timed out"), "{reason}");
    drop(listener);
}

#[test]
fn a_vendor_preset_route_is_never_probed_by_the_gate() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(
        route_block_reason(dir.path(), "zai/glm").is_none(),
        "a hosted preset with no probe paths probes nothing"
    );
}
