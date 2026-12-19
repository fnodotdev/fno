use super::*;

#[test]
fn held_waiters_poll_slower_the_deeper_they_queue() {
    assert_eq!(held_poll_sleep(None), Duration::from_millis(500));
    assert_eq!(held_poll_sleep(Some(0)), Duration::from_millis(500));
    assert_eq!(held_poll_sleep(Some(3)), Duration::from_millis(2000));
    assert_eq!(held_poll_sleep(Some(95)), Duration::from_secs(5));
}

/// Cargo 1.100's build-dir layout runs a harness from `build/<pkg>/<hash>/out`;
/// a door that matched only `deps/` admitted it unrefused and unpinned.
#[test]
fn the_run_door_classes_both_cargo_harness_layouts_as_tests() {
    for test in [
        "/c/2e/30/debug/deps/fno_agent-63f3bb926cc1b509",
        "/c/2e/30/release/build/fno-agent/63f3bb926cc1b509/out/fno_agent-63f3bb926cc1b509",
        "/c/2e/30/debug/build/fno-agent/0794abf9622e14a4/out/merge_command_parity-0794abf9622e14a4",
        "/var/folders/x/rustdoctestABC/rust_out",
    ] {
        assert!(is_test_program(test), "{test} is a test harness");
    }
    for not_test in [
        "",
        "/w/target/debug/fno",
        "/w/target/debug/examples/demo",
        "/c/2e/30/debug/build/fno-agent/f0f2e9fe961f3af2/out/fno_agent_daemon",
        "/c/2e/30/debug/build/fno-agent/f0f2e9fe961f3af2/out/fno_agent-0000000000000000",
        "/c/2e/30/debug/build/thiserror-f6179fc9c610716c/build-script-build",
    ] {
        assert!(!is_test_program(not_test), "{not_test} is no test harness");
    }
}

/// Law D3323's compile-refusal parser: the first bare token after the
/// cargo basename decides, advertised aliases folded. Every shape a
/// worker types, plus the commands that must stay admitted.
#[test]
fn compile_subcommand_parse_covers_the_shapes_workers_type() {
    assert_eq!(
        compile_subcommand_of("cargo build --release"),
        Some("build")
    );
    assert_eq!(
        compile_subcommand_of("/Users/u/.cargo/bin/cargo check -p fno-agent"),
        Some("check")
    );
    assert_eq!(
        compile_subcommand_of("cargo +nightly clippy -- -D warnings"),
        Some("clippy")
    );
    assert_eq!(compile_subcommand_of("cargo b"), Some("b"));
    assert_eq!(compile_subcommand_of("cargo c"), Some("c"));
    assert_eq!(
        compile_subcommand_of("cargo --offline build"),
        Some("build")
    );
    assert_eq!(compile_subcommand_of("cargo build --tests"), Some("build"));
    // A test compile refuses with the build; out-of-scope commands stay admitted.
    assert_eq!(
        compile_subcommand_of("cargo test -p fno-agent"),
        Some("test")
    );
    assert_eq!(compile_subcommand_of("cargo t"), Some("t"));
    assert_eq!(compile_subcommand_of("cargo run --bin fno"), None);
    assert_eq!(compile_subcommand_of("cargo clean"), None);
    assert_eq!(compile_subcommand_of("cargo doc"), None);
    assert_eq!(compile_subcommand_of("cargo fmt"), None);
    assert_eq!(
        compile_subcommand_of("cargo metadata --format-version 1"),
        None
    );
    assert_eq!(compile_subcommand_of("rustc --crate-name fno_agent"), None);
    assert_eq!(compile_subcommand_of("sleep 60"), None);
}

/// A whitespace-only declared reason is undeclared: the door refuses a
/// build that carries an empty `FNO_BUILD_WHY=`.
#[test]
fn declared_build_why_rejects_whitespace_only() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let pin = crate::claims::EnvVarGuard::set("FNO_BUILD_WHY", "   ");
    assert_eq!(declared_build_why(), None);
    drop(pin);
    let pin = crate::claims::EnvVarGuard::set("FNO_BUILD_WHY", "mux shots");
    assert_eq!(declared_build_why(), Some("mux shots".to_string()));
    drop(pin);
    std::env::remove_var("FNO_BUILD_WHY");
}

#[test]
fn nested_owner_rejects_a_foreign_or_stale_token() {
    // The env pins are process-global: hold the shared env lock so a
    // sibling env test cannot clear these vars mid-read.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // A pid this test did not spawn (pid 1 on any unix machine) will never
    // match a birth value this process invents, so the token is refused
    // rather than trusted.
    std::env::set_var("FNO_TEST_OWNER_PID", "1");
    std::env::set_var("FNO_TEST_OWNER_BIRTH", "424242424242");
    let result = nested_owner();
    std::env::remove_var("FNO_TEST_OWNER_PID");
    std::env::remove_var("FNO_TEST_OWNER_BIRTH");
    assert_eq!(result, None);
}

/// The compile cap reads the spawn gate's fleet share against its
/// ceiling, from the payload the gate parses: an unreadable instrument
/// is no share, and no share admits one.
#[test]
fn compile_slots_follow_the_fleet_share_against_the_spawn_ceiling() {
    let _lock = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let pinned = std::env::var_os("FNO_TEST_BUILD_SLOTS");
    std::env::remove_var("FNO_TEST_BUILD_SLOTS");
    let share = |raw: &str| {
        crate::spawn_gate::admission_of(raw).and_then(|a| crate::spawn_gate::fleet_share(&a))
    };
    let fleet = share(
        r#"{"admission":{"verdict":"hold","axis":"fleet_cpu_share","reason":"r","share_low":0.6,"share_high":0.7}}"#,
    );
    assert_eq!(fleet, Some(0.7), "the upper bound decides");
    let blind = share(r#"{"admission":{"verdict":"refuse","axis":"cpu_instrument","reason":"r"}}"#);
    assert_eq!(blind, None);
    for (reading, want) in [
        (None, 1),
        (Some(0.25), 3),
        (Some(0.5), 2),
        (fleet, 1),
        (Some(0.9), 0),
    ] {
        assert_eq!(build_slot_cap(reading, 0.5), want, "{reading:?}");
    }
    if let Some(v) = pinned {
        std::env::set_var("FNO_TEST_BUILD_SLOTS", v);
    }
}

/// A lapsed grant still admits the cargo that started inside its window, and
/// only that one; a cargo with no readable start time cannot claim it.
#[test]
fn a_lapsed_grant_admits_only_a_cargo_started_inside_its_window() {
    for (now, started, expires_at, want) in [
        (100, Some(90), 200, true),
        (300, Some(150), 200, true),
        (300, Some(250), 200, false),
        (300, None, 200, false),
    ] {
        assert_eq!(
            grant_window_admits(now, started, expires_at),
            want,
            "now={now} started={started:?} expires_at={expires_at}"
        );
    }
}
