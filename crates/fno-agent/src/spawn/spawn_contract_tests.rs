use super::*;

fn session_request() -> SpawnRequest {
    SpawnRequest::new(
        SpawnOrigin::Session {
            parent: SessionRef {
                harness: "claude".into(),
                session_id: "0f0e7865-86b8-4a9e-8d99-6bd94b0ea9c9".into(),
                cwd: "/repo".into(),
            },
            invocation: None,
        },
        SpawnOwner::Session(SessionRef {
            harness: "claude".into(),
            session_id: "0f0e7865-86b8-4a9e-8d99-6bd94b0ea9c9".into(),
            cwd: "/repo".into(),
        }),
        SpawnHow::new("claude", "bg"),
        SpawnWork::new("w", "seed", "/repo"),
    )
}

fn daemon_request(owner: SpawnOwner) -> SpawnRequest {
    SpawnRequest::new(
        SpawnOrigin::NonSession {
            source: NonSessionSource::Daemon {
                exe: "fno-agent-daemon".into(),
                arm: "active-backlog".into(),
                cause: "ab".into(),
            },
        },
        owner,
        SpawnHow::new("claude", "headless"),
        SpawnWork::new("ab-w", "seed", "/repo"),
    )
}

#[test]
fn daemon_origin_without_mission_or_team_refuses() {
    for owner in [
        SpawnOwner::Operator {
            tty: "/dev/ttys001".into(),
        },
        SpawnOwner::TestRun {
            script: "t.sh".into(),
            run_id: "r1".into(),
        },
    ] {
        let err = validate(&daemon_request(owner)).expect_err("must refuse");
        assert!(matches!(err, SpawnError::MissingOwner(_)), "{err}");
        assert!(err.message().contains("mission or team owner"));
    }
}

#[test]
fn id_shape_attributed_to_wrong_harness_refuses() {
    let mut req = session_request();
    if let SpawnOrigin::Session { parent, .. } = &mut req.origin {
        // A codex UUIDv7 named as claude: the forgery shape.
        parent.session_id = "0198a7b8-86b8-7a9e-8d99-6bd94b0ea9c9".into();
    }
    let err = validate(&req).expect_err("must refuse");
    assert!(matches!(err, SpawnError::Contradiction(_)), "{err}");
}

#[test]
fn retired_sob_cause_refuses() {
    let req = SpawnRequest::new(
        SpawnOrigin::NonSession {
            source: NonSessionSource::Daemon {
                exe: "fno-agent-daemon".into(),
                arm: "blueprint".into(),
                cause: "sob".into(),
            },
        },
        SpawnOwner::Team {
            project: "fno".into(),
            scope: "epic".into(),
        },
        SpawnHow::new("claude", "headless"),
        SpawnWork::new("sob-w", "seed", "/repo"),
    );
    let err = validate(&req).expect_err("sob is retired");
    assert!(err.message().contains("sob is retired"), "{err}");
}
