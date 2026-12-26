//! The census's keeper walk against a real keeper (x-f188): a spawned store
//! keeper is found by the ps walk, classified by its build self-report, and
//! its row carries the sock the restart leg cycles.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

mod common;

/// The lane bodies this file spawns now ride a re-exec of the test binary
/// itself (the bins are gone); the dispatch gate keeps it a no-op in a
/// normal run. See tests/common/mod.rs.
#[test]
fn lane_child_entry() {
    let Some((which, argv)) = common::lane_child_entry_dispatch() else {
        return;
    };
    match which.as_str() {
        "daemon" => fno_agent::entry::daemon_main(argv),
        "worker" => fno_agent::entry::worker_main(argv),
        other => panic!("unknown lane child role: {other}"),
    }
}

fn short_home(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("fno-census{}_{}_{}", std::process::id(), tag, n));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn wait_for_socket(sock: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if UnixStream::connect(sock).is_ok() {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "store socket never appeared: {}",
            sock.display()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn rpc(stream: &mut UnixStream, id: u64, method: &str, params: Value) -> Value {
    let req = json!({"id": id, "method": method, "params": params});
    let payload = serde_json::to_vec(&req).unwrap();
    let mut frame = vec![1u8]; // TAG_REQUEST
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&payload);
    stream.write_all(&frame).unwrap();
    let mut header = [0u8; 5];
    stream.read_exact(&mut header).unwrap();
    assert_eq!(header[0], 4, "response tag");
    let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
    let mut body = vec![0u8; len];
    stream.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[tokio::test]
async fn census_finds_a_store_keeper_by_self_report() {
    let home = short_home("walk");
    let graph = home.join("graph.json");
    fno_agent::graph_store::seed_rows(&graph, &[]).unwrap();
    let sock = home.join("graph.json.store.sock");
    // The ps walk recognizes a keeper only by argv0's image name and the
    // nested lane prefix; the plain re-exec helper carries neither.
    let mut keeper = common::lane_child_command_in_lane_shape(
        "worker",
        fno_agent::lane::Lane::Worker,
        &[
            "--store-keeper",
            "--sock",
            sock.to_str().unwrap(),
            "--graph",
            graph.to_str().unwrap(),
            "--session",
            "census-walk",
        ],
    )
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .spawn()
    .expect("spawn keeper");
    wait_for_socket(&sock);

    let rows = fno_agent::census::census().await;
    let mine: Vec<&Value> = rows
        .iter()
        .filter(|r| r["component"] == "store-keeper" && r["sock"] == sock.display().to_string())
        .collect();
    assert_eq!(
        mine.len(),
        1,
        "our keeper is one row: {}",
        serde_json::to_string(&rows).unwrap_or_default()
    );
    let row = mine[0];
    assert_eq!(row["verdict"], "current", "self-report classifies: {row}");
    assert_eq!(row["evidence"], "build self-report");
    assert_eq!(
        row["sock"],
        sock.display().to_string(),
        "the restart leg cycles by this sock"
    );
    assert_eq!(row["on_restart"], "cycles; the next read respawns it");
    assert!(row["pid"].is_u64(), "the row names the pid");
    // The census answers a real RPC through the same socket.
    let mut stream = UnixStream::connect(&sock).unwrap();
    let reply = rpc(&mut stream, 1, "read", json!({}));
    assert_eq!(reply["ok"], true);
    // Reap: a dropped Child is not a killed one, and the runner's orphan
    // cleanup fails the whole job on a surviving lane child.
    let _ = keeper.kill();
    let _ = keeper.wait();
}

/// One leftover terminal row on a running pid with no start token once
/// answered the whole reading with an error and exit 4. The row is named and
/// every other figure still prints.
#[test]
#[allow(clippy::disallowed_methods)]
fn footprint_names_a_tokenless_terminal_row_and_still_reads() {
    let home = short_home("unjudged");
    let mut child = std::process::Command::new("/bin/sleep")
        .arg("120")
        .spawn()
        .expect("spawn the leftover pid");
    let registry = json!({"schema_version": 3, "agents": [{
        "name": "leftover-row",
        "provider": "claude",
        "harness": "claude",
        "cwd": "/tmp",
        "status": "exited",
        "pid": child.id(),
        "created_at": "2026-05-27T00:00:00Z",
        "log_path": null,
    }]});
    std::fs::write(home.join("registry.json"), registry.to_string()).unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_fno-agent"))
        .args(["census", "--cause", "--json"])
        .env_clear()
        .env("HOME", &home)
        .env("FNO_AGENT_HOME", &home)
        .env("PATH", "/usr/bin:/bin")
        .envs(fno_agent::test_run::self_owner_env())
        .output()
        .unwrap();
    let pid = child.id();
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&home);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stdout}{stderr}");
    let payload: Value = serde_json::from_slice(&out.stdout).expect("JSON payload");
    let at = |path: &str| payload.pointer(path).cloned().unwrap_or_default();
    assert!(at("/fleet_cpu_cores").is_number(), "{payload}");
    assert_eq!(at("/unjudged_rows/0/name"), "leftover-row", "{payload}");
    assert_eq!(at("/unjudged_rows/0/pid"), pid, "{payload}");
    let gap = at("/attribution_gap").to_string();
    assert!(gap.contains("leftover-row"), "{payload}");
}
