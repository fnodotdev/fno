//! Opt-in checks against a real codex on Linux: a bounded worker that fno starts
//! runs a command, and a worker runs only approved hooks. The model is a local
//! stand-in, so no login is used. Runs only with FNO_REAL_CODEX_SANDBOX_TEST=1,
//! a `codex` on PATH whose sandbox works on this machine, and `tmux`.

// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

mod common;

const CLIENT: &str = env!("CARGO_BIN_EXE_fno-agent");

/// The daemon and the thread worker re-exec this test binary, see
/// tests/common/mod.rs. A normal run skips this.
#[test]
fn lane_child_entry() {
    match common::lane_child_entry_dispatch() {
        Some((which, argv)) if which == "daemon" => fno_agent::entry::daemon_main(argv),
        Some((_, argv)) => fno_agent::entry::worker_main(argv),
        None => {}
    }
}

/// The events of one model answer: a command that writes a file with the name
/// after `DO:` in the prompt, and then the end of the turn.
fn events(request: &Value) -> String {
    let text = request["input"].to_string();
    let lane = text.split("DO:").nth(1).unwrap_or_default();
    let lane: String = lane.chars().take_while(char::is_ascii_lowercase).collect();
    let tools = request["tools"].to_string();
    let tool = ["exec_command", "shell_command"].map(|name| (name, format!("\"{name}\"")));
    let tool = tool.iter().find(|(_, quoted)| tools.contains(quoted));
    let is_done = text.contains("function_call_output");
    let item = match tool {
        Some((name, _)) if !lane.is_empty() && !is_done => {
            let command = format!("echo ran > {lane}");
            let arguments = json!({"cmd": command, "command": command}).to_string();
            json!({"type": "function_call", "id": "f1", "call_id": "c1", "name": name,
                   "arguments": arguments})
        }
        _ => json!({"type": "message", "role": "assistant", "id": "m1",
                    "content": [{"type": "output_text", "text": "done"}]}),
    };
    let usage = json!({"input_tokens": 1, "input_tokens_details": null, "output_tokens": 1,
                       "output_tokens_details": null, "total_tokens": 2});
    [
        json!({"type": "response.created", "response": {"id": "r1"}}),
        json!({"type": "response.output_item.done", "output_index": 0, "item": item}),
        json!({"type": "response.completed", "response": {"id": "r1", "usage": usage}}),
    ]
    .iter()
    .map(|event| {
        format!(
            "event: {}\ndata: {event}\n\n",
            event["type"].as_str().unwrap()
        )
    })
    .collect()
}

fn answer(mut stream: TcpStream) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let (kind, reply) = match serde_json::from_slice(&body) {
        Ok(request) => ("text/event-stream", events(&request)),
        // codex asks for the list of models without a body.
        Err(_) => ("application/json", r#"{"models":[],"data":[]}"#.to_string()),
    };
    let length = reply.len();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\ncontent-type: {kind}\r\ncontent-length: {length}\r\n\
         connection: close\r\n\r\n{reply}"
    )
}

/// A home of its own with a stand-in model, and the fno client in it.
struct Rig {
    tmp: tempfile::TempDir,
    shims: [PathBuf; 2],
}

impl Rig {
    /// None when this run did not ask for a real codex.
    fn new() -> Option<Self> {
        if std::env::var("FNO_REAL_CODEX_SANDBOX_TEST").as_deref() != Ok("1") {
            eprintln!("skipped: set FNO_REAL_CODEX_SANDBOX_TEST=1 to run against a real codex");
            return None;
        }
        let tmp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || answer(stream).ok());
            }
        });
        let shims = ["daemon", "worker"].map(|lane| common::write_lane_shim(tmp.path(), lane));
        let rig = Self { tmp, shims };
        std::fs::create_dir(rig.at("codex")).unwrap();
        let config = format!(
            "model = \"stand-in\"\nmodel_provider = \"local\"\n[model_providers.local]\n\
             name = \"local\"\nbase_url = \"http://127.0.0.1:{port}/v1\"\nwire_api = \"responses\"\n"
        );
        std::fs::write(rig.at("codex/config.toml"), config).unwrap();
        // Each worker of a person finds the agents journal there.
        std::fs::create_dir_all(rig.at("home/.fno/agents")).unwrap();
        std::fs::write(rig.at("home/.fno/agents/events.db"), "").unwrap();
        Some(rig)
    }

    fn at(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    /// A repo with one commit, and the mark codex has for it.
    fn repo(&self, name: &str, mark: Option<&str>) -> PathBuf {
        let repo = self.at(name);
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("a"), "a").unwrap();
        self.run(&repo, "git", &["init", "-q", "-b", "main"]);
        self.run(&repo, "git", &["add", "."]);
        let name = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        self.run(
            &repo,
            "git",
            &[&name[..], &["commit", "-q", "-m", "a"]].concat(),
        );
        if let Some(mark) = mark {
            let row = format!(
                "[projects.\"{}\"]\ntrust_level = \"{mark}\"\n",
                repo.display()
            );
            std::fs::write(self.at("codex/config.toml"), self.config() + &row).unwrap();
        }
        repo
    }

    fn config(&self) -> String {
        std::fs::read_to_string(self.at("codex/config.toml")).unwrap()
    }

    /// The exit code and everything it printed.
    fn run(&self, cwd: &Path, program: &str, args: &[&str]) -> (Option<i32>, String) {
        let out = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(fno_agent::test_run::self_owner_env())
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("TERM", "xterm-256color")
            .env("HOME", self.at("home"))
            .env("CODEX_HOME", self.at("codex"))
            .env("FNO_AGENT_DAEMON_BIN", &self.shims[0])
            .env("FNO_AGENT_WORKER_BIN", &self.shims[1])
            .env("FNO_BIN", self.at("fno"))
            .env("FNO_AGENT_NO_STARTUP_RECONCILE", "1")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = [out.stdout, out.stderr].concat();
        (out.status.code(), String::from_utf8_lossy(&said).into())
    }

    fn spawn(&self, cwd: &Path, lane: &str, name: &str) -> (Option<i32>, String) {
        let prompt = format!("DO:{name}");
        let args = [
            "spawn", "-H", "codex", "--as", lane, "--name", name, &prompt,
        ];
        self.run(cwd, CLIENT, &args)
    }
}

fn wait_for(done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(60);
    while !done() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(200));
    }
    done()
}

#[test]
fn a_bounded_codex_worker_runs_a_command_headless_and_as_a_thread() {
    let Some(rig) = Rig::new() else { return };
    let repo = rig.repo("repo", Some("trusted"));
    let mut failed = Vec::new();
    for lane in ["headless", "thread"] {
        let (_, said) = rig.spawn(&repo, lane, lane);
        if !wait_for(|| repo.join(lane).is_file()) {
            failed.push(format!("{lane}: {said}"));
        }
    }
    rig.run(&repo, "codex", &["app-server", "daemon", "stop"]);
    assert!(failed.is_empty(), "no command ran\n{}", failed.join("\n"));
}

/// A codex hook file whose hooks write their event to `mark`.
fn write_hooks(file: &Path, mark: &Path) {
    let command = |event: &str| format!("echo {event} >> '{}'", mark.display());
    let hook = |event: &str| json!([{"hooks": [{"type": "command", "command": command(event)}]}]);
    let events = ["SessionStart", "UserPromptSubmit", "Stop"];
    let hooks: serde_json::Map<String, Value> = events
        .into_iter()
        .map(|event| (event.to_string(), hook(event)))
        .collect();
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, json!({"hooks": hooks}).to_string()).unwrap();
}

/// Install an `fno@fno` plugin with nothing but hooks that write to `mark`, and
/// approve it with fno's own command.
fn install_approved_plugin(rig: &Rig, mark: &Path) {
    let market = rig.at("market");
    let plugin = market.join("plugins/fno");
    write_hooks(&plugin.join("hooks/codex-hooks.json"), mark);
    let files = [
        (
            plugin.join(".codex-plugin/plugin.json"),
            json!({"name": "fno", "version": "0.0.1", "description": "hooks only",
                   "hooks": "./hooks/codex-hooks.json"}),
        ),
        (
            market.join(".agents/plugins/marketplace.json"),
            json!({"name": "fno", "plugins": [{
                "name": "fno", "source": {"source": "local", "path": "./plugins/fno"},
                "policy": {"installation": "AVAILABLE", "authentication": "ON_INSTALL"},
                "category": "Productivity"}]}),
        ),
    ];
    for (path, content) in files {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content.to_string()).unwrap();
    }
    let home = rig.at("home");
    let from = market.to_string_lossy();
    let mut said = String::new();
    for args in [
        ["plugin", "marketplace", "add", &from].as_slice(),
        &["plugin", "add", "fno@fno"],
    ] {
        said += &rig.run(&home, "codex", args).1;
    }
    // The record an install leaves of the bytes it staged.
    let cache = rig.at("codex/plugins/cache/fno/fno/0.0.1");
    let digest = fno_agent::codex_converge::payload_digest(&cache)
        .unwrap_or_else(|error| panic!("{error}\n{said}"));
    let record = json!({"channel": "dev", "payload_digest": digest, "marketplace": "fno",
                        "ref": null, "source": from});
    std::fs::create_dir_all(rig.at("codex/footnote")).unwrap();
    std::fs::write(
        rig.at("codex/footnote/plugin-channel.json"),
        record.to_string(),
    )
    .unwrap();
    let (code, said) = rig.run(&home, CLIENT, &["plugin-install", "codex", "--trust-hooks"]);
    assert_eq!(code, Some(0), "{said}");
}

#[test]
fn a_codex_worker_runs_only_approved_hooks_and_keeps_an_untrusted_mark() {
    let Some(rig) = Rig::new() else { return };
    let marks = rig.at("marks");
    std::fs::create_dir(&marks).unwrap();
    let [approved, unreviewed] = ["fno", "project"].map(|name| marks.join(name));
    install_approved_plugin(&rig, &approved);
    let [cloned, marked] = ["cloned", "marked"].map(|name| {
        write_hooks(&rig.at(name).join(".codex/hooks.json"), &unreviewed);
        rig.repo(name, (name == "marked").then_some("untrusted"))
    });
    let quiet = rig.repo("quiet", None);
    // Other names of the same folder: codex knows it by its real path only.
    let [slash, dots, link] = ["cloned/", "quiet/../cloned", "link"].map(|name| rig.at(name));
    std::os::unix::fs::symlink(&cloned, &link).unwrap();
    // The mux stand-in keeps the command of the pane it is asked to run.
    let pane = rig.at("pane");
    let mux = format!(
        "#!/bin/sh\ncase \"$*\" in *'pane run'*) ;; *) exit 1 ;; esac\n\
         while [ \"$1\" != -- ]; do shift; done\nshift\nprintf '%s\\0' \"$@\" > '{}'\nexit 1\n",
        pane.display()
    );
    std::fs::write(rig.at("fno"), mux).unwrap();
    rig.run(&quiet, "chmod", &["+x", &rig.at("fno").to_string_lossy()]);

    // A pane has nobody to answer codex, so it refuses and changes nothing.
    let before = rig.config();
    for (repo, reason) in [
        (&cloned, ".codex/hooks.json:stop:0:0"),
        (&marked, "untrusted"),
    ] {
        let (code, said) = rig.spawn(repo, "pane", "refused");
        assert_eq!(code, Some(2), "{said}");
        assert!(said.contains(reason), "{said}");
        assert!(said.contains("--as thread"), "{said}");
        assert!(!pane.exists(), "a refused start opens no pane");
        let id = "0197abcd-1234-7abc-9def-0123456789ab";
        let folder = repo.to_string_lossy();
        let resume = ["resume-argv", "codex", id, "--cwd", &folder];
        let (code, said) = rig.run(repo, CLIENT, &resume);
        assert_eq!(code, Some(3), "{said}");
        assert!(said.contains(reason), "{said}");
        assert_eq!(rig.config(), before);
    }
    for folder in [slash, dots, link] {
        let folder = folder.to_string_lossy();
        let args = [
            "spawn", "-H", "codex", "--as", "pane", "--cwd", &folder, "--name", "refused", "x",
        ];
        let (code, said) = rig.run(&quiet, CLIENT, &args);
        assert_eq!(code, Some(2), "{folder}: {said}");
        assert!(said.contains(".codex/hooks.json:stop:0:0"), "{said}");
        assert_eq!(rig.config(), before, "{folder}");
    }

    let ended = |name: &str, said: &dyn Fn() -> String| {
        let ran = |mark: &Path| std::fs::read_to_string(mark).unwrap_or_default();
        let done = wait_for(|| ran(&approved).contains("Stop"));
        assert!(done, "{name}: no approved hook at the end\n{}", said());
        assert_eq!(ran(&unreviewed), "", "{name}: a hook nobody approved ran");
        std::fs::remove_file(&approved).unwrap();
    };
    for lane in ["headless", "thread"] {
        let (_, said) = rig.spawn(&cloned, lane, lane);
        ended(lane, &|| said.clone());
    }

    // A pane named by a link opens the folder itself: codex keeps marks and
    // approvals by path. An untrusted mark under the link counts as well.
    let by_link = rig.at("by-link");
    std::os::unix::fs::symlink(&quiet, &by_link).unwrap();
    let by_link = by_link.to_string_lossy();
    let args = [
        "spawn", "-H", "codex", "--as", "pane", "--cwd", &by_link, "--name", "pane", "DO:pane",
    ];
    let unmarked = rig.config();
    let row = format!("[projects.\"{by_link}\"]\ntrust_level = \"untrusted\"\n");
    let marked = format!("{unmarked}\n{row}");
    std::fs::write(rig.at("codex/config.toml"), &marked).unwrap();
    let (code, said) = rig.run(&quiet, CLIENT, &args);
    assert_eq!(code, Some(2), "{said}");
    assert!(said.contains("untrusted"), "{said}");
    assert_eq!(rig.config(), marked, "{said}");
    std::fs::write(rig.at("codex/config.toml"), unmarked).unwrap();
    let (_, said) = rig.run(&quiet, CLIENT, &args);
    let folder = quiet.to_string_lossy().into_owned();
    assert!(rig.config().contains(&folder), "{}", rig.config());
    let command = std::fs::read_to_string(&pane).unwrap_or_else(|_| panic!("no pane: {said}"));
    let opens = format!("-C\0{folder}\0");
    assert!(command.contains(&opens), "{command:?}");
    let socket = rig.at("tmux").to_string_lossy().into_owned();
    let mut open = vec!["-S", &socket, "new-session", "-d", "-x", "160", "-y", "50"];
    open.extend(command.split_terminator('\0'));
    open.push("DO:pane");
    let (_, opened) = rig.run(&quiet, "tmux", &open);
    let screen = ["-S", &socket, "capture-pane", "-p"];
    ended("pane", &|| {
        format!(
            "{opened}{command:?}\n{}",
            rig.run(&quiet, "tmux", &screen).1
        )
    });
    rig.run(&quiet, "tmux", &["-S", &socket, "kill-server"]);
    rig.run(&quiet, "codex", &["app-server", "daemon", "stop"]);
}
