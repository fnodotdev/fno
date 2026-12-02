use super::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

#[derive(Clone)]
struct MockExternal {
    keychain: HashMap<String, Option<String>>,
    // Blobs the mocked logins leave behind, served before the static map.
    post_login: Arc<Mutex<HashMap<String, String>>>,
    login_result: Arc<Mutex<Option<Result<(), ExternalFailure>>>>,
    logins: Arc<Mutex<Vec<(Option<PathBuf>, Option<String>)>>>,
    profiles: HashMap<String, Result<Principal, ExternalFailure>>,
    refresh: Arc<Mutex<Option<Result<Value, ExternalFailure>>>>,
    live: Vec<LiveClaude>,
    // Runs inside the fake browser login, so a test can probe the world
    // exactly where the real login waits on the operator.
    on_login: Arc<Mutex<Option<Box<dyn Fn() + Send>>>>,
    // After this many keychain reads the served map swaps to `swap_to`:
    // the stand-in for a concurrent switch landing mid-login.
    swap_after_reads: Arc<Mutex<Option<usize>>>,
    swap_to: Arc<Mutex<HashMap<String, String>>>,
}

impl Default for MockExternal {
    fn default() -> Self {
        MockExternal {
            keychain: HashMap::new(),
            post_login: Arc::new(Mutex::new(HashMap::new())),
            login_result: Arc::new(Mutex::new(None)),
            logins: Arc::new(Mutex::new(Vec::new())),
            profiles: HashMap::new(),
            refresh: Arc::new(Mutex::new(None)),
            live: Vec::new(),
            on_login: Arc::new(Mutex::new(None)),
            swap_after_reads: Arc::new(Mutex::new(None)),
            swap_to: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl External for MockExternal {
    fn keychain(&self, service: &str) -> Result<Option<String>, ExternalFailure> {
        {
            let mut left = self.swap_after_reads.lock().unwrap();
            if let Some(n) = left.as_mut() {
                if *n == 1 {
                    *self.post_login.lock().unwrap() = self.swap_to.lock().unwrap().clone();
                    *left = None;
                } else {
                    *n -= 1;
                }
            }
        }
        if let Some(blob) = self.post_login.lock().unwrap().get(service).cloned() {
            return Ok(Some(blob));
        }
        Ok(self.keychain.get(service).cloned().flatten())
    }

    fn profile(&self, bearer: &str) -> Result<Principal, ExternalFailure> {
        self.profiles
            .get(bearer)
            .cloned()
            .unwrap_or(Err(ExternalFailure::Unavailable))
    }

    fn refresh(&self, _refresh_token: &str) -> Result<Value, ExternalFailure> {
        self.refresh
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(Err(ExternalFailure::Unavailable))
    }

    fn live_claude(&self) -> Vec<LiveClaude> {
        self.live.clone()
    }

    fn login(&self, config_dir: Option<&Path>, email: Option<&str>) -> Result<(), ExternalFailure> {
        self.logins
            .lock()
            .unwrap()
            .push((config_dir.map(PathBuf::from), email.map(str::to_string)));
        let hook = self.on_login.lock().unwrap().take();
        if let Some(hook) = hook.as_ref() {
            hook();
        }
        *self.on_login.lock().unwrap() = hook;
        self.login_result
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(Err(ExternalFailure::Unavailable))
    }
}

fn principal(account: &str, organization: &str) -> Principal {
    Principal {
        account_uuid: account.to_string(),
        organization_uuid: organization.to_string(),
        email: None,
    }
}

fn blob(access: &str, refresh: &str, expires_at: i64) -> String {
    json!({
        "unknown": "preserved",
        "claudeAiOauth": {
            "accessToken": access,
            "refreshToken": refresh,
            "expiresAt": expires_at
        }
    })
    .to_string()
}

fn record(store: &Path, id: &str, who: &Principal, credential: &str) {
    let dir = store.join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("meta.json"),
        json!({
            "harness": "claude",
            "principal": {
                "account_uuid": who.account_uuid,
                "organization_uuid": who.organization_uuid
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(dir.join("blob"), credential).unwrap();
}

fn options(store: &Path, slot_dir: &Path, id: Option<&str>) -> Options {
    Options {
        store: store.to_path_buf(),
        slot_dir: slot_dir.to_path_buf(),
        config_dir: slot_dir.to_path_buf(),
        id: id.map(str::to_string),
        json: true,
        lock_held: true,
    }
}

#[test]
fn sync_still_refuses_two_blobs_of_different_accounts() {
    let temp = TempDir::new().unwrap();
    let slot = temp.path().join("slot");
    let mut external = MockExternal::default();
    external.keychain.insert(
        scoped_service(&slot).unwrap(),
        Some(blob("b", "b-refresh", now_ms() + 60_000)),
    );
    external.keychain.insert(
        "Claude Code-credentials".to_string(),
        Some(blob("a", "a-refresh", now_ms() + 60_000)),
    );
    external
        .profiles
        .insert("b".to_string(), Ok(principal("acct-b", "org-b")));
    external
        .profiles
        .insert("a".to_string(), Ok(principal("acct-a", "org-a")));

    let (code, receipt) = execute("sync", &options(temp.path(), &slot, None), &external);
    assert_eq!(code, 4);
    assert_eq!(
        receipt.verdict,
        "ambiguous-slot: scoped-keychain and keychain disagree"
    );
}

#[test]
fn refresh_refuses_when_the_record_owns_the_live_slot() {
    let temp = TempDir::new().unwrap();
    let slot = temp.path().join("slot");
    let who = principal("acct-live", "org-live");
    record(
        temp.path(),
        "live",
        &who,
        &blob("stored", "refresh", now_ms() - 1),
    );
    let mut external = MockExternal::default();
    external.keychain.insert(
        scoped_service(&slot).unwrap(),
        Some(blob("live-access", "refresh", now_ms())),
    );
    external.profiles.insert("live-access".to_string(), Ok(who));

    let (code, receipt) = execute(
        "refresh",
        &options(temp.path(), &slot, Some("live")),
        &external,
    );
    assert_eq!(code, 4);
    assert_eq!(receipt.verdict, "live-owner");

    // An idle record refreshes while the fleet runs: the slot proves another
    // account, so neither a pinned nor an unreadable live process owns it.
    {
        let temp = TempDir::new().unwrap();
        let slot = temp.path().join("slot");
        let idle = principal("acct-idle", "org-idle");
        record(
            temp.path(),
            "idle",
            &idle,
            &blob("stored", "refresh", now_ms() - 1),
        );
        let mut external = MockExternal::default();
        external.keychain.insert(
            scoped_service(&slot).unwrap(),
            Some(blob("other-access", "refresh", now_ms())),
        );
        external.profiles.insert(
            "other-access".to_string(),
            Ok(principal("acct-other", "org-other")),
        );
        external.live.push(LiveClaude {
            config_dir: Some(slot.clone()),
        });
        external.live.push(LiveClaude { config_dir: None });
        *external.refresh.lock().unwrap() = Some(Ok(serde_json::json!({
            "access_token": "new-access",
            "refresh_token": "new-refresh",
            "expires_in": 28800
        })));

        let (code, receipt) = execute(
            "refresh",
            &options(temp.path(), &slot, Some("idle")),
            &external,
        );
        assert_eq!((code, receipt.verdict.as_str()), (0, "refreshed"));
    }

    // An unprovable slot with a live process pinning the config dir refuses.
    {
        let temp = TempDir::new().unwrap();
        let slot = temp.path().join("slot");
        let who = principal("acct-process", "org-process");
        record(
            temp.path(),
            "process",
            &who,
            &blob("stored", "refresh", now_ms() - 1),
        );
        let mut external = MockExternal::default();
        external.live.push(LiveClaude {
            config_dir: Some(slot.clone()),
        });

        let (code, receipt) = execute(
            "refresh",
            &options(temp.path(), &slot, Some("process")),
            &external,
        );
        assert_eq!(code, 4);
        assert_eq!(receipt.verdict, "live-owner");
    }
}

#[test]
fn login_scenarios_cover_the_happy_wrong_account_and_abort_paths() {
    // Happy path: two proven logins write the store and the stamp.
    {
        let temp = TempDir::new().unwrap();
        let slot = temp.path().join("slot");
        let who = Principal {
            account_uuid: "acct-makers".to_string(),
            organization_uuid: "org-makers".to_string(),
            email: Some("jn@makersof.xyz".to_string()),
        };
        record(
            temp.path(),
            "makers",
            &who,
            &blob("dead", "dead-refresh", now_ms() - 1),
        );
        fs::write(
            temp.path().join("makers/meta.json"),
            json!({
                "harness": "claude",
                "account_id": "makers",
                "kind": "keychain",
                "principal": {
                    "account_uuid": who.account_uuid,
                    "organization_uuid": who.organization_uuid,
                    "email": "jn@makersof.xyz"
                }
            })
            .to_string(),
        )
        .unwrap();
        let unscoped = blob("m1", "m1-refresh", now_ms() + 1_000);
        let scoped = blob("m2", "m2-refresh", now_ms() + 2_000);
        let mut external = MockExternal::default();
        let mut post = external.post_login.lock().unwrap();
        post.insert("Claude Code-credentials".to_string(), unscoped);
        post.insert(scoped_service(&slot).unwrap(), scoped.clone());
        drop(post);
        external.profiles.insert("m1".to_string(), Ok(who.clone()));
        external.profiles.insert("m2".to_string(), Ok(who.clone()));
        *external.login_result.lock().unwrap() = Some(Ok(()));

        let (code, receipt) = execute(
            "login",
            &options(temp.path(), &slot, Some("makers")),
            &external,
        );
        assert_eq!(code, 0);
        assert_eq!(receipt.verdict, "logged-in");
        assert_eq!(receipt.record.as_deref(), Some("makers"));
        let logins = external.logins.lock().unwrap().clone();
        assert_eq!(logins.len(), 2);
        assert_eq!(logins[0], (None, Some("jn@makersof.xyz".to_string())));
        assert_eq!(
            logins[1],
            (Some(slot.clone()), Some("jn@makersof.xyz".to_string()))
        );
        assert_eq!(
            fs::read_to_string(temp.path().join("makers/blob")).unwrap(),
            scoped
        );
        let meta: Value = serde_json::from_str(
            &fs::read_to_string(temp.path().join("makers/meta.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(meta["account_id"], "makers");
        assert_eq!(meta["kind"], "keychain");
        assert_eq!(meta["principal"]["email"], "jn@makersof.xyz");
        assert_eq!(
            fs::read_to_string(temp.path().join(".active-claude")).unwrap(),
            "makers"
        );
    }
    // Wrong account: the second login never runs, the store is unchanged.
    {
        let temp = TempDir::new().unwrap();
        let slot = temp.path().join("slot");
        let who = principal("acct-makers", "org-makers");
        let original = blob("dead", "dead-refresh", now_ms() - 1);
        record(temp.path(), "makers", &who, &original);
        let wrong = Principal {
            account_uuid: "acct-jason".to_string(),
            organization_uuid: "org-jason".to_string(),
            email: Some("jason@readyrule.com".to_string()),
        };
        let mut external = MockExternal::default();
        // A minute out: login's step-1 sync sees this blob (post_login
        // serves the unscoped item), and an expiry stamped at now_ms()
        // reads as expired to the partition's <= now_ms() check, which
        // would refuse the slot before the wrong-account path runs.
        external.post_login.lock().unwrap().insert(
            "Claude Code-credentials".to_string(),
            blob("w1", "w1-refresh", now_ms() + 60_000),
        );
        external.profiles.insert("w1".to_string(), Ok(wrong));
        *external.login_result.lock().unwrap() = Some(Ok(()));

        let (code, receipt) = execute(
            "login",
            &options(temp.path(), &slot, Some("makers")),
            &external,
        );
        assert_eq!(code, 4);
        assert!(receipt.verdict.starts_with("wrong-account"));
        assert!(receipt.verdict.contains("jason@readyrule.com"));
        assert_eq!(external.logins.lock().unwrap().len(), 1);
        assert_eq!(
            fs::read_to_string(temp.path().join("makers/blob")).unwrap(),
            original
        );
        assert!(!temp.path().join(".active-claude").exists());
    }
    // Abort: a failed first login touches nothing.
    {
        let temp = TempDir::new().unwrap();
        let slot = temp.path().join("slot");
        let who = principal("acct-makers", "org-makers");
        let original = blob("dead", "dead-refresh", now_ms() - 1);
        record(temp.path(), "makers", &who, &original);
        let external = MockExternal::default();
        *external.login_result.lock().unwrap() = Some(Err(ExternalFailure::Unavailable));

        let (code, receipt) = execute(
            "login",
            &options(temp.path(), &slot, Some("makers")),
            &external,
        );
        assert_eq!(code, 1);
        assert!(receipt.verdict.starts_with("login-aborted"));
        assert!(receipt.verdict.contains("finished: none"));
        assert_eq!(external.logins.lock().unwrap().len(), 1);
        assert_eq!(
            fs::read_to_string(temp.path().join("makers/blob")).unwrap(),
            original
        );
        assert!(!temp.path().join(".active-claude").exists());
    }
}
#[test]
fn login_holds_no_switch_mutex_across_the_browser_wait() {
    // The browser login waits on the operator for minutes. During exactly
    // that wait a later switch must be able to take the mutex, so the
    // hook - running inside the fake browser login - takes it.
    let temp = TempDir::new().unwrap();
    let slot = temp.path().join("slot");
    let who = principal("acct-makers", "org-makers");
    record(
        temp.path(),
        "makers",
        &who,
        &blob("dead", "dead-refresh", now_ms() - 1),
    );
    let unscoped = blob("m1", "m1-refresh", now_ms() + 1_000);
    let scoped = blob("m2", "m2-refresh", now_ms() + 2_000);
    let mut external = MockExternal::default();
    external
        .post_login
        .lock()
        .unwrap()
        .insert("Claude Code-credentials".to_string(), unscoped);
    external
        .post_login
        .lock()
        .unwrap()
        .insert(scoped_service(&slot).unwrap(), scoped.clone());
    external.profiles.insert("m1".to_string(), Ok(who.clone()));
    external.profiles.insert("m2".to_string(), Ok(who));
    *external.login_result.lock().unwrap() = Some(Ok(()));
    let lock_path = temp.path().join(".switch.lock");
    let observed = Arc::new(AtomicBool::new(false));
    let observed_in_login = observed.clone();
    let hook_path = lock_path.clone();
    *external.on_login.lock().unwrap() = Some(Box::new(move || {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(&hook_path)
            .unwrap();
        assert!(
            file.try_lock().is_ok(),
            "the browser login wait held the switch mutex"
        );
        drop(file);
        observed_in_login.store(true, Ordering::SeqCst);
    }));
    let mut opts = options(temp.path(), &slot, Some("makers"));
    opts.lock_held = false;
    let (code, receipt) = run_with_options("login", opts, &external);
    assert_eq!(code, 0, "verdict {}", receipt.verdict);
    assert_eq!(receipt.verdict, "logged-in");
    assert!(
        observed.load(Ordering::SeqCst),
        "the in-login hook never ran"
    );
}
#[test]
fn a_slot_that_moved_during_the_login_wait_is_not_stamped_over() {
    // The login wait is unlocked, so a concurrent switch can land in it.
    // The final store write re-reads both services under the mutex and
    // refuses to stamp `makers` over what the switch put there.
    let temp = TempDir::new().unwrap();
    let slot = temp.path().join("slot");
    let who = principal("acct-makers", "org-makers");
    let original = blob("dead", "dead-refresh", now_ms() - 1);
    record(temp.path(), "makers", &who, &original);
    let unscoped = blob("m1", "m1-refresh", now_ms() + 1_000);
    let scoped = blob("m2", "m2-refresh", now_ms() + 2_000);
    let mut external = MockExternal::default();
    external
        .post_login
        .lock()
        .unwrap()
        .insert("Claude Code-credentials".to_string(), unscoped);
    external
        .post_login
        .lock()
        .unwrap()
        .insert(scoped_service(&slot).unwrap(), scoped.clone());
    external.profiles.insert("m1".to_string(), Ok(who.clone()));
    external.profiles.insert("m2".to_string(), Ok(who));
    *external.login_result.lock().unwrap() = Some(Ok(()));
    let other = blob("x1", "x1-refresh", now_ms() + 9_000);
    let mut swap_to = HashMap::new();
    swap_to.insert("Claude Code-credentials".to_string(), other.clone());
    swap_to.insert(scoped_service(&slot).unwrap(), other);
    *external.swap_to.lock().unwrap() = swap_to;
    // Reads 1-2 are the pre-login sync, 3-4 the post-login proofs; the
    // 5th is the final write's own re-read, which sees the swapped map.
    *external.swap_after_reads.lock().unwrap() = Some(5);
    let mut opts = options(temp.path(), &slot, Some("makers"));
    opts.lock_held = false;
    let (code, receipt) = run_with_options("login", opts, &external);
    assert_eq!(code, 1);
    assert!(
        receipt.verdict.starts_with("superseded"),
        "verdict {}",
        receipt.verdict
    );
    assert!(!temp.path().join(".active-claude").exists());
    // The record's blob cannot witness the refusal: the phase-A sync
    // already re-saved the slot's newest blob into it. The stamp is the
    // contract - the moved slot carries no active stamp for `makers`.
}

#[test]
fn quarantine_moves_the_stale_slot_file_aside_and_keeps_it() {
    let temp = TempDir::new().unwrap();
    fs::write(temp.path().join(FILE_SOURCE), "stale").unwrap();
    quarantine_slot_file(temp.path());
    assert!(!temp.path().join(FILE_SOURCE).exists());
    assert_eq!(
        fs::read_to_string(temp.path().join(".credentials.json.superseded")).unwrap(),
        "stale"
    );
    quarantine_slot_file(temp.path());
}
