use super::*;

struct EnvGuard {
    key: &'static str,
    old: Option<String>,
}
impl EnvGuard {
    fn set(key: &'static str, value: &str) -> EnvGuard {
        let old = std::env::var(key).ok();
        std::env::set_var(key, value);
        EnvGuard { key, old }
    }
}
impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.old {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

fn fake_bin(dir: &Path, name: &str, version: &str) -> PathBuf {
    crate::write_exec_stub(dir, name, &format!("#!/bin/sh\necho {version}\n"))
}

#[test]
fn the_v1_document_carries_the_map_the_live_binary_resolves() {
    let doc = grant_document(
        OpencodeContract::V1,
        &["/w/t".to_string(), "/w/t/*".to_string()],
        None,
    );
    let ext = doc["permission"]["external_directory"].clone();
    assert_eq!(ext["/w/t"], json!("allow"));
    assert_eq!(ext["/w/t/*"], json!("allow"));
    assert_eq!(doc["$schema"], json!("https://opencode.ai/config.json"));
    // 1.x carries a typed model on its real --model flag: the doc names
    // no model either way.
    let typed = grant_document(
        OpencodeContract::V1,
        &["/w/t".to_string()],
        Some("zai-coding-plan/glm-5.3-flash"),
    );
    assert!(typed.get("model").is_none(), "{typed}");
}

#[test]
fn the_v2_document_carries_the_rule_list_the_docs_flatten() {
    let doc = grant_document(
        OpencodeContract::V2,
        &["/w/t".to_string(), "/w/t/*".to_string()],
        None,
    );
    let list = doc["permissions"].as_array().unwrap();
    assert_eq!(list.len(), 2);
    for rule in list {
        assert_eq!(rule["action"], json!("external_directory"));
        assert_eq!(rule["effect"], json!("allow"));
    }
    assert_eq!(list[0]["resource"], json!("/w/t"));
    assert_eq!(list[1]["resource"], json!("/w/t/*"));
    // An unnamed launch names no model: the user's config decides.
    assert!(doc.get("model").is_none(), "{doc}");
    // A typed model rides the doc's top-level model string: 2.x takes no
    // --model flag, so the config is the value's only ride.
    let typed = grant_document(
        OpencodeContract::V2,
        &["/w/t".to_string()],
        Some("proj-prov/proj-model"),
    );
    assert_eq!(typed["model"], json!("proj-prov/proj-model"), "{typed}");
}

#[test]
fn a_readable_version_writes_the_grant_and_names_it_in_the_env() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("wt");
    std::fs::create_dir_all(&cwd).unwrap();
    let bin = fake_bin(tmp.path(), "oc-v1", "1.18.33");
    let dirs = tmp.path().join("state");
    std::fs::create_dir_all(&dirs).unwrap();
    let _g = EnvGuard::set("FNO_WORKER_ADD_DIRS", &dirs.display().to_string());
    // The grant file lands in the declared test home, never the
    // operator's ambient state root.
    let _h = EnvGuard::set(crate::paths::HOME_ENV, &tmp.path().display().to_string());
    let pairs = pane_grant_env_with(&cwd, &bin.display().to_string(), None).unwrap();
    assert_eq!(pairs.len(), 1, "{pairs:?}");
    assert_eq!(pairs[0].0, "OPENCODE_CONFIG");
    let written = std::fs::read_to_string(&pairs[0].1).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&written).unwrap();
    let ext = &doc["permission"]["external_directory"];
    let cwd_trim = std::fs::canonicalize(&cwd)
        .unwrap_or_else(|_| cwd.clone())
        .display()
        .to_string();
    let star = format!("{cwd_trim}/*");
    assert_eq!(ext[cwd_trim.as_str()], json!("allow"), "{doc}");
    assert_eq!(ext[star.as_str()], json!("allow"), "{doc}");
}

#[test]
fn an_unreadable_binary_earns_no_grant() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("wt");
    std::fs::create_dir_all(&cwd).unwrap();
    let pairs = pane_grant_env_with(&cwd, "/nonexistent/opencode-missing", None).unwrap();
    assert!(pairs.is_empty(), "{pairs:?}");
    // The guard's other arm: a 2.x typed model had the doc as its only
    // ride, so an unearned grant refuses naming the thread lane.
    let refused = pane_grant_env_with(&cwd, "/nonexistent/opencode-missing", Some("p/m"));
    assert!(refused.is_err());
    assert!(
        refused.unwrap_err().contains("thread lane"),
        "the refusal names the thread lane"
    );
}
