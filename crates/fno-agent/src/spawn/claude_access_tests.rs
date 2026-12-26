use super::*;
use crate::claims::EnvVarGuard;

const SESSION: &str = "9a1b2c3d-eeee-ffff-0000-111122223333";

/// A state root and a projects folder of one test.
struct Stage {
    root: tempfile::TempDir,
    projects: Vec<PathBuf>,
    _state: [EnvVarGuard; 2],
    _env: std::sync::MutexGuard<'static, ()>,
}

impl Stage {
    fn new() -> Self {
        let env = crate::claims::test_env_lock()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| root.path().join(name).to_string_lossy().into_owned();
        let state = [
            EnvVarGuard::set("FNO_STATE_DIR", &at("state")),
            EnvVarGuard::set("FNO_ROUTE_SETTINGS_DIR", &at("routes")),
        ];
        std::fs::create_dir_all(at("routes")).unwrap();
        Self {
            projects: vec![root.path().join("projects")],
            root,
            _state: state,
            _env: env,
        }
    }

    fn write(&self, name: &str, text: &str) -> String {
        let file = self.root.path().join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        file.to_string_lossy().into_owned()
    }

    fn transcript(&self, project: &str, lines: &[serde_json::Value]) -> String {
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        self.write(&format!("projects/{project}/{SESSION}.jsonl"), &text)
    }

    fn start<'a>(&'a self, job: Option<&'a [String]>, route: Option<&'a str>) -> Start<'a> {
        Start {
            session: SESSION,
            projects: &self.projects,
            job,
            route,
        }
    }
}

fn ran_on(mode: &str) -> serde_json::Value {
    json!({"type": "user", "permissionMode": mode})
}

/// The first start records its mode. Later the record stands for the start: it
/// carries a session whose transcript names no mode, and it does not carry a
/// raise that no start names. A start by hand leaves a saved launch that names
/// the raise, and the next start of that launch records it. A record that cannot
/// be read starts nothing.
#[test]
fn a_record_stands_for_the_start_of_a_session() {
    let stage = Stage::new();
    let subagent = json!({"permissionMode": BYPASS, "isSidechain": true});
    let quoted = json!({"message": "\"permissionMode\":\"bypassPermissions\""});
    stage.transcript("p", &[ran_on("auto"), subagent, quoted]);
    let first = stage.start(None, None).settle().unwrap();
    assert_eq!((first.mode(), first.basis), ("auto", Basis::Transcript));
    first.keep(SESSION);

    stage.transcript("p", &[json!({"type": "user"})]);
    let silent = stage.start(None, None).settle().unwrap();
    assert_eq!((silent.mode(), silent.basis), ("auto", Basis::Record));
    assert_eq!(silent.last, None);

    stage.transcript("p", &[ran_on(BYPASS)]);
    let raised = stage.start(None, None).settle().unwrap_err().to_string();
    assert!(raised.contains(UNKNOWN), "{raised}");

    let by_hand = ["--permission-mode".to_string(), BYPASS.to_string()];
    let job = stage.start(Some(&by_hand), None);
    let settled = job.settle().unwrap();
    assert_eq!((settled.mode(), settled.basis), (BYPASS, Basis::Job));
    job.replayed().unwrap().keep(SESSION);
    assert!(!job.replayed().unwrap().fresh, "it is on record once");
    let without_job = stage.start(None, None).settle().unwrap();
    assert_eq!(
        (without_job.mode(), without_job.basis),
        (BYPASS, Basis::Record)
    );

    stage.write("state/trust/trust.db", "not a store");
    let unread = stage.start(None, None).settle().unwrap_err().to_string();
    assert!(
        !unread.contains(UNKNOWN),
        "a short lock asks nobody: {unread}"
    );
}

/// A start goes on with the settings file of the saved launch while that file
/// carries the route, and with settings given as JSON. A file that only the row
/// names has to be fno's own. Without a file that is gone nothing starts.
#[test]
fn a_start_takes_its_settings_file_from_the_saved_launch() {
    let stage = Stage::new();
    stage.transcript("p", &[ran_on("auto")]);
    let env = |name: &str, provider: &str| {
        let env = json!({"FNO_WORKER_NAME": name, "FNO_ROUTE_PROVIDER": provider});
        json!({ "env": env }).to_string()
    };
    let route = stage.write("routes/zai.json", &env("", "zai"));
    let worker = stage.write("routes/worker-a.json", &env("w", "zai"));
    let plain = stage.write("routes/worker-b.json", &env("w", ""));
    let elsewhere = stage.write("elsewhere/zai.json", &env("", "other"));
    let flags = |file: &str| vec!["--settings".to_string(), file.to_string()];
    let settings = |job: Option<&str>, route: Option<&str>| {
        let job = job.map(flags);
        let settled = stage.start(job.as_deref(), route).settle();
        settled.map(|settled| settled.settings().map(str::to_string))
    };
    let some = |file: &str| Ok(Some(file.to_string()));
    assert_eq!(settings(Some(&worker), Some(&route)), some(&worker));
    assert_eq!(settings(Some(&plain), Some(&route)), some(&route));
    assert_eq!(settings(None, Some(&route)), some(&route));
    assert_eq!(settings(Some(&plain), None), some(&plain));
    assert_eq!(settings(Some(&worker), None), Ok(None));
    assert_eq!(
        settings(Some(&elsewhere), Some(&elsewhere)),
        some(&elsewhere)
    );
    let inline = r#"{"permissions":{"deny":["WebFetch"]}}"#;
    assert_eq!(settings(Some(inline), None), some(inline));
    assert_eq!(settings(Some(&env("w", "zai")), None), Ok(None));
    let gone = stage.root.path().join("gone.json");
    let gone = gone.to_string_lossy();
    assert_eq!(settings(Some(&gone), Some(&route)), some(&route));
    for (job, route, named) in [
        (None, Some(elsewhere.as_str()), elsewhere.as_str()),
        (Some(&*gone), None, &*gone),
    ] {
        let refused = settings(job, route).unwrap_err().to_string();
        assert!(refused.contains(named), "{refused}");
    }
}

/// A session that moved has a transcript in each folder. The newest one names
/// where it comes back, also when its last turn ran in a folder below.
#[test]
fn a_session_comes_back_in_the_folder_of_its_newest_transcript() {
    let stage = Stage::new();
    let root = stage.root.path().canonicalize().unwrap();
    let project = |folder: &Path| crate::claude_ask::claude_cwd_slug(folder);
    let [old, new] = ["old", "new"].map(|name| root.join(name));
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(new.join("src")).unwrap();
    let file = stage.transcript(&project(&old), &[json!({ "cwd": old })]);
    let hour = std::time::Duration::from_secs(3600);
    let earlier = std::time::SystemTime::now() - hour;
    let open = std::fs::File::options().write(true).open(file).unwrap();
    open.set_modified(earlier).unwrap();
    assert_eq!(folder(&stage.projects, SESSION), Some(old));
    stage.transcript(&project(&new), &[json!({"cwd": new.join("src")})]);
    assert_eq!(folder(&stage.projects, SESSION), Some(new));
}

/// A question names an open node, and a lead often holds its nodes only in its
/// scope. With none open, or when the question is refused, the user gets a notice.
/// The question of a lead passes the door that files it.
#[test]
fn a_session_that_stays_down_is_always_told() {
    let stage = Stage::new();
    let row = |node: Option<&str>, scope: Option<&str>, level: Option<u32>| RegistryEntry {
        name: "down".into(),
        node: node.map(str::to_string),
        role_scope: scope.map(str::to_string),
        role_level: level,
        ..Default::default()
    };
    let open = |node: &str| ["x-1a2b", "x-3c4d"].contains(&node);
    for (node, scope, want) in [
        (Some("x-1a2b"), Some("x-3c4d"), Some("x-1a2b")),
        (
            Some("x-done"),
            Some("fno-web, x-done,x-3c4d"),
            Some("x-3c4d"),
        ),
        (None, Some("fno,x-done"), None),
        (None, None, None),
    ] {
        assert_eq!(card_node(&row(node, scope, None), open), want, "{scope:?}");
    }
    let mut questions = Vec::new();
    for (level, node, asks) in [
        (Some(1), Some("x-3c4d"), 1),
        (Some(1), None, 0),
        (None, None, 1),
    ] {
        let (mut asked, mut notices) = (0, Vec::new());
        let mut refuse = |argv: &[String], _: &str| {
            asked += 1;
            let file = crate::relaunch_flags::flag_value(argv, "--question-file");
            questions.push(std::fs::read_to_string(file.unwrap()).unwrap());
            (2, String::new(), "refused".to_string())
        };
        let mut notice = |key: &str, body: &str| {
            notices.push(format!("{key}: {body}"));
            true
        };
        let told = tell(
            &row(None, None, level),
            "why",
            node,
            &mut refuse,
            &mut notice,
        );
        assert!(told.is_ok(), "{told:?}");
        assert_eq!((asked, notices.len()), (asks, 1), "{level:?} {node:?}");
    }
    let root = stage.root.path();
    let ask = serde_json::from_value(json!({
        "question": questions.first(),
        "node": "x-3c4d",
        "session_id": "s1",
        "asker": "fno",
        "cwd": root,
        "storage_root": root,
        "index_path": root.join("questions.jsonl"),
    }));
    let home = crate::paths::AgentsHome::at(root.join("agents"));
    let filed = crate::question_intake::run_intake(&ask.unwrap(), &home);
    assert_eq!(filed.exit_code, 0, "{:?}", filed.lines);
}
