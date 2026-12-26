use super::*;
use std::os::unix::net::UnixListener;

fn paths(list: &[&str]) -> Vec<PathBuf> {
    list.iter().map(PathBuf::from).collect()
}

#[test]
fn a_socket_folder_inside_a_writable_folder_is_read_only_and_never_named() {
    let sockets = Sockets {
        programs: paths(&["/h/.fno/agents", "/h/.fno/mux", "/other/mux", "/added"]),
        named: paths(&["/h/.fno/db/graph.json.store.sock"]),
    };
    let writes = |list: &[&str]| -> Map<String, Value> {
        let entry = |path: &&str| (path.to_string(), json!("write"));
        list.iter().map(entry).collect()
    };
    let opens = |network: &Value| -> Vec<String> {
        let list = network.pointer("/unix_sockets").and_then(Value::as_object);
        let mut names: Vec<String> = list.unwrap().keys().cloned().collect();
        names.sort();
        names
    };
    let keeper = "/h/.fno/db/graph.json.store.sock";

    // A person whose home folder is the repo.
    let mut files = writes(&["/h/.fno/db", "/h/.fno/agents/locks", "/added"]);
    let network = sockets.fence(&mut files, &[Path::new("/h"), Path::new("/t/own")]);
    for closed in ["/h/.fno/agents", "/h/.fno/mux", "/added"] {
        assert!(is(&files, Path::new(closed), "read"), "{closed}");
    }
    assert!(is(&files, Path::new("/h/.fno/agents/locks"), "write"));
    assert!(!files.contains_key("/other/mux"), "each entry costs time");
    assert_eq!(opens(&network), [keeper, "/t/own"]);

    let mut files = writes(&["/h/.fno/db"]);
    let network = sockets.fence(&mut files, &[Path::new("/h/repo")]);
    assert_eq!(files, writes(&["/h/.fno/db"]));
    assert_eq!(opens(&network), [keeper, "/h/repo"]);
}

#[test]
fn a_shared_temp_folder_keeps_its_live_sockets_and_a_crowded_one_closes() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    std::fs::create_dir_all(dir.join("app/a/b")).unwrap();
    std::fs::create_dir(dir.join("plain")).unwrap();
    let mut held = Vec::new();
    for path in ["app/a/b/s", "direct.1x", "dead", "so", "some", "elsewhere"] {
        held.push(UnixListener::bind(dir.join(path)).unwrap());
    }
    // As ssh does for a shared connection.
    std::fs::rename(dir.join("direct.1x"), dir.join("direct")).unwrap();
    let live = ["s".to_string(), "direct.1x".into(), "no-file".into()];
    let found = |live: Option<&[String]>| {
        let mut found = entries_with_a_socket(&dir, live, WALK_LIMIT)?;
        found.sort();
        Some(found)
    };
    assert_eq!(
        found(Some(&live)),
        Some(vec![dir.join("app"), dir.join("direct")])
    );
    assert_eq!(
        found(None).map(|all| all.len()),
        Some(6),
        "no list, all count"
    );

    let fenced = |live: &[String]| {
        let mut files = Map::from_iter([(key(&dir), json!("write"))]);
        fence_temp(&mut files, &dir, Some(live), &[&dir.join("elsewhere")]);
        files
    };
    // `elsewhere` is live here, and it is the worker's own.
    let live = live.map(|name| {
        if name == "no-file" {
            "elsewhere".into()
        } else {
            name
        }
    });
    let files = fenced(&live);
    assert!(is(&files, &dir, "write") && is(&files, &dir.join("app"), "read"));
    assert!(is(&files, &dir.join("*.sock"), "deny"));
    assert_eq!(files.len(), 4);

    assert_eq!(entries_with_a_socket(&dir, None, Duration::ZERO), None);
    for n in 0..=MOST_ENTRIES {
        held.push(UnixListener::bind(dir.join(format!("many{n}"))).unwrap());
    }
    let many: Vec<String> = (0..=MOST_ENTRIES).map(|n| format!("many{n}")).collect();
    let files = fenced(&many);
    assert_eq!(files, Map::from_iter([(key(&dir), json!("read"))]));
}

#[test]
fn only_a_codex_that_keeps_the_list_starts_a_worker() {
    let state = tempfile::tempdir().unwrap();
    let _agents = crate::AgentsHomeEnvGuard::set(&state.path().join("agents"));
    let _guard = crate::path_test_guard();
    let bin = tempfile::tempdir().unwrap();
    let path = crate::path_with(bin.path());
    let _path = crate::claims::EnvVarGuard::set("PATH", path.to_str().unwrap());
    let ask = |codex: &str, settings: &[&str]| {
        crate::write_exec_stub(bin.path(), "codex", codex);
        let settings: Vec<String> = settings.iter().map(|token| token.to_string()).collect();
        check("p", &settings, bin.path())
    };
    let on = ["-c", "features.network_proxy.enabled=true"];
    assert_eq!(ask("#!/bin/sh\necho asked\n", &on), Kept::Yes);
    assert_eq!(ask("#!/bin/sh\nexit 1\n", &on), Kept::Unknown);
    let Kept::No(why) = ask(LEAKY_CODEX, &on) else {
        panic!("the socket opened");
    };
    assert!(why.contains("left local sockets open") && why.contains(LAST_GOOD));
    // Without network codex closes them by itself.
    assert_eq!(ask(LEAKY_CODEX, &["-c", "a=b"]), Kept::Yes);
    let long = bin.path().join("n".repeat(100));
    std::fs::create_dir(&long).unwrap();
    let _temp = crate::claims::EnvVarGuard::set("TMPDIR", long.to_str().unwrap());
    assert_eq!(ask("#!/bin/sh\necho asked\n", &on), Kept::Yes);
}

/// codex's own ssh command wins over the repo's and does not say so.
#[test]
fn ssh_keeps_the_command_that_git_would_use() {
    let _guard = crate::path_test_guard();
    let clear = ["GIT_SSH_COMMAND", "GIT_SSH", "GIT_SSH_VARIANT"];
    let _env = clear.map(crate::claims::EnvVarGuard::unset);
    let repo = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ran = std::process::Command::new("git")
            .args(args)
            .current_dir(repo.path())
            .status();
        assert!(ran.is_ok_and(|status| status.success()), "git {args:?}");
    };
    git(&["init", "-q"]);
    let has = |own: &str| {
        let command = ssh_command(repo.path());
        let proxied = format!("{own} -o \"ProxyCommand=/usr/bin/nc -X 5 ");
        assert!(command.starts_with(&proxied), "{command}");
    };
    let program = crate::claims::EnvVarGuard::set("GIT_SSH", "/a b/it's");
    has(r"'/a b/it'\''s'");
    git(&["config", "core.sshCommand", "ssh -i key"]);
    has("ssh -i key");
    let own = crate::claims::EnvVarGuard::set("GIT_SSH_COMMAND", "ssh -F mine");
    has("ssh -F mine");
    drop((own, program));
    git(&["config", "core.sshCommand", "plink -batch"]);
    assert_eq!(ssh_command(repo.path()), "plink -batch");

    for (url, host) in [
        ("ssh://me@host.example:22/a/b", Some("host.example")),
        ("me@host.example:a/b.git", Some("host.example")),
        ("https://host.example/a/b", None),
        ("/a/b:c", None),
        ("../b", None),
    ] {
        assert_eq!(ssh_host(url), host, "{url}");
    }
}
