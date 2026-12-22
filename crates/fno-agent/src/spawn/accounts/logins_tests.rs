use super::*;
use crate::claude_vault::{ExternalFailure, Principal};
use std::cell::RefCell;
use std::collections::BTreeMap;

const NOW: f64 = 1_789_400_000.0;

struct Fake(BTreeMap<String, String>);

impl SlotProbe for Fake {
    fn keychain(&self, service: &str) -> Result<Option<String>, ExternalFailure> {
        Ok(self.0.get(service).cloned())
    }
    fn profile(&self, _bearer: &str) -> Result<Principal, ExternalFailure> {
        Ok(Principal {
            account_uuid: "a".into(),
            organization_uuid: "o".into(),
            email: Some("jn@makersof.xyz".into()),
        })
    }
}

fn claude_blob(token: &str, expires_ms: f64) -> String {
    json!({"claudeAiOauth": {"accessToken": token, "refreshToken": "r", "expiresAt": expires_ms,
            "subscriptionType": "max", "rateLimitTier": "default_claude_max_20x"}})
    .to_string()
}

fn jwt(claims: Value) -> String {
    let enc = |v: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    format!("{}.{}.sig", enc(&json!({"alg": "none"})), enc(&claims))
}

fn run_read(
    slot: &Fake,
    codex_home: PathBuf,
    env: BTreeMap<&str, &str>,
    answer: &dyn Fn(&str) -> (u16, String),
) -> (Vec<Login>, Vec<String>) {
    let calls = RefCell::new(Vec::new());
    let http = |config: &str| {
        calls.borrow_mut().push(config.to_string());
        Ok(answer(config))
    };
    let env_fn = |name: &str| env.get(name).map(|v| v.to_string());
    let dir = PathBuf::from("/nonexistent-fno-test/cfg");
    let ctx = Ctx {
        slot,
        http: &http,
        env: &env_fn,
        claude_dirs: vec![(dir, None)],
        codex_home,
    };
    let rows = read(&ctx, NOW);
    (rows, calls.into_inner())
}

#[test]
fn claude_rows_read_live_token_and_dedupe_items() {
    let scoped = keychain_service(Path::new("/nonexistent-fno-test/cfg")).unwrap();
    let live = claude_blob("tok-live", (NOW + 3600.0) * 1000.0);
    let mut items = BTreeMap::new();
    items.insert(UNSCOPED_SERVICE.to_string(), live.clone());
    items.insert(scoped.clone(), live);
    let usage = json!({"five_hour": {"utilization": 50.0, "resets_at": NOW + 9000.0},
            "seven_day": {"utilization": 10.0, "resets_at": NOW + 302_400.0}});
    let (rows, calls) = run_read(
        &Fake(items),
        PathBuf::from("/nonexistent"),
        BTreeMap::new(),
        &|_| (200, usage.to_string()),
    );
    assert_eq!(rows.len(), 1, "one token served by two items is one row");
    let row = &rows[0];
    assert_eq!(row.label, "System default");
    assert_eq!(row.sources.len(), 2);
    assert_eq!(row.plan.as_deref(), Some("max 20x"));
    assert_eq!(row.identity.as_deref(), Some("j***@makersof.xyz"));
    assert_eq!(row.reason, None);
    let five = row.windows.iter().find(|w| w.label == "5h").unwrap();
    assert_eq!(
        five.pace(NOW),
        Some(0.0),
        "half used at half elapsed is even pace"
    );
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains("Bearer tok-live") && calls[0].contains("oauth/usage"));
}

#[test]
fn expired_tokens_are_reported_never_refreshed() {
    let mut items = BTreeMap::new();
    items.insert(
        UNSCOPED_SERVICE.to_string(),
        claude_blob("tok-old", (NOW - 60.0) * 1000.0),
    );
    let codex = tempfile::tempdir().unwrap();
    let access = jwt(json!({"exp": NOW - 1.0}));
    std::fs::write(
            codex.path().join("auth.json"),
            json!({"tokens": {"access_token": access, "refresh_token": "r", "account_id": "acc",
                "id_token": jwt(json!({"email": "x@y.z", "https://api.openai.com/auth": {"chatgpt_plan_type": "pro"}}))}})
            .to_string(),
        )
        .unwrap();
    let (rows, calls) = run_read(
        &Fake(items),
        codex.path().to_path_buf(),
        BTreeMap::new(),
        &|_| (500, String::new()),
    );
    assert!(
        calls.is_empty(),
        "an expired token makes no request: {calls:?}"
    );
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.reason == Some("token-expired")));
    let codex_row = rows.iter().find(|r| r.provider == "openai").unwrap();
    assert_eq!(codex_row.plan.as_deref(), Some("pro"));
    assert_eq!(codex_row.identity.as_deref(), Some("x***@y.z"));
}

#[test]
fn codex_and_api_keys_read_their_endpoints() {
    let codex = tempfile::tempdir().unwrap();
    std::fs::write(
        codex.path().join("auth.json"),
        json!({"tokens": {"access_token": jwt(json!({"exp": NOW + 600.0})), "account_id": "acc"}})
            .to_string(),
    )
    .unwrap();
    let codex_body = json!({"plan_type": "pro", "rate_limit": {"primary_window":
            {"used_percent": 9, "limit_window_seconds": 604_800, "reset_at": NOW + 117_774.0}, "secondary_window": null}});
    let zai_body = json!({"success": true, "code": 200, "data": {"limits": [
            {"type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 40, "nextResetTime": ((NOW + 3600.0) * 1000.0) as i64}]}});
    let env = BTreeMap::from([
        ("ZAI_API_KEY", "zk-1234"),
        ("Z_AI_API_KEY", "zk-1234"),
        ("KIMI_API_KEY", "km-9999"),
    ]);
    let answer = |config: &str| {
        if config.contains("wham/usage") {
            assert!(config.contains("ChatGPT-Account-Id: acc"));
            (200, codex_body.to_string())
        } else {
            assert!(config.contains("api.z.ai") && config.contains("Bearer zk-1234"));
            (200, zai_body.to_string())
        }
    };
    let (rows, calls) = run_read(
        &Fake(BTreeMap::new()),
        codex.path().to_path_buf(),
        env,
        &answer,
    );
    assert_eq!(
        calls.len(),
        2,
        "one codex read, one z.ai read for two names of one key"
    );
    let codex_row = rows.iter().find(|r| r.provider == "openai").unwrap();
    assert_eq!(
        (
            codex_row.windows[0].label.as_str(),
            codex_row.windows[0].used_pct
        ),
        ("weekly", 9.0)
    );
    let zai = rows.iter().find(|r| r.provider == "zai").unwrap();
    assert_eq!(
        (zai.windows[0].label.as_str(), zai.windows[0].span_s),
        ("5h", Some(18_000.0))
    );
    assert_eq!(zai.identity.as_deref(), Some("...1234"));
    let kimi = rows.iter().find(|r| r.provider == "kimi").unwrap();
    assert_eq!(kimi.reason, Some("usage-unsupported"));
}

#[test]
fn opencode_rows_keep_null_active_and_never_read_the_credential_value() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("opencode.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE credential (integration_id TEXT, label TEXT, active INTEGER, value TEXT);\
         INSERT INTO credential VALUES ('opencode-go', 'OpenCode Go', 1, 'secret-sentinel');\
         INSERT INTO credential VALUES ('zai-coding-plan', 'OpenCode Zen', NULL, 'secret-sentinel');\
         INSERT INTO credential VALUES ('disabled', 'Disabled', 0, 'secret-sentinel');",
    )
    .unwrap();
    drop(conn);

    let previous = std::env::var_os("OPENCODE_DB");
    std::env::set_var("OPENCODE_DB", &path);
    let rows = opencode_logins(NOW);
    match previous {
        Some(value) => std::env::set_var("OPENCODE_DB", value),
        None => std::env::remove_var("OPENCODE_DB"),
    }

    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|row| { row.label == "OpenCode Go" && row.sources == ["opencode:opencode-go"] }));
    assert!(rows
        .iter()
        .any(|row| { row.label == "OpenCode Zen" && row.sources == ["opencode:zai-coding-plan"] }));
    assert!(!format!("{rows:?}").contains("secret-sentinel"));
}
