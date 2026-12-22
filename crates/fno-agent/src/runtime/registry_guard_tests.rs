use super::*;
use crate::AgentStatus;
use std::path::PathBuf;

fn inputs(target: &Path, loss: LiveLoss) -> GuardInputs<'_> {
    GuardInputs {
        target,
        home: Some(OsStr::new("/home/operator")),
        cfg_test: false,
        pytest_current_test: false,
        hermetic_claim: false,
        row_loss_override: false,
        loss,
    }
}

fn shared_target() -> PathBuf {
    Path::new("/home/operator")
        .join(".fno")
        .join("agents")
        .join("registry.json")
}

/// The guard over a real before/after pair on the shared root.
fn guard(
    before: &[RegistryEntry],
    after: &[RegistryEntry],
    declared: &BTreeSet<String>,
) -> Result<(), String> {
    check(inputs(&shared_target(), live_loss(before, after, declared)))
}

fn fleet(n: usize) -> Vec<RegistryEntry> {
    (0..n)
        .map(|i| RegistryEntry {
            name: format!("t-s{i}"),
            harness_session_id: Some(format!("s{i}")),
            status: AgentStatus::Live,
            ..Default::default()
        })
        .collect()
}

const MASS_DROP: LiveLoss = LiveLoss {
    before_live: 33,
    after_live: 1,
    lost: 32,
};

#[test]
fn a_cargo_test_process_refuses_the_shared_root() {
    let target = shared_target();
    let err = check(GuardInputs {
        cfg_test: true,
        ..inputs(&target, MASS_DROP)
    })
    .unwrap_err();
    assert!(err.contains("test or probe marker"), "{err}");
    assert!(err.contains("FNO_AGENT_HOME"), "{err}");
}

#[test]
fn the_override_admits_a_deliberate_drop() {
    let target = shared_target();
    assert!(check(GuardInputs {
        row_loss_override: true,
        ..inputs(&target, MASS_DROP)
    })
    .is_ok());
}

#[test]
fn a_status_flip_to_exited_is_not_loss() {
    let before = fleet(96);
    let mut after = before.clone();
    for e in after.iter_mut().take(74) {
        e.status = AgentStatus::Exited;
    }
    assert!(guard(&before, &after, &BTreeSet::new()).is_ok());
}

#[test]
fn a_fixture_replacing_the_fleet_refuses() {
    let mut fixture = fleet(1);
    fixture[0].harness_session_id = Some("fixture".into());
    let err = guard(&fleet(5), &fixture, &BTreeSet::new()).unwrap_err();
    assert!(err.contains("drops live rows from 5 to 1"), "{err}");
    assert!(err.contains(ROW_LOSS_OVERRIDE_ENV), "{err}");
}

#[test]
fn one_live_row_loss_is_below_the_majority_guard_threshold() {
    let before = fleet(1);
    let replacement = fleet(1)
        .into_iter()
        .map(|mut entry| {
            entry.harness_session_id = Some("replacement".into());
            entry
        })
        .collect::<Vec<_>>();
    assert!(guard(&before, &replacement, &BTreeSet::new()).is_ok());
}

#[test]
fn declared_retirements_are_not_loss() {
    let before = fleet(96);
    let after = &before[54..];
    assert!(guard(&before, after, &BTreeSet::new()).is_err());
    let declared = before[..54].iter().map(|e| e.name.clone()).collect();
    assert!(guard(&before, after, &declared).is_ok());
}
