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
    let row = check(&servers[0], &prober);
    assert_eq!(row["reachable"], json!(true));
    assert_eq!(row["protocols"], json!(["anthropic"]));
    assert_eq!(row["auth"], json!("ok"));
    assert_eq!(row["models"]["missing"], json!([]));
    assert_eq!(row["concurrency"]["verdict"], json!("ok"));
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
    let doc: Value = serde_json::from_str(&json_out).unwrap();
    assert_eq!(doc["servers"][0]["reachable"], json!(false));
}
