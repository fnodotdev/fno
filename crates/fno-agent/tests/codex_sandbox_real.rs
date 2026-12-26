//! Opt-in check against a real codex on Linux: a bounded worker that fno starts
//! runs a command, headless and as a thread. The model is a local stand-in, so
//! no login is used. Runs only with FNO_REAL_CODEX_SANDBOX_TEST=1 and a `codex`
//! on PATH whose sandbox works on this machine.

// Test harness: these children are short local tools or the binary under test; a hung one is the test runner's timeout to catch.
#![allow(clippy::disallowed_methods)]
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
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

#[test]
fn a_bounded_codex_worker_runs_a_command_headless_and_as_a_thread() {
    if std::env::var("FNO_REAL_CODEX_SANDBOX_TEST").as_deref() != Ok("1") {
        eprintln!("skipped: set FNO_REAL_CODEX_SANDBOX_TEST=1 to run against a real codex");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let [repo, home, codex_home] = ["repo", "home", "codex"].map(|name| {
        let dir = tmp.path().join(name);
        std::fs::create_dir(&dir).unwrap();
        dir
    });
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || answer(stream).ok());
        }
    });
    let config = format!(
        "model = \"stand-in\"\nmodel_provider = \"local\"\n[model_providers.local]\n\
         name = \"local\"\nbase_url = \"http://127.0.0.1:{port}/v1\"\nwire_api = \"responses\"\n\
         [projects.\"{}\"]\ntrust_level = \"trusted\"\n",
        repo.display()
    );
    std::fs::write(codex_home.join("config.toml"), config).unwrap();
    // Each worker of a person finds the agents journal there.
    let agents = home.join(".fno/agents");
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::write(agents.join("events.db"), "").unwrap();
    let shims = ["daemon", "worker"].map(|lane| common::write_lane_shim(tmp.path(), lane));
    let run = |program: &str, args: &[&str]| {
        let out = Command::new(program)
            .args(args)
            .current_dir(&repo)
            .env_clear()
            .envs(fno_agent::test_run::self_owner_env())
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", &home)
            .env("CODEX_HOME", &codex_home)
            .env("FNO_AGENT_DAEMON_BIN", &shims[0])
            .env("FNO_AGENT_WORKER_BIN", &shims[1])
            .env("FNO_AGENT_NO_STARTUP_RECONCILE", "1")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let said = [out.stdout, out.stderr].concat();
        String::from_utf8_lossy(&said).into_owned()
    };
    std::fs::write(repo.join("a"), "a").unwrap();
    run("git", &["init", "-q", "-b", "main"]);
    run("git", &["add", "a"]);
    let name = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    run("git", &[&name[..], &["commit", "-q", "-m", "a"]].concat());
    let mut failed = Vec::new();
    for lane in ["headless", "thread"] {
        let prompt = format!("DO:{lane}");
        let spawn = [
            "spawn", "-H", "codex", "--as", lane, "--name", lane, &prompt,
        ];
        let said = run(CLIENT, &spawn);
        let end = Instant::now() + Duration::from_secs(60);
        while !repo.join(lane).is_file() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(200));
        }
        if !repo.join(lane).is_file() {
            failed.push(format!("{lane}: {said}"));
        }
    }
    run("codex", &["app-server", "daemon", "stop"]);
    assert!(failed.is_empty(), "no command ran\n{}", failed.join("\n"));
}
