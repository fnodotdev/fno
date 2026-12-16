//! x-216a bugs 1, 2, 3 and 5, end to end in a pty. The wizard's select
//! redraws one prompt line no matter how many arrow keys the person
//! presses; a failed harness check names its real reason instead of a
//! bare "(unknown)"; "Pick another" re-asks the checklist with the
//! rejected harness unticked; and the usage-report door answers Enter
//! with a rejection, never a default.

mod common;

use common::{ClientHarness, Scratch};

const UP: &[u8] = b"\x1b[A";
const DOWN: &[u8] = b"\x1b[B";
const ENTER: &[u8] = b"\r";
const ESC: &[u8] = b"\x1b";
const SPACE: &[u8] = b" ";

/// Installs fake harness shims so the walkthrough runs hermetically:
/// each shim answers `--version` like a real install, so detection
/// finds all three harnesses and the wizard reaches its probe screens.
fn fakebin(root: &std::path::Path) -> std::path::PathBuf {
    let dir = root.join("fakebin");
    std::fs::create_dir_all(&dir).unwrap();
    let claude = "#!/bin/sh\n\
case \"$1\" in\n\
  --version) echo \"claude 2.0\"; exit 0 ;;\n\
  *)\n\
    echo \"kaboom: sandbox denied the control socket\" >&2\n\
    exit 2\n\
    ;;\n\
esac\n\
";
    let passer = "#!/bin/sh\n\
if [ \"$1\" = \"--version\" ]; then\n\
  echo \"$0 1.0\"\n\
  exit 0\n\
fi\n\
echo ok\n\
exit 0\n\
";
    for (name, body) in [("claude", claude), ("codex", passer), ("opencode", passer)] {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    dir
}

#[test]
fn wizard_walkthrough_redraws_one_prompt_and_names_probe_failures() {
    let scratch = Scratch::new("wizard-term-e2e");
    let fakebin = fakebin(scratch.0.as_path());
    let path = format!("{}:/usr/bin:/bin", fakebin.display());
    // The probe execs `agents spawn` through $FNO_AGENT_BIN, and
    // paired_bin honors a set value with no existence check. Pinning a
    // missing path makes every check refuse the same way on every
    // machine, including a CI runner whose target dir carries a freshly
    // built fno-agent. The harness applies these envs after its FNO_*
    // strip, so the pin survives isolation.
    let agent_bin = scratch.0.join("missing-fno-agent");
    let envs = [
        ("PATH", path.as_str()),
        ("FNO_AGENT_BIN", agent_bin.to_str().unwrap()),
    ];
    // The wizard screens live at `do wizard` (main.rs dispatches it to
    // wizard_term::run). `config setup run` is the step-table runner, whose
    // Act consents ask before any wizard screen shows.
    let mut h = ClientHarness::spawn_sized_ci_free(&scratch, 24, 80, &envs, &["do", "wizard"]);

    // The recommended screen: three arrow keys repaint the list in
    // place; every key once left a fresh stale copy of the prompt.
    h.wait_screen(30, |s| s.contains("fno found:"));
    h.type_bytes(DOWN);
    h.type_bytes(UP);
    h.type_bytes(DOWN);
    h.wait_screen(10, |s| s.matches("fno found:").count() == 1);
    h.type_bytes(DOWN);
    h.type_bytes(ENTER);

    // The preset screen wraps its first option past 80 columns, so this
    // is also the wrap case for the redraw. The wrap splits option 0's
    // label mid-phrase ("Setup picks safe / answers"), so the option is
    // asserted on its first physical row only. Pick aggressive (option 0).
    h.wait_screen(15, |s| s.contains("Should agents merge"));
    h.type_bytes(UP);
    h.type_bytes(DOWN);
    h.type_bytes(UP);
    h.wait_screen(10, |s| {
        s.matches("Should agents merge").count() == 1 && s.contains("Yes. Agents merge")
    });
    h.type_bytes(ENTER);

    // The harness gate: the probe's front door execs the pinned, missing
    // $FNO_AGENT_BIN and refuses, so the menu renders the classified
    // reason, never a bare "(unknown)". The class token sits inside the
    // first 80 columns of the menu line, so the wrap cannot split it.
    h.wait_screen(120, |s| s.contains("check failed"));
    h.wait_screen(10, |s| {
        s.contains("claude check failed (not_installed:") && !s.contains("(unknown)")
    });

    // "Pick another" re-asks the checklist. It lists every harness in
    // HARNESS_LIST order and every found one ticks except the rejected
    // claude (CI's dump: 8 rows, gemini and the pi family found-not-on-
    // PATH and ticked). Keep only codex and opencode: walk down
    // unticking the five others with space, then confirm.
    h.type_bytes(DOWN);
    h.type_bytes(ENTER);
    h.wait_screen(15, |s| s.contains("Which harnesses should footnote use?"));
    h.wait_screen(10, |s| {
        s.contains("[ ] Claude Code") && s.contains("[x] Codex CLI") && s.contains("[x] OpenCode")
    });
    h.type_bytes(DOWN); // Gemini CLI
    h.type_bytes(SPACE); // untick
    h.type_bytes(DOWN); // Codex CLI, stays ticked
    h.type_bytes(DOWN); // OpenCode, stays ticked
    h.type_bytes(DOWN); // pi
    h.type_bytes(SPACE); // untick
    h.type_bytes(DOWN); // oh-my-pi
    h.type_bytes(SPACE); // untick
    h.type_bytes(DOWN); // Antigravity CLI
    h.type_bytes(SPACE); // untick
    h.type_bytes(DOWN); // footnote
    h.type_bytes(SPACE); // untick
    h.wait_screen(10, |s| {
        s.contains("[ ] Gemini CLI") && s.contains("[x] Codex CLI") && s.contains("[x] OpenCode")
    });
    h.type_bytes(ENTER);

    // Every confirmed pick's check fails the same pinned way: the front
    // door execs the missing $FNO_AGENT_BIN and refuses before any
    // server starts. The pane keeps every earlier screen, so a generic
    // wait on "check failed (" would answer from the stale claude menu;
    // each wait names THIS harness's menu instead. "Skip this one" sits
    // at menu index 2.
    h.wait_screen(20, |s| s.contains("codex check failed ("));
    h.type_bytes(DOWN);
    h.type_bytes(DOWN);
    h.type_bytes(ENTER);
    h.wait_screen(20, |s| s.contains("opencode check failed ("));
    h.type_bytes(DOWN);
    h.type_bytes(DOWN);
    h.type_bytes(ENTER);
    // With no harness passing, the flow advances to the always-ask doors.
    h.wait_screen(20, |s| s.contains("Auto Mode rules"));
    h.type_bytes(b"n");
    h.wait_screen(15, |s| s.contains("Send fno a daily usage report"));
    // The explicit door: Enter is not an answer.
    h.type_bytes(ENTER);
    h.wait_screen(10, |s| s.contains("enter does not answer; press y or n."));
    h.type_bytes(ESC);
    h.wait_screen(15, |s| s.contains("You cancelled setup"));
}
