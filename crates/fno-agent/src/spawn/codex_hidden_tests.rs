use super::*;
use std::os::unix::net::UnixListener;

/// `/proc/net/unix` with one line for each path. A socket that nobody listens
/// on has other flags.
fn proc_table(listened: &[PathBuf], connected: &Path) -> String {
    let line = |flags: &str, path: &Path| {
        let path = path.display();
        format!("0000000000000000: 00000002 00000000 {flags} 0001 01   7412 {path}\n")
    };
    let listened = listened.iter().map(|path| line("00010000", path));
    let head = "Num       RefCount Protocol Flags    Type St Inode Path\n".to_string();
    let unnamed = line("00010000", Path::new("@abstract"));
    let rest = [line("00000000", connected), unnamed, "short\n".into()];
    std::iter::once(head).chain(listened).chain(rest).collect()
}

#[test]
fn a_worker_on_linux_loses_other_programs_sockets_and_keeps_its_own_way_to_fno() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let mut held = Vec::new();
    let mut bind = |path: &str| {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        held.push(UnixListener::bind(&path).unwrap());
        path
    };
    // The agents home of a daemon that is older than the folder of its own.
    let agents = dir.join("a");
    let main = bind("a/supervisor.sock");
    let door = bind("a/sandboxed.sock");
    let (bus, agent) = (bind("user/bus"), bind("user/keys/ssh"));
    let (beside, direct) = (bind("user2/bus"), bind("user2/ssh"));
    let (own, app) = (bind("w/own"), bind("my app/supervisor.sock"));
    let gone = dir.join("gone");
    std::fs::write(agents.join("registry.json"), "{}").unwrap();

    let others = vec![dir.join("user"), dir.join("user2"), dir.join("mux")];
    let sockets = Sockets {
        programs: programs(&[agents.clone()], others),
        named: vec![door.clone(), agent.clone(), direct.clone()],
    };
    let listened = [
        &main, &door, &bus, &agent, &beside, &direct, &own, &app, &gone,
    ];
    let table = proc_table(&listened.map(PathBuf::clone), &agents.join("registry.json"));
    let hidden = |table: &str, files: &[(&Path, &str)]| {
        let entry =
            |(path, access): &(&Path, &str)| (path.to_string_lossy().into_owned(), json!(access));
        let mut files: Map<String, Value> = files.iter().map(entry).collect();
        let machine = Machine {
            table: table.to_string(),
            run: dir.join("run"),
        };
        hide_with(&mut files, &sockets, &[&dir.join("w")], &machine);
        files
    };
    let read: [(&Path, &str); 4] = [
        (&agents, "read"),
        (&dir.join("w/.git/commondir"), "read"),
        (&dir.join("w/.codex"), "read"),
        (&dir.join("later"), "write"),
    ];
    let files = hidden(&table, &read);
    let access = |path: &Path| files.get(path.to_str().unwrap()).and_then(Value::as_str);
    let closed = [
        agents.join("main"),
        dir.join("user"),
        beside.clone(),
        dir.join("mux"),
        app.clone(),
        "/run/podman".into(),
    ];
    for path in &closed {
        assert_eq!(access(path), Some("none"), "{}", path.display());
    }
    assert_eq!(access(&dir.join("user/keys")), Some("write"));
    // The link of the next daemon would break an entry for `main`.
    for open in [&main, &door, &direct, &own, &gone, &dir.join("user2")] {
        assert_eq!(access(open), None, "{}", open.display());
    }
    assert_eq!(
        access(&agents),
        Some("read"),
        "fno reads its registry there"
    );
    assert_eq!(access(&dir.join("w/.git/commondir")), None, "not there");
    assert_eq!(access(&dir.join("w/.codex")), Some("read"));
    assert_eq!(access(&dir.join("later")), Some("write"));

    // With too many, the known ones and those of the system stay closed.
    let known = files.len();
    let engine = bind("run/docker.sock");
    let many = (0..=MOST_ENTRIES).map(|n| bind(&format!("n/{n}")));
    let many: Vec<PathBuf> = many.chain([engine.clone()]).collect();
    let crowded = hidden(&proc_table(&many, &main), &read);
    assert_eq!(crowded.len(), known - 1 + MOST_ENTRIES, "`app` made room");
    for path in [&agents.join("main"), &engine] {
        assert!(crowded.contains_key(path.to_str().unwrap()));
    }
}

/// The command runs for real here, without the sandbox around it.
#[test]
fn a_profile_counts_on_linux_when_its_command_runs_and_sees_no_hidden_socket() {
    let state = tempfile::tempdir().unwrap();
    let agents = state.path().join("agents");
    std::fs::create_dir(&agents).unwrap();
    let _guard = crate::path_test_guard();
    let bin = tempfile::tempdir().unwrap();
    let path = crate::path_with(bin.path());
    let _path = crate::claims::EnvVarGuard::set("PATH", path.to_str().unwrap());
    let ask = |codex: &str, files: Value| {
        crate::write_exec_stub(bin.path(), "codex", codex);
        check("p", &[], &files, bin.path())
    };
    let runs = "#!/bin/sh\nwhile [ \"$1\" != -- ]; do shift; done; shift; exec \"$@\"\n";
    let closed = json!({"/not/there": "none"});
    assert_eq!(ask(runs, closed.clone()), Kept::Yes);
    // As on a machine where codex gets no mounts.
    assert_eq!(ask("#!/bin/sh\nexit 1\n", closed), Kept::Unknown);
    let socket = state.path().join("s");
    let _held = UnixListener::bind(&socket).unwrap();
    let open = json!({socket.to_str().unwrap(): "none"});
    assert_eq!(ask(runs, open), Kept::Unknown);
    // The daemon of an older build.
    let _main = UnixListener::bind(agents.join("supervisor.sock")).unwrap();
    let main = json!({agents.join("main").to_str().unwrap(): "none"});
    assert_eq!(ask(runs, main), Kept::Unknown);
}
