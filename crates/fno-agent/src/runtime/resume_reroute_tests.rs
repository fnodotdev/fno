use super::*;
use crate::claims::EnvVarGuard;
use serde_json::json;

const SID: &str = "77770021-2222-3333-4444-555555555555";
const SHORT: &str = "77770021";

/// A `claude` that keeps one job: it lists, stops, removes and launches it,
/// and logs each call. `fail` holds a word; a launch that carries it fails.
/// With `late` a launch starts the session and still reports a failure; with
/// `later` the session shows up only after the next listing. With `stuck` a
/// failed launch leaves a job that cannot be removed; with `blind` the listing
/// cannot be read either.
const CLAUDE: &str = r#"#!/bin/sh
S='@S@'; J="$HOME/.claude/jobs/77770021"
echo "$*" >> "$S/log"
case "$1" in
agents)
  if [ -f "$S/blind" ] && [ -f "$S/kept" ]; then exit 1; fi
  if [ -f "$S/soon" ]; then rm "$S/soon"; echo working > "$S/state"; echo '[]'; exit 0; fi
  [ -f "$S/state" ] || { echo '[]'; exit 0; }
  pid=null; [ "$(cat "$S/state")" = working ] && pid=4242
  printf '[{"id":"77770021","sessionId":"@SID@","state":"%s","pid":%s}]' "$(cat "$S/state")" "$pid" ;;
stop) echo stopped > "$S/state" ;;
rm)
  if [ -f "$S/kept" ]; then echo 'in use' >&2; exit 1; fi
  rm -f "$S/state"; rm -rf "$J" ;;
--bg)
  if [ -f "$S/later" ]; then touch "$S/soon"; exit 1; fi
  if [ -f "$S/stuck" ] || [ -f "$S/blind" ]; then echo stopped > "$S/state"; touch "$S/kept"; exit 1; fi
  if [ -s "$S/fail" ] && echo "$*" | grep -q -- "$(cat "$S/fail")"; then echo 'no route' >&2; exit 1; fi
  mkdir -p "$J"; echo '{"state":"working","updatedAt":"2026-12-23T00:00:00Z"}' > "$J/state.json"
  echo working > "$S/state"; [ ! -f "$S/late" ] || exit 1
  echo 'backgrounded · 77770021 · rr-test' ;;
esac
"#;

/// A running routed session `rr-test` whose job saved its launch flags.
struct Stage {
    dir: tempfile::TempDir,
    home: AgentsHome,
    entry: Value,
    old: String,
    _env: Vec<EnvVarGuard>,
    _locks: [std::sync::MutexGuard<'static, ()>; 2],
}

impl Stage {
    fn new() -> Self {
        let locks = [
            crate::claims::test_env_lock()
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
            crate::path_test_guard(),
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        for made in ["bin", "stub", "routes", "wt", "agents", "claims"] {
            std::fs::create_dir_all(path(made)).unwrap();
        }
        let text = |name: &str| path(name).to_string_lossy().into_owned();
        let env = vec![
            EnvVarGuard::set("HOME", &dir.path().to_string_lossy()),
            EnvVarGuard::set("FNO_AGENT_HOME", &text("agents")),
            EnvVarGuard::set("FNO_CLAIMS_ROOT", &text("claims")),
            EnvVarGuard::set("FNO_ROUTE_SETTINGS_DIR", &text("routes")),
            EnvVarGuard::set("PATH", &crate::path_with(&path("bin")).to_string_lossy()),
            EnvVarGuard::unset("CLAUDE_CONFIG_DIR"),
        ];
        crate::write_exec_stub(
            &path("bin"),
            "claude",
            &CLAUDE.replace("@S@", &text("stub")).replace("@SID@", SID),
        );
        std::fs::write(path("stub/state"), "working").unwrap();

        let route = |file: &str, model: &str, provider: &str, name: Option<&str>| {
            let mut env = json!({
                "ANTHROPIC_MODEL": model,
                "FNO_ROUTE_PROVIDER": provider,
                "ANTHROPIC_BASE_URL": format!("https://{provider}.invalid/api"),
                "ANTHROPIC_AUTH_TOKEN": format!("token-of-{provider}"),
            });
            if let (Some(name), Some(env)) = (name, env.as_object_mut()) {
                env.insert("FNO_WORKER_NAME".into(), name.into());
            }
            std::fs::write(path(file), json!({ "env": env }).to_string()).unwrap();
            text(file)
        };
        let old = route(
            &format!("routes/session-{SID}.json"),
            "claude-haiku-5-5",
            "anthropic",
            None,
        );
        let worker = route(
            "routes/worker-aa.json",
            "claude-haiku-5-5",
            "anthropic",
            Some("rr-test"),
        );
        route("routes/00.json", "glm-5.3-flash[1m]", "zai", None);
        // Newer, and another worker's: never the file to reuse.
        route(
            "routes/worker-bb.json",
            "glm-5.3-flash[1m]",
            "zai",
            Some("someone-else"),
        );

        let plugin = path("plugin");
        std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
        std::fs::write(plugin.join(".claude-plugin/plugin.json"), "{}").unwrap();
        let job = path(".claude/jobs").join(SHORT);
        std::fs::create_dir_all(&job).unwrap();
        let flags = json!([
            "--name",
            "rr-test",
            "--model",
            "claude-haiku-5-5",
            "--settings",
            worker,
            "--plugin-dir",
            text("plugin"),
            "--strict-mcp-config",
            // Older than the turns, which ran on auto.
            "--dangerously-skip-permissions",
            "--permission-mode",
            "bypassPermissions"
        ]);
        let state = json!({"state": "working", "respawnFlags": flags});
        std::fs::write(job.join("state.json"), state.to_string()).unwrap();

        let project = path(".claude/projects/p");
        std::fs::create_dir_all(&project).unwrap();
        let turn = json!({"type": "user", "permissionMode": "auto"});
        std::fs::write(project.join(format!("{SID}.jsonl")), format!("{turn}\n")).unwrap();

        let home = AgentsHome::from_env();
        crate::state::update_registry(&home.registry_json(), |reg| {
            // A fork of this session, listed first. It is never the row to move.
            reg.entries.push(RegistryEntry {
                name: "rr-fork".into(),
                harness: Some("claude".into()),
                harness_session_id: Some("88880021-2222-3333-4444-555555555555".into()),
                related_session_id: Some(SID.into()),
                ..Default::default()
            });
            reg.entries.push(RegistryEntry {
                name: "rr-test".into(),
                harness: Some("claude".into()),
                harness_session_id: Some(SID.into()),
                short_id: SHORT.into(),
                provider: Some("anthropic".into()),
                requested_model: Some("claude-haiku-5-5".into()),
                route_settings_path: Some(old.clone()),
                launch_account: Some("default".into()),
                cwd: text("wt"),
                ..Default::default()
            });
        })
        .unwrap();
        // The typed row, as a heal hands it over: without the uuid alias.
        let entry = serde_json::to_value(registry_row(&home, SID).unwrap()).unwrap();
        Self {
            dir,
            home,
            entry,
            old,
            _env: env,
            _locks: locks,
        }
    }

    fn reroute(&self, route: &str, fail: &str) -> i32 {
        std::fs::write(self.dir.path().join("stub/fail"), fail).unwrap();
        let ask = Ask {
            name: "rr-test",
            route,
            cwd: None,
            message: None,
            message_already_queued: false,
            from_name: None,
        };
        run(&self.home, &self.entry, ask)
    }

    fn row(&self) -> RouteFields {
        RouteFields::of(&registry_row(&self.home, SID).unwrap())
    }

    /// The names of this session's own route files.
    fn own_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.dir.path().join("routes"))
            .unwrap()
            .map(|file| file.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("session-"))
            .collect();
        names.sort();
        names
    }

    /// The calls that change something, in order.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("stub/log"))
            .unwrap_or_default()
            .lines()
            .filter(|call| !call.starts_with("agents"))
            .map(str::to_string)
            .collect()
    }
}

#[test]
fn a_reroute_moves_the_session_and_keeps_its_launch_flags() {
    let stage = Stage::new();
    assert_eq!(stage.reroute("zai/glm-5.3-flash[1m]", ""), 0);

    let row = stage.row();
    assert_eq!(row.provider.as_deref(), Some("zai"));
    assert_eq!(row.requested_model.as_deref(), Some("glm-5.3-flash[1m]"));
    let new = row.route_settings_path.unwrap();
    assert!(new.contains(&format!("session-{SID}-")), "{new}");
    let calls = stage.calls();
    assert_eq!(
        calls,
        [
            format!("stop {SHORT}"),
            format!("rm {SHORT}"),
            format!(
                "--bg --resume {SID} --name rr-test --permission-mode auto --settings {new} \
                 --plugin-dir {plugin} --strict-mcp-config",
                plugin = stage.dir.path().join("plugin").display()
            ),
        ]
    );
    // The new file is the route plus this worker's own name. The session runs
    // on it, so the file of the old route is gone.
    let env = std::fs::read_to_string(&new).unwrap();
    assert!(env.contains("token-of-zai") && env.contains("\"rr-test\""));
    assert!(!env.contains("someone-else") && !env.contains("anthropic.invalid"));
    assert_eq!(stage.own_files().len(), 1, "{:?}", stage.own_files());
    assert!(new.ends_with(&stage.own_files().concat()), "{new}");
}

#[test]
fn a_failed_launch_brings_the_session_back_on_its_old_route() {
    let stage = Stage::new();
    let before = stage.row();
    let old_bytes = std::fs::read(&stage.old).unwrap();
    // Only the new route's file carries the digest name.
    let code = stage.reroute("zai/glm-5.3-flash[1m]", &format!("session-{SID}-"));
    assert_eq!(code, BACK_ON_OLD_ROUTE_EXIT);
    assert_eq!(stage.row(), before);
    let calls = stage.calls();
    let worker = stage.dir.path().join("routes/worker-aa.json");
    assert_eq!(
        calls.last().unwrap(),
        &format!(
            "--bg --resume {SID} --name rr-test --permission-mode auto --model claude-haiku-5-5 \
             --settings {} --plugin-dir {} --strict-mcp-config",
            worker.display(),
            stage.dir.path().join("plugin").display()
        )
    );
    assert_eq!(calls.len(), 4, "one try, one way back: {calls:?}");
    // The file of the failed route holds a credential, and nothing names it.
    assert_eq!(stage.own_files(), [format!("session-{SID}.json")]);
    assert_eq!(std::fs::read(&stage.old).unwrap(), old_bytes);
}

/// Nothing but the new launch can run once the old job is gone, so the row
/// keeps the new route and no second launch starts a copy. It can come up
/// before the first look or between the first and the second.
#[test]
fn a_launch_that_comes_up_late_is_never_called_the_old_route() {
    for when in ["late", "later"] {
        let stage = Stage::new();
        std::fs::write(stage.dir.path().join("stub").join(when), "").unwrap();
        let code = stage.reroute("zai/glm-5.3-flash[1m]", "");
        assert_eq!(code, LAUNCH_UNCONFIRMED_EXIT, "{when}");
        assert_eq!(stage.row().provider.as_deref(), Some("zai"), "{when}");
        assert_eq!(stage.calls().len(), 3, "{when}: {:?}", stage.calls());
    }
}

#[test]
fn a_failed_launch_that_stays_listed_gets_no_second_launch_beside_it() {
    for how in ["stuck", "blind"] {
        let stage = Stage::new();
        let before = stage.row();
        std::fs::write(stage.dir.path().join("stub").join(how), "").unwrap();
        let code = stage.reroute("zai/glm-5.3-flash[1m]", "");
        assert_eq!(code, LEFT_STOPPED_EXIT, "{how}");
        assert_eq!(stage.row(), before, "{how}");
        let calls = stage.calls();
        let launches = calls.iter().filter(|call| call.starts_with("--bg")).count();
        assert_eq!(launches, 1, "{how}: {calls:?}");
        assert_eq!(calls.last().unwrap(), &format!("rm {SHORT}"), "{how}");
    }
}

/// A job that an earlier failed move left behind replays that move's route. It
/// is no way back, with or without a recorded route on the row.
#[test]
fn a_leftover_job_of_an_earlier_move_is_never_respawned_as_the_old_route() {
    for recorded in [true, false] {
        let stage = Stage::new();
        let path = |name: &str| stage.dir.path().join(name);
        let left = path(&format!("routes/session-{SID}-00.json"));
        std::fs::copy(path("routes/00.json"), &left).unwrap();
        let state = json!({"respawnFlags": ["--settings", left]}).to_string();
        std::fs::write(path(".claude/jobs").join(SHORT).join("state.json"), state).unwrap();
        std::fs::write(path("stub/state"), "stopped").unwrap();
        std::fs::write(path("stub/kept"), "").unwrap();
        if !recorded {
            let mut fields = stage.row();
            fields.route_settings_path = None;
            let registry = stage.home.registry_json();
            crate::route_recovery::write_fields(&registry, SID, &fields).unwrap();
        }
        let before = stage.row();
        let code = stage.reroute("zai/glm-5.3-flash[1m]", "");
        assert_eq!(code, LEFT_STOPPED_EXIT, "recorded: {recorded}");
        assert_eq!(stage.row(), before);
        let want = [
            format!("rm {SHORT}"),
            format!("stop {SHORT}"),
            format!("rm {SHORT}"),
        ];
        assert_eq!(stage.calls(), want, "recorded: {recorded}");
    }
}

#[test]
fn a_way_back_that_fails_says_the_session_is_down_and_keeps_the_old_row() {
    let stage = Stage::new();
    let before = stage.row();
    let code = stage.reroute("zai/glm-5.3-flash[1m]", "--resume");
    assert_eq!(code, LEFT_STOPPED_EXIT);
    assert_eq!(stage.row(), before);
}

#[test]
fn a_refused_reroute_stops_nothing_and_writes_nothing() {
    let stage = Stage::new();
    let files = || {
        let mut files: Vec<_> = std::fs::read_dir(stage.dir.path().join("routes"))
            .unwrap()
            .map(|file| file.unwrap().path())
            .map(|path| (path.clone(), std::fs::read(path).unwrap()))
            .collect();
        files.sort();
        files
    };
    let (row, before) = (stage.row(), files());
    assert_eq!(stage.reroute("no-such-lane-x/glm-9", ""), 13);
    // The folder is gone: this used to be found after the stop.
    std::fs::remove_dir(stage.dir.path().join("wt")).unwrap();
    assert_eq!(stage.reroute("zai/glm-5.3-flash[1m]", ""), 13);
    assert_eq!(stage.row(), row);
    assert_eq!(files(), before);
    assert!(stage.calls().is_empty(), "{:?}", stage.calls());
}

#[test]
fn only_this_sessions_unnamed_route_files_are_old() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: String| {
        let path = dir.path().join(name);
        std::fs::write(&path, "{}").unwrap();
        path
    };
    let old = file(format!("session-{SID}.json"));
    let kept = file(format!("session-{SID}-1234567812345678.json"));
    file(format!("session-{SID}0.json"));
    file("1234567812345678.json".into());
    let named = kept.to_string_lossy().into_owned();
    let found = unnamed_route_files(dir.path(), SID, &|path| path == named);
    assert_eq!(found, [old]);

    // A saved job counts as a name, and a job that cannot be read stops the
    // cleanup. A root without jobs is an account that has none.
    let jobs = dir.path().join("jobs");
    std::fs::create_dir_all(jobs.join("a1")).unwrap();
    std::fs::write(jobs.join("a1/state.json"), "names /x.json").unwrap();
    let roots = [jobs.clone(), dir.path().join("none")];
    assert_eq!(saved_job_texts(&roots).unwrap(), ["names /x.json"]);
    std::fs::create_dir_all(jobs.join("b2/state.json")).unwrap();
    assert!(saved_job_texts(&roots).is_none());
}

#[test]
fn a_listed_job_is_cleared_so_the_new_route_continues_the_same_session() {
    let dir = tempfile::tempdir().unwrap();
    let session = "9dd72851-aab5-4517-9cbc-a1f2e62017f4";
    let mut job = crate::claude_roster::ClaudeAgentRow::new("436aaa74", Some("blocked"));
    job.session_id = Some(session.into());
    let home = crate::claude_ask::ClaudeHome::at(dir.path())
        .with_listing(crate::claude_roster::ClaudeAgentsSnapshot::known(vec![job]));
    let (short, listing) = home.resolve_job(session, "9dd72851", None);
    assert_eq!(short, "436aaa74");
    assert_eq!(job_clearing(&listing, false), (true, true));
    assert!(home.resolve_job(session, &short, None).1.is_running());
    let (short, listing) = home.resolve_job("different-session", "9dd72851", None);
    assert_eq!(short, "9dd72851");
    assert_eq!(job_clearing(&listing, false), (false, false));

    // A listed claude job answers a flagged bg-resume with a COPY in any
    // state, so the re-route removes it; a job still running (a 429
    // stall reads blocked) stops first. An unlisted session stops only
    // when a live argv holds it, and an unread listing clears nothing.
    let listed = |state: &str| JobListing::Listed(Some(state.to_string()));
    assert_eq!(job_clearing(&listed("blocked"), false), (true, true));
    assert_eq!(job_clearing(&listed("working"), false), (true, true));
    assert_eq!(job_clearing(&listed("stopped"), false), (false, true));
    assert_eq!(job_clearing(&JobListing::Unlisted, true), (true, false));
    assert_eq!(job_clearing(&JobListing::Unlisted, false), (false, false));
    assert_eq!(job_clearing(&JobListing::Unread, false), (false, false));
}

#[test]
fn config_dir_conflict_names_the_dir_and_lets_matching_roots_pass() {
    // AC4-ERR: the transcript lives under a different config dir than the
    // account reads; the refusal names CLAUDE_CONFIG_DIR. Same dir: none.
    let _guard = crate::claims::test_env_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let temp = tempfile::tempdir().unwrap();
    let home_dir = temp.path();
    let _home = EnvVarGuard::set("HOME", &home_dir.to_string_lossy());
    let slug = home_dir.join(".claude").join("projects").join("slug-proj");
    std::fs::create_dir_all(&slug).unwrap();
    let sid = "77770022-2222-3333-4444-555555555555";
    std::fs::write(slug.join(format!("{sid}.jsonl")), "{}").unwrap();
    let shared = shared_config_dir();
    let elsewhere = home_dir.join("iso-config");

    let refusal = config_dir_conflict(sid, &elsewhere)
        .expect("a transcript under the shared root conflicts with another dir");
    assert!(refusal.contains("CLAUDE_CONFIG_DIR"), "{refusal}");
    assert!(config_dir_conflict(sid, &shared).is_none());
}
