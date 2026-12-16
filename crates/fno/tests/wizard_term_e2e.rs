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

/// Installs fake harness shims so the walkthrough runs hermetically.
/// The spawn probe shells out to fno-agent, which no scratch PATH
/// carries, so every harness check fails and names that reason.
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
    let envs = [("PATH", path.as_str())];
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
    // is also the wrap case for the redraw. Pick aggressive (option 0).
    h.wait_screen(15, |s| s.contains("Should agents merge"));
    h.type_bytes(UP);
    h.type_bytes(DOWN);
    h.type_bytes(UP);
    h.wait_screen(10, |s| {
        s.matches("Should agents merge").count() == 1
            && s.matches("Setup picks safe answers").count() == 1
    });
    h.type_bytes(ENTER);

    // The harness gate: the fake claude probe fails and the reason is
    // named, not "(unknown)".
    h.wait_screen(120, |s| s.contains("check failed"));
    h.wait_screen(10, |s| {
        s.contains("could not run fno-agent") && !s.contains("(unknown)")
    });

    // "Pick another" re-asks the checklist with claude unticked and the
    // other found harnesses ticked.
    h.type_bytes(DOWN);
    h.type_bytes(ENTER);
    h.wait_screen(15, |s| s.contains("Which harnesses should footnote use?"));
    h.wait_screen(10, |s| {
        s.contains("[ ] Claude Code") && s.contains("[x] Codex CLI") && s.contains("[x] OpenCode")
    });
    h.type_bytes(ENTER);

    // Every confirmed pick's check fails in this scratch: the spawn
    // probe needs fno-agent on PATH, which no scratch carries. Skip
    // each failure until the consents appear.
    for _ in 0..16 {
        let s = h.wait_screen(20, |s| {
            s.contains("Auto Mode rules") || s.contains("check failed (")
        });
        if s.contains("Auto Mode rules") {
            break;
        }
        h.type_bytes(DOWN);
        h.type_bytes(DOWN);
        h.type_bytes(ENTER);
    }
    h.type_bytes(b"n");
    h.wait_screen(15, |s| s.contains("Send fno a daily usage report"));
    // The explicit door: Enter is not an answer.
    h.type_bytes(ENTER);
    h.wait_screen(10, |s| s.contains("enter does not answer; press y or n."));
    h.type_bytes(ESC);
    h.wait_screen(15, |s| s.contains("You cancelled setup"));
}
