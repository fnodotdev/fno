// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use super::*;
use base64::Engine as _;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;

fn env_lock() -> &'static Mutex<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    &LOCK
}

/// A throwaway 2048-bit key generated per run: nothing secret is
/// committed, and the wrap/sign/verify chain is exercised end to end.
fn generated_pem() -> String {
    use rsa::pkcs1::EncodeRsaPrivateKey;
    let mut rng = rand::rngs::OsRng;
    let key = rsa::RsaPrivateKey::new(&mut rng, 2048).expect("keygen");
    key.to_pkcs1_pem(rsa::pkcs1::LineEnding::LF)
        .expect("encode pem")
        .to_string()
}

fn temp_cfg(dir: &Path) -> (AppConfig, PathBuf) {
    let pem_path = dir.join("app.pem");
    std::fs::write(&pem_path, generated_pem()).expect("write pem");
    (
        AppConfig {
            app_id: "1111111".to_string(),
            key_path: pem_path.clone(),
            installation_pin: None,
            repo: None,
        },
        dir.join("token-cache.json"),
    )
}

fn clone_auth(auth: &InstallAuth) -> InstallAuth {
    InstallAuth {
        token: auth.token.clone(),
        repos: auth.repos.clone(),
    }
}

#[test]
fn pkcs1_pem_signs_a_jwt_that_verifies_with_the_public_key() {
    let dir = std::env::temp_dir().join("fno-github-app-test-sign");
    std::fs::create_dir_all(&dir).unwrap();
    let pem = generated_pem();
    std::fs::write(dir.join("k.pem"), &pem).unwrap();
    let der = read_key_der(&dir.join("k.pem")).expect("key read");
    let jwt = sign_jwt(&der, "1111111", 1_700_000_000_000).expect("sign");
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3, "compact JWT");
    let claims = String::from_utf8(
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(parts[1])
            .unwrap(),
    )
    .unwrap();
    assert!(claims.contains("\"iss\":\"1111111\""), "{claims}");
    assert!(claims.contains("\"iat\":1699999940"), "{claims}");
    assert!(claims.contains("\"exp\":1700000480"), "{claims}");
    // The signature verifies under the public half of the same key.
    use rsa::pkcs1::DecodeRsaPrivateKey;
    use rsa::traits::PublicKeyParts;
    let key = rsa::RsaPrivateKey::from_pkcs1_pem(&pem).expect("parse");
    let (n, e) = (key.n().to_bytes_be(), key.e().to_bytes_be());
    let msg = format!("{}.{}", parts[0], parts[1]);
    let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(parts[2])
        .unwrap();
    ring::signature::RsaPublicKeyComponents { n: &n, e: &e }
        .verify(
            &ring::signature::RSA_PKCS1_2048_8192_SHA256,
            msg.as_bytes(),
            &sig,
        )
        .expect("signature verifies");
}

#[test]
fn normalize_repo_canonicalizes_every_remote_and_flag_form() {
    let n = normalize_repo;
    assert_eq!(n("Owner/Repo").as_deref(), Some("owner/repo"));
    assert_eq!(n("github.com/o/r").as_deref(), Some("o/r"));
    assert_eq!(n("https://github.com/o/r.git").as_deref(), Some("o/r"));
    assert_eq!(n("git@github.com:o/r.git").as_deref(), Some("o/r"));
    assert_eq!(n("ssh://git@github.com/o/r").as_deref(), Some("o/r"));
    // A lookalike host is not GitHub, and non-github multi-segment
    // hosts and templates are not repo slugs.
    assert_eq!(n("https://github.com.evil/o/r"), None);
    assert_eq!(n("gitlab.com/group/sub/repo"), None);
    assert_eq!(n(":owner/:repo"), None);
    assert_eq!(n("../etc/passwd"), None);
}

#[test]
fn args_carry_the_repo_through_every_spelling() {
    let case = |args: &[&str]| repo_from_args(args.iter().map(OsStr::new));
    assert_eq!(
        case(&["-R", "Owner/Repo.git"]).as_deref(),
        Some("owner/repo")
    );
    assert_eq!(case(&["--repo", "o/r"]).as_deref(), Some("o/r"));
    assert_eq!(case(&["--repo=o/r"]).as_deref(), Some("o/r"));
    assert_eq!(case(&["-Ro/r"]).as_deref(), Some("o/r"));
    assert_eq!(case(&["api", "repos/o/r/pulls"]).as_deref(), Some("o/r"));
    // A query on the repo segment itself must not poison the slug.
    assert_eq!(
        case(&["api", "repos/o/r?per_page=1"]).as_deref(),
        Some("o/r")
    );
    assert_eq!(case(&["api", "/repos/o/r"]).as_deref(), Some("o/r"));
    assert_eq!(
        case(&["api", "https://api.github.com/repos/o/r/pulls?x=1"]).as_deref(),
        Some("o/r")
    );
    // Method and header flags may sit between `api` and the endpoint.
    assert_eq!(
        case(&["api", "--method", "POST", "-H", "x: y", "repos/o/r/x"]).as_deref(),
        Some("o/r")
    );
    // Templates never resolve, and a cwd-resolved command carries no
    // repo in its args at all.
    assert_eq!(case(&["api", "repos/:owner/:repo"]), None);
    assert_eq!(case(&["pr", "view", "377"]), None);
}

#[test]
fn braced_placeholders_never_yield_a_slug() {
    // gh api's brace placeholders expand inside gh against the cwd, so
    // a slug read out of argv resolves no installation and the child
    // silently falls back to the user token - the quota burn this file
    // exists to stop.
    let case = |args: &[&str]| repo_from_args(args.iter().map(OsStr::new));
    assert_eq!(case(&["api", "repos/{owner}/{repo}/pulls/1"]), None);
    assert_eq!(case(&["api", "repos/{owner}/{repo}/branches/main"]), None);
    assert_eq!(repo_from_api_path("repos/{owner}/{repo}/pulls/1"), None);
    assert_eq!(normalize_repo("{owner}/{repo}"), None);
}

#[test]
fn config_repo_outranks_the_placeholder_endpoint() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("GH_TOKEN");
    std::env::remove_var("GITHUB_TOKEN");
    std::env::remove_var("FNO_GITHUB_APP");
    let dir = tempfile::tempdir().unwrap();
    let (mut cfg, _cache) = temp_cfg(dir.path());
    cfg.repo = Some("fixture-org/fixture-repo".to_string());
    let resolve = |_cfg: &AppConfig, owner: &str| -> Option<InstallAuth> {
        assert_eq!(owner, "fixture-org", "config names the repo");
        Some(InstallAuth {
            token: "ghs_fixture".to_string(),
            repos: vec!["fixture-org/fixture-repo".to_string()],
        })
    };
    let mut api = Command::new("gh");
    api.args(["api", "repos/{owner}/{repo}/pulls/1"]);
    api.current_dir(dir.path());
    assert_eq!(
        decision_with(&cfg, &api, resolve, false).as_deref(),
        Some("ghs_fixture")
    );
}

#[test]
fn a_stale_checkout_remote_resolves_through_repo_aliases_and_config_outranks_it() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    // The fixture file is the SOLE candidate under FNO_CONFIG, so the
    // rename map is hermetic against the machine's own alias rows.
    let dir = tempfile::tempdir().unwrap();
    let cfg_path = dir.path().join("aliases.toml");
    std::fs::write(
        &cfg_path,
        "[repo_aliases]\n\"fixture-old/example\" = \"fixture-new/example\"\n",
    )
    .unwrap();
    std::env::set_var("FNO_CONFIG", &cfg_path);
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&[
        "remote",
        "add",
        "origin",
        "git@github.com:Fixture-Old/Example.git",
    ]);
    let (cfg, _cache) = temp_cfg(dir.path());
    let mut cmd = Command::new("gh");
    cmd.args(["api", "repos/{owner}/{repo}/pulls/1"]);
    cmd.current_dir(dir.path());
    // The remote predates a repo move; the alias row carries the rename
    // so the injection resolves the moved repo's installation.
    assert_eq!(
        target_repo(&cfg, &cmd).as_deref(),
        Some("fixture-new/example")
    );
    // A checkout remote never outranks an operator naming.
    let named = AppConfig {
        app_id: cfg.app_id.clone(),
        key_path: cfg.key_path.clone(),
        installation_pin: cfg.installation_pin.clone(),
        repo: Some("fixture-org/fixture-repo".to_string()),
    };
    assert_eq!(
        target_repo(&named, &cmd).as_deref(),
        Some("fixture-org/fixture-repo")
    );
    std::env::remove_var("FNO_CONFIG");
}

#[test]
fn a_cwd_remote_names_the_repo_with_origin_outranking_upstream() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&[
        "remote",
        "add",
        "origin",
        "git@github.com:BlLsHtTnG/Fno-Books.git",
    ]);
    assert_eq!(
        repo_from_cwd(dir.path()).as_deref(),
        Some("bllshttng/fno-books")
    );
    git(&[
        "remote",
        "add",
        "upstream",
        "https://github.com/fnodotdev/fno.git",
    ]);
    assert_eq!(
        repo_from_cwd(dir.path()).as_deref(),
        Some("bllshttng/fno-books"),
        "origin outranks upstream"
    );
}

#[test]
fn injection_decision_scopes_to_the_visible_repo() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("GH_TOKEN");
    std::env::remove_var("GITHUB_TOKEN");
    std::env::remove_var("FNO_GITHUB_APP");
    // A throwaway config: the decision must read the config handed to
    // it, never the machine's own ~/.fno/config.toml, so the test is
    // hermetic on a runner with no app configured.
    let dir = tempfile::tempdir().unwrap();
    let (cfg, _cache) = temp_cfg(dir.path());
    let visible = InstallAuth {
        token: "ghs_visible".to_string(),
        repos: vec!["fnodotdev/fno".to_string()],
    };
    let resolve_visible = move |_cfg: &AppConfig, owner: &str| -> Option<InstallAuth> {
        assert_eq!(owner, "fnodotdev");
        Some(clone_auth(&visible))
    };
    let mut api = Command::new("gh");
    api.args(["api", "repos/fnodotdev/fno/pulls"]);
    assert_eq!(
        decision_with(&cfg, &api, resolve_visible, false).as_deref(),
        Some("ghs_visible")
    );
    // A repo outside the installation's list keeps the child's own auth.
    let resolve_foreign = |_cfg: &AppConfig, _owner: &str| -> Option<InstallAuth> {
        Some(InstallAuth {
            token: "ghs_foreign".to_string(),
            repos: Vec::new(),
        })
    };
    let mut foreign = Command::new("gh");
    foreign.args(["api", "repos/bllshttng/fno-books/pulls"]);
    assert_eq!(decision_with(&cfg, &foreign, resolve_foreign, false), None);
    // A command with no resolvable repo never asks the resolver.
    let mut unknown = Command::new("gh");
    unknown.args(["pr", "view", "377"]);
    assert_eq!(
        decision_with(
            &cfg,
            &unknown,
            |_: &AppConfig, _: &str| -> Option<InstallAuth> { panic!("no repo must not resolve") },
            false
        ),
        None
    );
    // An operator-exported token outranks the app before any resolution.
    std::env::set_var("GH_TOKEN", "operator-token");
    let resolve_panic =
        |_: &AppConfig, _: &str| -> Option<InstallAuth> { panic!("guards precede resolution") };
    assert_eq!(decision_with(&cfg, &api, resolve_panic, false), None);
    std::env::remove_var("GH_TOKEN");
}

#[test]
fn inject_respects_a_caller_decision_an_operator_token_and_the_kill_switch() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    // The gate is gh-only: a non-gh child never sees the token, so a
    // widened program check cannot stamp installations onto git or curl.
    let mut git = Command::new("git");
    git.args(["fetch", "origin"]);
    assert!(!inject(&mut git, OsStr::new("git")));
    assert!(git.get_envs().all(|(k, _)| k != OsStr::new("GH_TOKEN")));
    let mut curl = Command::new("curl");
    assert!(!inject(&mut curl, OsStr::new("curl")));
    assert!(curl.get_envs().all(|(k, _)| k != OsStr::new("GH_TOKEN")));
    // A caller that set or removed GH_TOKEN decided; the app never overrides.
    let mut decided = Command::new("gh");
    decided.env("GH_TOKEN", "callers-own");
    assert!(!inject_with(&mut decided, Some("app-token")));
    assert_eq!(
        decided
            .get_envs()
            .find(|(k, _)| **k == *OsStr::new("GH_TOKEN"))
            .map(|(_, v)| v.unwrap().to_string_lossy().into_owned())
            .as_deref(),
        Some("callers-own")
    );
    // An operator-exported token outranks the app.
    std::env::set_var("GH_TOKEN", "operator-token");
    let mut operator = Command::new("gh");
    assert!(!inject_with(&mut operator, Some("app-token")));
    assert!(operator
        .get_envs()
        .all(|(k, _)| k != OsStr::new("GH_TOKEN")));
    std::env::remove_var("GH_TOKEN");
    // The kill switch leaves the child untouched.
    std::env::set_var("FNO_GITHUB_APP", "0");
    let mut killed = Command::new("gh");
    assert!(!inject_with(&mut killed, Some("app-token")));
    std::env::remove_var("FNO_GITHUB_APP");
    assert!(killed.get_envs().all(|(k, _)| k != OsStr::new("GH_TOKEN")));
    // No app token means no change, which is today's behavior.
    let mut plain = Command::new("gh");
    assert!(!inject_with(&mut plain, None));
    assert!(plain.get_envs().all(|(k, _)| k != OsStr::new("GH_TOKEN")));
}

/// A placed token rides reads only: a write or identity command keeps the
/// caller's own token even when the installation sees the repo, and an
/// `api` read whose endpoint names no repo never resolves the cwd (a
/// user-scoped endpoint would 403 on the installation token).
#[test]
fn reads_carry_the_token_and_identity_commands_do_not() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    std::env::remove_var("GH_TOKEN");
    std::env::remove_var("GITHUB_TOKEN");
    std::env::remove_var("FNO_GITHUB_APP");
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&[
        "remote",
        "add",
        "origin",
        "https://github.com/fnodotdev/fno.git",
    ]);
    let (cfg, _cache) = temp_cfg(dir.path());
    let visible = InstallAuth {
        token: "ghs_visible".to_string(),
        repos: vec!["fnodotdev/fno".to_string()],
    };
    let resolve_visible = move |_cfg: &AppConfig, owner: &str| -> Option<InstallAuth> {
        assert_eq!(owner, "fnodotdev");
        Some(clone_auth(&visible))
    };
    let mut read = Command::new("gh");
    read.args(["pr", "view", "377"]);
    read.current_dir(dir.path());
    assert_eq!(
        decision_with(&cfg, &read, resolve_visible, false).as_deref(),
        Some("ghs_visible")
    );
    let mut create = Command::new("gh");
    create.args(["pr", "create", "--title", "t"]);
    create.current_dir(dir.path());
    assert_eq!(
        decision_with(
            &cfg,
            &create,
            |_: &AppConfig, _: &str| -> Option<InstallAuth> { panic!("a write must not resolve") },
            false
        ),
        None
    );
    let mut user_scope = Command::new("gh");
    user_scope.args(["api", "/user"]);
    user_scope.current_dir(dir.path());
    assert_eq!(
        decision_with(
            &cfg,
            &user_scope,
            |_: &AppConfig, _: &str| -> Option<InstallAuth> {
                panic!("an api read scopes by argv only")
            },
            false
        ),
        None
    );
}

#[test]
fn read_argv_classifies_read_shapes() {
    let argv = |words: &[&str]| -> Vec<String> { words.iter().map(|s| s.to_string()).collect() };
    for cmd in [
        argv(&["api", "repos/o/r/pulls"]),
        argv(&["api", "-X", "GET", "repos/o/r/pulls"]),
        argv(&["pr", "view", "5"]),
        argv(&["pr", "checks", "5"]),
        argv(&["run", "view", "3", "--log-failed"]),
        argv(&["issue", "list"]),
        argv(&["repo", "view"]),
        argv(&["-R", "o/r", "pr", "view", "5"]),
    ] {
        assert!(read_argv(&cmd), "{cmd:?}");
    }
    for cmd in [
        argv(&["pr", "create", "--title", "t"]),
        argv(&["pr", "merge", "5"]),
        argv(&["pr", "comment", "5", "-b", "x"]),
        argv(&["api", "graphql", "-f", "query=q"]),
        argv(&["api", "-X", "DELETE", "repos/o/r/x"]),
        argv(&["api", "-f", "k=v", "repos/o/r/x"]),
        argv(&["auth", "login"]),
        argv(&["run", "rerun", "3"]),
    ] {
        assert!(!read_argv(&cmd), "{cmd:?}");
    }
}

/// The rate-limit route retry fires on the refusal wording alone; the
/// forced placement mode overrides an exported operator token so the
/// app bucket answers when the user bucket was refused, and the kill
/// switch still wins even in forced mode.
#[test]
fn the_rate_limit_route_swaps_auth_and_forced_mode_overrides_the_operator_token() {
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    assert!(rate_limit_retry(
        false,
        true,
        "API rate limit exceeded (HTTP 403)"
    ));
    assert!(rate_limit_retry(
        true,
        true,
        "API rate limit exceeded (HTTP 403)"
    ));
    assert!(!rate_limit_retry(true, true, "HTTP 404"));
    assert!(!rate_limit_retry(true, false, "rate limit"));
    let dir = std::env::temp_dir().join("fno-github-app-test-forced");
    std::fs::create_dir_all(&dir).unwrap();
    let (cfg, _cache) = temp_cfg(&dir);
    std::env::set_var("GH_TOKEN", "operator-token");
    let mut cmd = Command::new("gh");
    cmd.args(["api", "repos/o/r"]);
    let resolve = |_: &AppConfig, owner: &str| -> Option<InstallAuth> {
        assert_eq!(owner, "o");
        Some(InstallAuth {
            token: "app-token".to_string(),
            repos: vec!["o/r".to_string()],
        })
    };
    assert_eq!(
        decision_with(&cfg, &cmd, resolve, true),
        Some("app-token".to_string()),
        "forced mode overrides the exported operator token"
    );
    assert_eq!(
        decision_with(&cfg, &cmd, resolve, false),
        None,
        "the default mode keeps the operator precedence"
    );
    std::env::remove_var("GH_TOKEN");
    std::env::set_var("FNO_GITHUB_APP", "0");
    assert_eq!(
        decision_with(&cfg, &cmd, resolve, true),
        None,
        "the kill switch wins even forced"
    );
    std::env::remove_var("FNO_GITHUB_APP");
}

#[test]
fn token_path_is_chosen_when_the_key_exists_without_a_live_call() {
    let dir = std::env::temp_dir().join("fno-github-app-test-mint");
    std::fs::create_dir_all(&dir).unwrap();
    let (cfg, cache) = temp_cfg(&dir);
    // The cache starts as a pre-scoping row (token and expiry, no repo
    // list), so the single mint below proves both contracts at once: the
    // token path runs without a live POST, and a listless row re-mints
    // so scope and token land together.
    let now = 1_700_000_000_000i64;
    write_token_cache(&cache, "ghs_legacy", now / 1000, &[]);
    let raw = std::fs::read_to_string(&cache).unwrap();
    let mut v: Value = serde_json::from_str(&raw).unwrap();
    v.as_object_mut().unwrap().remove("repos");
    std::fs::write(&cache, v.to_string()).unwrap();
    let posts = Mutex::new(0usize);
    let seen_jwt = Mutex::new(String::new());
    let token = auth_from(
        &cfg,
        "2222222",
        &cache,
        1_700_000_000_000,
        |cfg, id, _now| {
            *posts.lock().unwrap() += 1;
            assert_eq!(id, "2222222");
            let jwt = sign_jwt(&read_key_der(&cfg.key_path).unwrap(), &cfg.app_id, _now)
                .expect("test sign");
            *seen_jwt.lock().unwrap() = jwt.clone();
            assert_eq!(jwt.split('.').count(), 3);
            Some((
                serde_json::json!({"token": "ghs_testtoken", "expires_at": "irrelevant"})
                    .to_string(),
                vec!["fnodotdev/fno".to_string()],
            ))
        },
    );
    assert_eq!(
        token.as_ref().map(|a| a.token.as_str()),
        Some("ghs_testtoken")
    );
    assert_eq!(
        token.as_ref().map(|a| a.repos.as_slice()),
        Some(["fnodotdev/fno".to_string()].as_slice())
    );
    assert_eq!(*posts.lock().unwrap(), 1, "one mint, no live POST");
    assert!(*seen_jwt.lock().unwrap() != "", "the mint carried a JWT");
    let mode = std::fs::metadata(&cache).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "cache file is 0600");
}

#[test]
fn cache_answers_until_five_minutes_before_expiry_then_re_mints() {
    let dir = std::env::temp_dir().join("fno-github-app-test-cache");
    std::fs::create_dir_all(&dir).unwrap();
    let (cfg, cache) = temp_cfg(&dir);
    let posts = Mutex::new(0usize);
    let mint = |_cfg: &AppConfig, _id: &str, _now: i64| -> Option<(String, Vec<String>)> {
        *posts.lock().unwrap() += 1;
        Some((
            serde_json::json!({"token": "ghs_cached"}).to_string(),
            vec!["fnodotdev/fno".to_string()],
        ))
    };
    let now = 1_700_000_000_000;
    let first = auth_from(&cfg, "2222222", &cache, now, mint);
    assert_eq!(first.as_ref().map(|a| a.token.as_str()), Some("ghs_cached"));
    // 50 minutes in: still inside the slop window, served from cache.
    let second = auth_from(&cfg, "2222222", &cache, now + 50 * 60 * 1000, mint);
    assert_eq!(
        second.as_ref().map(|a| a.token.as_str()),
        Some("ghs_cached")
    );
    assert_eq!(*posts.lock().unwrap(), 1, "cache served the second read");
    // 56 minutes in: inside the 5-minute slop, so the token re-mints.
    let third = auth_from(&cfg, "2222222", &cache, now + 56 * 60 * 1000, mint);
    assert_eq!(third.as_ref().map(|a| a.token.as_str()), Some("ghs_cached"));
    assert_eq!(*posts.lock().unwrap(), 2, "expired cache re-minted");
}

#[test]
fn unconfigured_or_keyless_falls_back_without_writing_cache() {
    let dir = std::env::temp_dir().join("fno-github-app-test-fallback");
    std::fs::create_dir_all(&dir).unwrap();
    let cache = dir.join("token-cache.json");
    let missing = AppConfig {
        app_id: "1".to_string(),
        key_path: dir.join("absent.pem"),
        installation_pin: None,
        repo: None,
    };
    let failed = auth_from(&missing, "2", &cache, 0, |cfg, _id, _now| {
        // The production mint reads the key before any POST; the seam
        // mirrors that order so the missing-key refusal proves no POST.
        match read_key_der(&cfg.key_path) {
            Ok(_) => panic!("absent key must not read"),
            Err(_) => None,
        }
    });
    assert!(failed.is_none());
    assert!(!cache.exists(), "no cache row without a mint");
}

#[test]
fn the_installations_cache_lifecycle_serves_fresh_stale_and_fetch_failure() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("installs.json");
    let now = 1_700_000_000_000i64;
    write_installs_cache(
        &path,
        &[InstallRef {
            id: "1".to_string(),
            login: "FnodotDev".to_string(),
        }],
        now,
    );
    // Fresh: served from cache, no fetch, owner match is case-blind.
    let refs = installations_from(&path, now + 60_000, |_| {
        panic!("fresh cache must not fetch")
    });
    assert_eq!(
        installation_for_owner(&refs, "fnodotdev").as_deref(),
        Some("1")
    );
    assert_eq!(installation_for_owner(&refs, "nobody"), None);
    // Stale: refetched once and rewritten.
    let stale_at = now + (INSTALLS_TTL_S + 60) * 1000;
    let fetched = Mutex::new(0usize);
    let refs = installations_from(&path, stale_at, |_| {
        *fetched.lock().unwrap() += 1;
        Some(vec![InstallRef {
            id: "9".to_string(),
            login: "bllshttng".to_string(),
        }])
    });
    assert_eq!(*fetched.lock().unwrap(), 1, "stale list refetched");
    assert_eq!(
        installation_for_owner(&refs, "bllshttng").as_deref(),
        Some("9")
    );
    // A failing fetch past freshness serves the stale list; with no
    // cache row at all it serves an empty answer.
    let refs = installations_from(&path, stale_at, |_| None);
    assert_eq!(
        installation_for_owner(&refs, "bllshttng").as_deref(),
        Some("9"),
        "stale list survives a fetch failure"
    );
    let empty = installations_from(&dir.path().join("absent.json"), now, |_| None);
    assert!(empty.is_empty());
}

#[test]
fn the_retry_fires_only_for_a_404_under_the_app_token() {
    assert!(names_missing_visibility("gh: Not Found (HTTP 404)"));
    assert!(names_missing_visibility(
        "GraphQL: Could not resolve to a PullRequest object for the specified input."
    ));
    assert!(names_missing_visibility(
        "GraphQL: Could not resolve to a Repository within the 'bllshttng' organization."
    ));
    assert!(!names_missing_visibility("HTTP 403: rate limit exceeded"));
    assert!(should_retry_without_app(
        true,
        true,
        "gh: Not Found (HTTP 404)"
    ));
    assert!(
        !should_retry_without_app(false, true, "gh: Not Found (HTTP 404)"),
        "a user-token read never retries"
    );
    assert!(
        !should_retry_without_app(true, false, "gh: Not Found (HTTP 404)"),
        "a green read never retries"
    );
    assert!(
        !should_retry_without_app(true, true, "HTTP 429"),
        "rate limits are not missing visibility"
    );
}

#[test]
fn a_held_app_channel_routes_the_placement_away_and_an_open_one_does_not() {
    // The App-to-user fallback: under a live hold keyed "app", the injector
    // skips the installation token so the read rides the user token.
    // A user-keyed hold, an expired hold, and an unconfigured ledger
    // leave the placement untouched.
    let _guard = env_lock().lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    std::env::set_var("FNO_STATE_DIR", tmp.path().as_os_str());
    std::env::set_var("FNO_GH_BUDGET_TEST_ARMED", "1");
    let ledger = tmp.path().join("locks/github-request-budget.json");
    std::fs::create_dir_all(ledger.parent().unwrap()).unwrap();
    let now = crate::gh_budget::now_ms();
    let stage = |channel: &str, until_ms: i64| {
        std::fs::write(
                &ledger,
                format!(
                    r#"{{"stamps":[],"backoff_until_ms":{until_ms},"backoff_step":0,"refusal_kind":"secondary","refusal_channel":"{channel}","last_refusal_ms":{},"last_half_open_ms":{}}}"#,
                    now - 1_000,
                    now
                ),
            )
            .unwrap();
    };

    stage("app", now + 60_000);
    assert_eq!(
        route_around_app_hold(Some("ghs_token".to_string())),
        None,
        "a held App channel routes the placement to the user token"
    );
    assert_eq!(
        route_around_app_hold(None),
        None,
        "a non-read argv passes through unchanged"
    );

    stage("user", now + 60_000);
    assert_eq!(
        route_around_app_hold(Some("ghs_token".to_string())).as_deref(),
        Some("ghs_token"),
        "a user-keyed hold leaves the App placement alone"
    );

    stage("app", now - 1_000);
    assert_eq!(
        route_around_app_hold(Some("ghs_token".to_string())).as_deref(),
        Some("ghs_token"),
        "an expired hold leaves the App placement alone"
    );

    std::fs::remove_file(&ledger).unwrap();
    assert_eq!(
        route_around_app_hold(Some("ghs_token".to_string())).as_deref(),
        Some("ghs_token"),
        "an absent ledger leaves the App placement alone"
    );
    std::env::remove_var("FNO_STATE_DIR");
    std::env::remove_var("FNO_GH_BUDGET_TEST_ARMED");
}

#[test]
fn a_resolve_budget_caps_each_call_and_refuses_one_past_the_deadline() {
    assert_eq!(
        ResolveBudget::max_time("GET api.github.com/app/installations"),
        Ok(MINT_TIMEOUT_SECS),
        "no resolve in flight keeps the per-call bound"
    );
    {
        let _budget = ResolveBudget::start(RESOLVE_BUDGET_SECS);
        let t = ResolveBudget::max_time("POST x").unwrap();
        assert!(
            (1..=RESOLVE_BUDGET_SECS).contains(&t),
            "capped to the budget: {t}"
        );
    }
    assert_eq!(ResolveBudget::max_time("POST x"), Ok(MINT_TIMEOUT_SECS));
    let _spent = ResolveBudget::start(0);
    let err = ResolveBudget::max_time("POST api.github.com/app/installations/9/access_tokens")
        .unwrap_err();
    assert!(
        err.contains("access_tokens") && err.contains("budget"),
        "{err}"
    );
}
