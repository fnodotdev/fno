use super::*;

// The measured marker lines, with a SYNTHETIC id: the URL is assembled
// at runtime so no real session address ships in the repo.
fn view_url(id: &str) -> String {
    format!("View: https://claude.ai/code/{id}?from=cli&m=0")
}

fn sample_for(id: &str) -> String {
    format!(
        "Created cloud session: probe title\n{}\nResume with: claude --teleport {id}\n",
        view_url(id)
    )
}

/// One table owns every parse contract: the measured markers, the same
/// markers ANSI-dressed the way the pty prints them, the URL-path belt
/// for a CLI that drops the Resume line, and the refusal when no id
/// survives at all (the spawn refuses rather than mint a phantom row).
#[test]
fn parse_create_output_contracts() {
    let id = "session_SYNTH0001";
    let plain = parse_create_output(&sample_for(id), "session_").expect("parses");
    assert_eq!(plain.session_id, id);
    assert_eq!(plain.title.as_deref(), Some("probe title"));
    // The belt stores the bare URL: the "View: " label is the CLI's
    // decoration, not part of the address.
    assert_eq!(
        plain.view_url.as_deref(),
        Some(format!("https://claude.ai/code/{id}?from=cli&m=0").as_str())
    );

    let dressed = "\x1b[1mCreated cloud session:\x1b[0m probe title\n\x1b[38;2;9;9;9mResume with: claude --teleport session_SYNTH0003\x1b[0m\n";
    let dressed = parse_create_output(dressed, "session_").expect("parses");
    assert_eq!(dressed.session_id, "session_SYNTH0003");
    assert_eq!(dressed.title.as_deref(), Some("probe title"));

    let url_only = format!(
        "Created cloud session: t\n{}\n",
        view_url("session_SYNTH0002")
    );
    let fallback = parse_create_output(&url_only, "session_").expect("parses");
    assert_eq!(fallback.session_id, "session_SYNTH0002");

    assert!(parse_create_output("Created cloud session: t\n", "session_").is_none());

    // The packaged mail argv: the contract row's follow-up renders with
    // its message and session-id holes filled.
    let contract =
        crate::harness_capabilities::HarnessContract::packaged().expect("packaged contract");
    let caps = contract.capabilities("claude").expect("claude row");
    let arm = caps.cloud.as_ref().expect("the claude cloud row");
    assert_eq!(
        render_holes(
            &arm.followup,
            &[("message", "hello"), ("session_id", "session_z")],
        ),
        vec![
            "claude".to_string(),
            "-p".to_string(),
            "hello".to_string(),
            "--cloud".to_string(),
            "session_z".to_string(),
        ]
    );
}

// The collision gate's contracts, over the shared idle-spare fixture.

use crate::spawn::test_spare::{fake_spare_process as spawn_fake_spare, spare_row};

/// A name held only by an idle spare passes the gate, and the gate has
/// already reclaimed the row: the create that follows never burns a
/// cloud session on a refusal.
#[cfg(unix)]
#[test]
fn a_spare_held_name_passes_the_gate_and_reclaims_before_the_create() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let sock = temp.path().join("pool").join("c.claim.sock");
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    std::fs::write(&sock, b"").unwrap();
    let mut spare = spawn_fake_spare(&sock);
    let mut row = spare_row("t-cloud-spare", spare.id());
    row.harness_session_id = Some("session_SYNTH0009".into());
    update_registry(&home.registry_json(), |reg| reg.entries.push(row)).unwrap();
    assert!(
        collision_gate(&home, "t-cloud-spare").is_none(),
        "the door must proceed over a spare-held name"
    );
    assert!(
        load_registry(&home.registry_json())
            .unwrap()
            .find("t-cloud-spare")
            .is_none(),
        "the spare's row must be reclaimed before the create runs"
    );
    spare.kill().unwrap();
    spare.wait().unwrap();
}

/// A live working holder refuses at the gate with the shared line:
/// holder pid and the way out, the row kept, nothing launched.
#[cfg(unix)]
#[test]
fn a_live_holder_refuses_at_the_gate_before_any_create() {
    let temp = tempfile::tempdir().unwrap();
    let home = AgentsHome::at(temp.path().join("agents"));
    let mut worker = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    update_registry(&home.registry_json(), |reg| {
        reg.entries.push(spare_row("t-cloud-live", worker.id()))
    })
    .unwrap();
    let outcome = collision_gate(&home, "t-cloud-live").expect("the door must refuse");
    assert_eq!(outcome.exit_code, 2);
    assert!(
        outcome
            .stderr
            .contains(&format!("holder pid {}", worker.id())),
        "{}",
        outcome.stderr
    );
    assert!(
        outcome.stderr.contains("fno agent session rm t-cloud-live"),
        "{}",
        outcome.stderr
    );
    assert!(
        load_registry(&home.registry_json())
            .unwrap()
            .find("t-cloud-live")
            .is_some(),
        "the refusal keeps the holder's row"
    );
    worker.kill().unwrap();
    worker.wait().unwrap();
}
