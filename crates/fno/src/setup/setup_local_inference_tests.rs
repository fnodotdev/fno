use super::*;
use crate::config::config_doctor::local_inference::{Request, Response};

fn reply(status: u16, body: &str) -> Response {
    Response {
        status,
        body: body.to_string(),
    }
}

/// LM Studio on its default port: the list answers, `/api/v0/models` carries
/// the window, chat completions answers, messages and responses 404.
fn lmstudio(req: &Request) -> Response {
    let path = req.url.strip_prefix("http://127.0.0.1:1234");
    match path {
        Some("/v1/models") => reply(200, r#"{"data":[{"id":"qwen3-4b"}]}"#),
        Some("/api/v0/models") => reply(
            200,
            r#"{"data":[{"id":"qwen3-4b","loaded_context_length":32768}]}"#,
        ),
        Some("/v1/chat/completions") => reply(200, "{}"),
        Some(_) => reply(404, ""),
        None => reply(0, ""),
    }
}

fn value<'a>(d: &'a Declaration, key: &str) -> Option<&'a str> {
    d.pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

#[test]
fn lmstudio_base_url_writes_the_openai_table_and_a_models_entry() {
    let wanted = Wanted {
        base_url: Some("http://127.0.0.1:1234/v1"),
        name: None,
        lanes: None,
    };
    let Outcome::Declared(d) = plan(&wanted, &lmstudio) else {
        panic!("a server that lists a model is declared");
    };
    assert_eq!(d.name, "lmstudio");
    let p = "model_routing.providers.lmstudio";
    assert_eq!(
        value(&d, &format!("{p}.openai.base_url")),
        Some("http://127.0.0.1:1234/v1")
    );
    assert_eq!(value(&d, &format!("{p}.openai.wire_api")), Some("chat"));
    assert_eq!(
        value(&d, &format!("{p}.models.qwen3-4b.context")),
        Some("32768")
    );
    assert_eq!(value(&d, &format!("{p}.limits.lanes")), Some("2"));
    assert_eq!(value(&d, &format!("{p}.anthropic.base_url")), None);
    assert_eq!(
        value(&d, &format!("{p}.harness.claude.permission_mode")),
        None
    );
}

#[test]
fn an_anthropic_server_gets_the_claude_profile_and_the_safety_line() {
    let prober = |req: &Request| match req.url.as_str() {
        "http://h:9/v1/models" => reply(200, r#"{"data":[{"id":"m","max_model_len":8192}]}"#),
        "http://h:9/v1/messages" => reply(200, "{}"),
        _ => reply(404, ""),
    };
    let wanted = Wanted {
        base_url: Some("http://h:9"),
        name: Some("box"),
        lanes: Some(6),
    };
    let Outcome::Declared(d) = plan(&wanted, &prober) else {
        panic!("declared");
    };
    let p = "model_routing.providers.box";
    assert_eq!(
        value(&d, &format!("{p}.anthropic.base_url")),
        Some("http://h:9")
    );
    assert_eq!(value(&d, &format!("{p}.limits.lanes")), Some("6"));
    assert_eq!(
        value(&d, &format!("{p}.harness.claude.permission_mode")),
        Some("bypassPermissions")
    );
    assert!(d.notes.iter().any(|n| n == BYPASS_NOTE));
}

#[test]
fn no_answer_writes_nothing_and_names_the_re_entry_command() {
    let wanted = Wanted {
        base_url: Some("http://127.0.0.1:9"),
        name: None,
        lanes: None,
    };
    let Outcome::Silent(message) = plan(&wanted, &|_: &Request| reply(0, "")) else {
        panic!("a silent server declares nothing");
    };
    assert!(message
        .contains("fno config setup run --only local-inference --base-url http://127.0.0.1:9"));
}

#[test]
fn a_dotted_model_id_is_named_not_written() {
    let prober = |req: &Request| match req.url.as_str() {
        "http://h:9/v1/models" => reply(
            200,
            r#"{"data":[{"id":"llama-3.1-8b","max_model_len":8192}]}"#,
        ),
        _ => reply(404, ""),
    };
    let wanted = Wanted {
        base_url: Some("http://h:9"),
        name: Some("box"),
        lanes: None,
    };
    let Outcome::Declared(d) = plan(&wanted, &prober) else {
        panic!("declared");
    };
    assert!(d.pairs.iter().all(|(k, _)| !k.contains(".models.")));
    assert!(d.notes.iter().any(|n| n.contains("llama-3.1-8b")));
}

#[test]
fn a_name_that_is_not_a_config_key_is_refused() {
    let wanted = Wanted {
        base_url: Some("http://h:9"),
        name: Some("a.b"),
        lanes: None,
    };
    assert!(matches!(
        plan(&wanted, &|_: &Request| reply(0, "")),
        Outcome::Refused(_)
    ));
}

#[test]
fn a_declared_lane_cap_is_read_back_and_an_unset_one_is_not() {
    let got = r#"{"value":{"providers":{"box":{"limits":{"lanes":6}},"bare":{"limits":null}}}}"#;
    assert_eq!(existing_lanes(got, "box"), Some(6));
    assert_eq!(existing_lanes(got, "bare"), None);
    assert_eq!(existing_lanes(got, "missing"), None);
    assert_eq!(existing_lanes("not json", "box"), None);
}
