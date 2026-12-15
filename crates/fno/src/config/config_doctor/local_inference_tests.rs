use super::*;

fn config() -> Value {
    json!({
        "agents": {"provider_limits": {}},
        "model_routing": {"providers": {
            "studio64": {
                "anthropic": {"base_url": "http://192.168.50.234:6464"},
                "openai": {"base_url": "http://192.168.50.234:6464/v1"},
                "endpoints": {"health": "/health"},
                "limits": {"max_concurrent": 8, "lanes": 6},
                "lifecycle": {"start": "nohup ~/splash-lan.sh &", "where": "studio64"},
                "models": {"qwen4-35b-a3b-splash": {"context": 262144, "compact_at": 130000}}
            },
            "hosted": {"anthropic": {"base_url": "https://api.hosted.example"}}
        }}
    })
}

fn answer(status: u16, body: &str) -> Response {
    Response {
        status,
        body: body.to_string(),
    }
}

#[test]
fn an_up_server_reads_reachable_and_names_the_protocols_it_answers() {
    let servers = servers_from_config(&config());
    assert_eq!(servers.len(), 1, "a hosted record is not a local server");
    let prober = |req: &Request| match req.url.as_str() {
        "http://192.168.50.234:6464/health" => answer(200, ""),
        "http://192.168.50.234:6464/v1/messages" => answer(200, "{}"),
        "http://192.168.50.234:6464/v1/models" => {
            answer(200, r#"{"data":[{"id":"qwen4-35b-a3b-splash"}]}"#)
        }
        _ => answer(404, ""),
    };
    let row = check(servers.first().expect("one server"), &prober);
    assert!(row.reachable);
    assert_eq!(row.protocols, ["anthropic"]);
    assert_eq!(row.auth, "ok");
    assert!(row.models.missing.is_empty());
    assert_eq!(row.concurrency.verdict, "ok");
}

#[test]
fn a_refusing_host_is_a_row_with_the_start_command_and_exit_zero() {
    let down = |_: &Request| answer(0, "");
    let mut out = String::new();
    assert_eq!(report(&config(), false, &down, &mut out), 0);
    assert!(out.contains("studio64: reachable: false"), "{out}");
    assert!(out.contains("nohup ~/splash-lan.sh &"), "{out}");
    let mut json_out = String::new();
    assert_eq!(report(&config(), true, &down, &mut json_out), 0);
    assert!(json_out.contains(r#""reachable":false"#), "{json_out}");
}

fn twin_config() -> Value {
    json!({"model_routing": {"providers": {
        "studio64": {"protocol": "anthropic", "base_url": "http://192.168.50.234:6464", "api_key_env": "SPLASH_KEY"},
        "studio64-openai": {"protocol": "openai", "base_url": "http://192.168.50.234:6464/v1", "api_key_env": "SPLASH_KEY"},
        "hosted": {"protocol": "anthropic", "base_url": "https://api.hosted.example"},
        "hosted-openai": {"protocol": "openai", "base_url": "https://api.hosted.example/v1"}
    }}})
}

#[test]
fn two_records_on_one_host_with_different_protocols_print_the_fold() {
    let twins = legacy_twins(&twin_config());
    assert_eq!(twins.len(), 1, "a hosted pair is not a local twin");
    let fold = twins.first().expect("one fold");
    assert_eq!(
        (fold.keep.as_str(), fold.twin.as_str()),
        ("studio64", "studio64-openai")
    );
    assert_eq!(
        fold.set,
        ["fno config set model_routing.providers.studio64.openai.base_url=http://192.168.50.234:6464/v1"]
    );
    assert!(fold
        .folded_toml
        .contains("[model_routing.providers.studio64.openai]"));
    assert_eq!(
        fold.unset,
        "fno config unset model_routing.providers.studio64-openai"
    );
    let down = |_: &Request| answer(0, "");
    let mut out = String::new();
    assert_eq!(report(&twin_config(), false, &down, &mut out), 0);
    assert!(
        out.contains("studio64-openai: legacy twin of studio64"),
        "{out}"
    );
}

#[test]
fn a_record_with_endpoint_tables_has_no_twin() {
    assert!(legacy_twins(&config()).is_empty());
}
