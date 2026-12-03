use super::*;
use std::collections::VecDeque;

/// Scripted HTTP: responses pop in call order; every call is logged.
#[derive(Default)]
pub struct ScriptedHttp {
    pub responses: VecDeque<PostResult>,
    pub calls: Vec<(String, String, Option<String>)>,
}

impl ScriptedHttp {
    pub fn ok(mut self, body: &str) -> Self {
        self.responses.push_back(PostResult {
            status: Some(200),
            body: body.to_string(),
            error: None,
        });
        self
    }

    pub fn status(mut self, status: u16) -> Self {
        self.responses.push_back(PostResult {
            status: Some(status),
            body: String::new(),
            error: None,
        });
        self
    }
}

impl ChatHttp for ScriptedHttp {
    fn call(
        &mut self,
        method: &str,
        url: &str,
        _headers: &[(String, String)],
        body: Option<&str>,
    ) -> PostResult {
        self.calls
            .push((method.into(), url.into(), body.map(str::to_string)));
        self.responses.pop_front().unwrap_or(PostResult {
            status: Some(200),
            body: "{}".into(),
            error: None,
        })
    }
}

pub fn question() -> AttentionItem {
    let raw = r#"{"ts":"2026-09-26T00:00:00Z","type":"operator_question","source":"t","data":{"question_id":"q-9","question":"Which?","ask":"pick","session_id":"s1","cwd":"/r/fno","node":"x-aaaa","asker":"w1","options":[{"n":1,"text":"A","next":"x"},{"n":2,"text":"B","next":"y"},{"n":3,"text":"C","next":"z"}],"context":{"blocked_because":"b","options_rationale":"r","recommendation":{"option":1,"why":"narrow"},"unknowns":"u","reversible":"yes","meanwhile":"stops"}}}"#;
    let items = crate::attention::project(raw, &[], "", 0);
    assert!(items[0].ready, "fixture question is ready");
    items[0].clone()
}

pub fn pin() -> AttentionItem {
    let mut item = question();
    item.id = "q-pin".into();
    item.kind = "pin".into();
    item.options.clear();
    item
}

pub fn sink(kind: ChatKind) -> ChatSink {
    ChatSink {
        name: "chat".into(),
        kind,
        token: "tok".into(),
        allow: vec!["42".into()],
        target: "100".into(),
        url: Some("http://127.0.0.1:1234".into()),
    }
}

pub fn future() -> Instant {
    Instant::now() + std::time::Duration::from_secs(60)
}

/// The `attention_answer` rows in the declared root's journal.
pub fn answer_rows() -> Vec<serde_json::Value> {
    let home = crate::paths::AgentsHome::from_env();
    crate::event_store::journal_text(&crate::provider_cap::questions_path(&home), &[])
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["type"] == "attention_answer")
        .map(|v| v["data"].clone())
        .collect()
}
