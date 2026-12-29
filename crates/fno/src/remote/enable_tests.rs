use super::super::tailnet::{Backend, FakeTailnet};
use super::*;
use serde_json::json;

#[derive(Default)]
struct FakeGateway {
    installed: bool,
    beat: Option<u64>,
    /// The beat an install brings up.
    comes_up: Option<u64>,
    installs: usize,
}

impl Gateway for FakeGateway {
    fn port(&self) -> u16 {
        DEFAULT_PORT
    }
    fn installed(&self) -> bool {
        self.installed
    }
    fn install(&mut self) -> Result<String, GatewayError> {
        self.installs += 1;
        self.installed = true;
        self.beat = self.comes_up;
        Ok("installed".into())
    }
    fn uninstall(&mut self) -> Result<String, GatewayError> {
        self.installed = false;
        self.beat = None;
        Ok("uninstalled".into())
    }
    fn beat_age_secs(&self) -> Option<u64> {
        self.beat
    }
    fn probe(&self) -> Result<(), GatewayError> {
        Ok(())
    }
}

#[derive(Default)]
struct FakeSinks(Vec<Value>);

impl Sinks for FakeSinks {
    fn rows(&mut self) -> Result<Vec<Value>, SinkError> {
        Ok(self.0.clone())
    }
    fn write(&mut self, rows: &[Value]) -> Result<(), SinkError> {
        self.0 = rows.to_vec();
        Ok(())
    }
}

const NAME: &str = "mac.tail1.ts.net";

// Enable installs once, a second run changes nothing and prints the same
// address, and --off takes away only what enable added.
#[test]
fn enable_runs_twice_and_off_undoes_it() {
    let mut tailnet = FakeTailnet::up(NAME);
    let board = Route {
        path: "/".into(),
        port: 8722,
    };
    tailnet.routes.push(board.clone());
    let mut gateway = FakeGateway {
        comes_up: Some(0),
        ..Default::default()
    };
    let mut sinks = FakeSinks::default();

    let first = enable(&mut tailnet, &mut gateway, &mut sinks);
    assert_eq!(first.state, RemoteState::Running);
    assert_eq!(first.changes.len(), 2, "{:?}", first.changes);
    let second = enable(&mut tailnet, &mut gateway, &mut sinks);
    assert_eq!(second.state, RemoteState::Running);
    assert!(second.changes.is_empty(), "{:?}", second.changes);
    assert_eq!((gateway.installs, tailnet.installs), (1, 1));
    assert_eq!(first.url, second.url);
    assert_eq!(
        first.url.as_deref(),
        Some("https://mac.tail1.ts.net/gateway")
    );

    let off = disable(&mut tailnet, &mut gateway);
    assert_eq!(off.state, RemoteState::Disabled);
    assert_eq!(tailnet.routes, [board]);
}

// Each broken step reads as its own state and names its fix, from status
// and from enable alike; enable installs nothing before Tailscale is ready.
#[test]
fn each_broken_step_names_its_state_and_fix() {
    let on = || FakeGateway {
        installed: true,
        beat: Some(5),
        ..Default::default()
    };
    let routed = || {
        let mut t = FakeTailnet::up(NAME);
        t.routes.push(want(&on()));
        t
    };
    let backend = |backend| {
        let mut t = routed();
        t.status.as_mut().unwrap().backend = backend;
        t
    };
    let mut no_cert = routed();
    no_cert.status.as_mut().unwrap().certificate = false;
    let mut absent = routed();
    absent.status = None;
    let dead = FakeGateway {
        beat: Some(9_999),
        ..on()
    };
    let cases = [
        (
            backend(Backend::NeedsLogin),
            on(),
            RemoteState::NeedsLogin,
            "tailscale up",
        ),
        (
            backend(Backend::NeedsMachineAuth),
            on(),
            RemoteState::NeedsTailnetApproval,
            "admin/machines",
        ),
        (no_cert, on(), RemoteState::Degraded, "admin/dns"),
        (absent, on(), RemoteState::Failed, "tailscale status"),
        (routed(), dead, RemoteState::Failed, "remote enable"),
        (
            FakeTailnet::up(NAME),
            on(),
            RemoteState::Degraded,
            "remote enable",
        ),
    ];
    for (mut tailnet, gateway, state, fix) in cases {
        let report = status(&mut tailnet, &gateway);
        assert_eq!(report.state, state, "{report:?}");
        let problem = report.problem.unwrap();
        assert!(problem.fix.contains(fix), "{problem:?}");
    }

    let mut fresh = FakeGateway::default();
    let mut signed_out = backend(Backend::NeedsLogin);
    let report = enable(&mut signed_out, &mut fresh, &mut FakeSinks::default());
    assert_eq!(report.state, RemoteState::NeedsLogin);
    assert_eq!(fresh.installs, 0);

    // A gateway that never reports is a failure, not a slow start.
    let mut up = FakeTailnet::up(NAME);
    let report = enable(&mut up, &mut fresh, &mut FakeSinks::default());
    assert_eq!((report.state, fresh.installs), (RemoteState::Failed, 1));
    assert!(up.routes.is_empty(), "{:?}", up.routes);
}

// A rename moves the ntfy page address to the live name and leaves every
// other address alone; a loopback name is refused.
#[test]
fn a_rename_repairs_the_ntfy_page_address() {
    let rows = vec![
        json!({"type": "ntfy", "topic": "t", "view_base_url": "https://old.tail1.ts.net:8443/b"}),
        json!({"type": "ntfy", "view_base_url": "https://board.example.com"}),
        json!({"type": "telegram", "view_base_url": "https://old.tail1.ts.net"}),
    ];
    let mut sinks = FakeSinks(rows.clone());
    let line = repair_sinks(&mut sinks, NAME).unwrap();
    assert!(line.contains(NAME), "{line}");
    let mut moved = rows.clone();
    if let Some(row) = moved.first_mut() {
        *row = json!({"type": "ntfy", "topic": "t", "view_base_url": "https://mac.tail1.ts.net:8443/b"});
    }
    assert_eq!(sinks.0, moved);
    assert_eq!(repair_sinks(&mut sinks, NAME), None);

    let mut sinks = FakeSinks(rows.clone());
    let line = repair_sinks(&mut sinks, "localhost").unwrap();
    assert!(line.contains("loopback"), "{line}");
    assert_eq!(sinks.0, rows);
}
