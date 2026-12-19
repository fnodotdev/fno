use super::*;
use std::cell::Cell;
use std::os::unix::process::ExitStatusExt;
use std::process::Output;

/// One mux read with canned `tab ls --json` output; counts the calls so
/// the paneless fast path proves it spawns nothing.
struct FakeMux {
    stdout: &'static str,
    fail: bool,
    calls: Cell<u32>,
}

impl FakeMux {
    fn answering(stdout: &'static str) -> Self {
        Self {
            stdout,
            fail: false,
            calls: Cell::new(0),
        }
    }

    fn dead() -> Self {
        Self {
            stdout: "",
            fail: true,
            calls: Cell::new(0),
        }
    }
}

impl MuxCli for FakeMux {
    fn run(&self, _args: &[String], _env: &[(String, String)]) -> std::io::Result<Output> {
        self.calls.set(self.calls.get() + 1);
        if self.fail {
            return Err(std::io::Error::other("no server"));
        }
        Ok(Output {
            status: std::process::ExitStatus::from_raw(0),
            stdout: self.stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
        })
    }
}

/// The fleet shape the specimen recorded: the active tab holds one pane,
/// the inherited FNO_PANE names a pane of another workspace (or none at
/// all). The gate answers None and the flip injects nothing, so the
/// spawn stays on the settled thread lane.
#[test]
fn an_inherited_pane_outside_the_active_tab_keeps_the_thread_lane() {
    let mux = FakeMux::answering(r#"[{"tab_id":105,"name":null,"pane_ids":[1198],"active":true}]"#);
    let gate = seatable_caller_pane_in("main".into(), Some(1001), &mux);
    assert_eq!(gate, None);
    let mut params = Map::new();
    apply_pane_origin_default(&mut params, true, true, || gate);
    assert!(!params.contains_key("substrate"));
    assert!(!params.contains_key("split"));
    assert!(!params.contains_key("at"));
    assert_eq!(mux.calls.get(), 1);
}

/// A genuine in-pane caller: their pane is a leaf of the active tab, so
/// the flip fires unchanged and the worker seats beside them.
#[test]
fn a_pane_in_the_active_tab_still_flips() {
    let mux =
        FakeMux::answering(r#"[{"tab_id":105,"name":null,"pane_ids":[1198,7],"active":true}]"#);
    let gate = seatable_caller_pane_in("main".into(), Some(7), &mux);
    assert_eq!(gate, Some(7));
    let mut params = Map::new();
    apply_pane_origin_default(&mut params, true, true, || gate);
    assert_eq!(view_ptr(&params, "/substrate").as_deref(), Some("pane"));
    assert_eq!(view_ptr(&params, "/at").as_deref(), Some("7"));
}

/// An unanswerable mux is not evidence: the bare pane survives and
/// today's flip stands (the daemon can still seat it lazily).
#[test]
fn an_unanswerable_mux_keeps_todays_flip() {
    let mux = FakeMux::dead();
    let gate = seatable_caller_pane_in("main".into(), Some(1001), &mux);
    assert_eq!(gate, Some(1001));
}

/// A read that answers without an active row is also no evidence.
#[test]
fn a_read_without_an_active_row_keeps_todays_flip() {
    let mux =
        FakeMux::answering(r#"[{"tab_id":105,"name":null,"pane_ids":[1198],"active":false}]"#);
    let gate = seatable_caller_pane_in("main".into(), Some(1001), &mux);
    assert_eq!(gate, Some(1001));
}

/// A paneless caller never reaches the mux: the gate returns None with
/// zero subprocess calls (threads, scripts, CI stay free of the read).
#[test]
fn a_paneless_caller_runs_no_mux_read() {
    let mux = FakeMux::answering("[]");
    let gate = seatable_caller_pane_in("main".into(), None, &mux);
    assert_eq!(gate, None);
    assert_eq!(mux.calls.get(), 0);
}

fn view_ptr(params: &Map<String, Value>, pointer: &str) -> Option<String> {
    Value::Object(params.clone())
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_string)
}
