//! The leads a question can reach beyond this machine: the asker's recorded
//! parent and the leads other machines publish to the fleet map on the shared
//! primary. A machine that cannot read the map, or whose own bus stopped
//! beating, reaches no other machine and keeps the local ladder.

use crate::fleet_beacon::Fleet;
use crate::paths::AgentsHome;
use crate::territory::Team;
use serde::Deserialize;
use std::cell::{OnceCell, RefCell};

/// A machine silent for longer than this publishes no lead worth asking.
const MACHINE_GONE_SECS: i64 = 24 * 3600;

/// This machine's bus must have beaten this recently for a row to get to
/// another machine at all.
const BUS_FRESH_SECS: i64 = 300;

/// A live role on another machine's registry, as that machine published it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RemoteLead {
    pub team: Team,
    pub machine: String,
}

/// What an ask can reach that the local registry does not name.
#[derive(Debug, Default, Clone)]
pub(crate) struct Reach {
    /// The session the asker's registry row names as its starter. A claim by
    /// the spawn caller: it picks who is asked and grants nothing.
    pub parent: Option<String>,
    pub remote: Vec<RemoteLead>,
}

impl Reach {
    /// The parent, when it holds a lead role on its own machine's row: the
    /// local team first, else the published one. Never the asker itself.
    pub(crate) fn parent_lead<'a>(
        &'a self,
        local: &'a [Team],
        asker: Option<&str>,
    ) -> Option<(&'a Team, Option<&'a str>)> {
        let parent = self.parent.as_deref().filter(|p| Some(*p) != asker)?;
        let holds = |t: &&Team| t.holder_session.as_deref() == Some(parent);
        local.iter().find(holds).map(|t| (t, None)).or_else(|| {
            self.remote
                .iter()
                .find(|r| holds(&&r.team))
                .map(|r| (&r.team, Some(r.machine.as_str())))
        })
    }
}

/// The reach of an ask from `session`. An unreadable registry, map or bus
/// leaves the local ladder as it was.
pub(crate) fn read(home: &AgentsHome, session: Option<&str>, now: i64) -> Reach {
    let parent = session.and_then(|sid| {
        let registry = crate::state::load_registry(&home.registry_json()).ok()?;
        registry
            .entries
            .iter()
            .find(|r| r.harness_session_id.as_deref() == Some(sid))?
            .spawned_by_session
            .clone()
            .filter(|p| !p.is_empty() && p != sid)
    });
    Reach {
        parent,
        remote: published(home, now).unwrap_or_default(),
    }
}

/// What one read of the map answered.
type Published = Option<Vec<RemoteLead>>;

thread_local! {
    static PASS: RefCell<Option<OnceCell<Published>>> = const { RefCell::new(None) };
}

/// While this lives, the thread reads the map once, when a row first needs it.
/// A daemon pass places many rows, and each read costs several queries.
pub(crate) struct Pass;

pub(crate) fn one_pass() -> Pass {
    PASS.with(|pass| *pass.borrow_mut() = Some(OnceCell::new()));
    Pass
}

impl Drop for Pass {
    fn drop(&mut self) {
        PASS.with(|pass| *pass.borrow_mut() = None);
    }
}

/// The leads the other machines publish, `None` when this machine cannot
/// reach them.
pub(crate) fn published(home: &AgentsHome, now: i64) -> Published {
    PASS.with(|pass| match pass.borrow().as_ref() {
        Some(cell) => cell.get_or_init(|| read_map(home, now)).clone(),
        None => read_map(home, now),
    })
}

fn read_map(home: &AgentsHome, now: i64) -> Published {
    if !bus_beating(home, now) {
        return None;
    }
    let remote = crate::store_remote::configured().ok().flatten()?;
    let fleet = crate::fleet_beacon::read(&remote).ok()?;
    Some(leads_of(&fleet, &crate::claims::machine_id(), now))
}

/// The role-holding sessions of every other machine still heard from. A
/// machine past its fresh window is only unknown, so its leads stay until
/// [`MACHINE_GONE_SECS`], and the climb clock bounds the wait on them.
pub(crate) fn leads_of(fleet: &Fleet, own_machine: &str, now: i64) -> Vec<RemoteLead> {
    let heard = |machine: &str| {
        fleet
            .machines
            .iter()
            .any(|m| m.machine_id == machine && now - m.beat_at <= MACHINE_GONE_SECS)
    };
    fleet
        .sessions
        .iter()
        .filter(|s| s.machine_id != own_machine && heard(&s.machine_id))
        .filter_map(|s| {
            let (level, scope) = s.role.as_deref()?.strip_prefix('L')?.split_once(' ')?;
            let level: u8 = level.parse().ok()?;
            let scope = crate::territory::canonical_scope(scope);
            let session = s.session_id.clone().filter(|id| !id.is_empty())?;
            if scope.is_empty() {
                return None;
            }
            Some(RemoteLead {
                team: Team {
                    scope,
                    level,
                    holder: s.name.clone(),
                    holder_session: Some(session),
                },
                machine: s.machine_id.clone(),
            })
        })
        .collect()
}

#[derive(Deserialize)]
struct BusStatus {
    at: i64,
    last_error: Option<String>,
}

/// Whether this machine's question bus landed a beat lately.
pub(crate) fn bus_beating(home: &AgentsHome, now: i64) -> bool {
    let questions = crate::provider_cap::questions_path(home);
    questions
        .parent()
        .and_then(|root| std::fs::read_to_string(root.join("state/question_bus/status.json")).ok())
        .and_then(|text| serde_json::from_str::<BusStatus>(&text).ok())
        .is_some_and(|s| s.last_error.is_none() && now - s.at <= BUS_FRESH_SECS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fleet_beacon::{Machine, Session};

    /// Which published rows are a lead this machine can ask: a role, a live
    /// enough machine that is not this one, and a bus that beats.
    #[test]
    fn a_published_lead_needs_a_role_a_heard_machine_and_a_beating_bus() {
        let now = 1_000_000;
        let machine = |id: &str, age: i64| Machine {
            machine_id: id.to_string(),
            beat_at: now - age,
            ..Machine::default()
        };
        let session = |machine: &str, sid: &str, role: Option<&str>| Session {
            machine_id: machine.to_string(),
            name: sid.to_string(),
            session_id: Some(sid.to_string()),
            role: role.map(str::to_string),
            ..Session::default()
        };
        let fleet = Fleet {
            machines: vec![
                machine("fresh", 10),
                machine("asleep", 3_600),
                machine("gone", MACHINE_GONE_SECS + 1),
                machine("here", 10),
            ],
            sessions: vec![
                session("fresh", "s-1", Some("L2 x-a,x-b")),
                session("fresh", "s-worker", None),
                session("asleep", "s-2", Some("L1 proj")),
                session("gone", "s-3", Some("L1 proj")),
                session("here", "s-4", Some("L1 proj")),
            ],
            seat_error: None,
        };
        let found: Vec<_> = leads_of(&fleet, "here", now)
            .into_iter()
            .map(|l| (l.team.holder_session, l.team.level, l.machine))
            .collect();
        assert_eq!(
            found,
            vec![
                (Some("s-1".to_string()), 2, "fresh".to_string()),
                (Some("s-2".to_string()), 1, "asleep".to_string()),
            ]
        );

        let _root = crate::paths::DeclaredRoot::declare("remote-leads-bus");
        let home = AgentsHome::from_env();
        let status = crate::provider_cap::questions_path(&home)
            .parent()
            .map(|root| root.join("state/question_bus"))
            .unwrap();
        std::fs::create_dir_all(&status).unwrap();
        for (body, beating) in [
            (format!(r#"{{"at":{},"last_error":null}}"#, now - 10), true),
            (
                format!(r#"{{"at":{},"last_error":null}}"#, now - 3_600),
                false,
            ),
            (
                format!(r#"{{"at":{now},"last_error":"unreachable"}}"#),
                false,
            ),
        ] {
            std::fs::write(status.join("status.json"), &body).unwrap();
            assert_eq!(bus_beating(&home, now), beating, "{body}");
        }
    }
}
