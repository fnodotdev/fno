use super::*;
use crate::state::{InsideLegReport, ObservedPosture, RegistryEntry};

fn teamed_row(sandbox: Option<&str>, mode: Option<&str>) -> RegistryEntry {
    RegistryEntry {
        role_level: Some(1),
        sandbox_posture: sandbox.map(str::to_string),
        requested_permission_mode: mode.map(str::to_string),
        ..Default::default()
    }
}

fn observed(row: &mut RegistryEntry, sandbox: &str, approval: &str) {
    let mut report = InsideLegReport::default();
    report.posture = Some(ObservedPosture::observed(sandbox, approval));
    row.inside_leg = Some(report);
}

#[test]
fn fold_judges_drift_only_from_both_halves_and_lines_print_both() {
    // Drift is provable only when the baseline and an observed sandbox
    // both exist and differ; either half missing reads unproven. The
    // baseline is the RESOLVED sandbox (server camel spelling,
    // normalized) when the row carries one, else the recorded request.
    let mut row = teamed_row(Some("danger-full-access"), Some("yolo"));
    assert_eq!(fold(&row).unwrap()["drifted"], false);
    observed(&mut row, "workspace-write", "never");
    assert_eq!(fold(&row).unwrap()["drifted"], true);
    // The same observation against a row whose request RESOLVED as
    // workspace-write reads undrifted: the lead ran as teamed.
    let mut resolved = teamed_row(Some("danger-full-access"), Some("yolo"));
    resolved.resolved_sandbox = Some("workspaceWrite".to_string());
    observed(&mut resolved, "workspace-write", "never");
    let out = fold(&resolved).unwrap();
    assert_eq!(out["drifted"], false);
    assert_eq!(out["baseline_sandbox"], "workspace-write");
    let mut no_baseline = teamed_row(None, None);
    observed(&mut no_baseline, "workspace-write", "never");
    assert_eq!(fold(&no_baseline).unwrap()["drifted"], false);
    let mut same = teamed_row(Some("workspace-write"), None);
    observed(&mut same, "workspace-write", "on-request");
    let out = fold(&same).unwrap();
    assert_eq!(out["drifted"], false);
    assert_eq!(out["observed"], "workspace-write:on-request");

    let readings = |ok: bool, value: Value| {
        vec![if ok {
            Reading::took("posture", value)
        } else {
            Reading::failed("posture", "registry unreadable".into())
        }]
    };
    let drifted = lines(&readings(true, fold(&row).unwrap()));
    assert!(drifted[0]
        .starts_with("POSTURE DRIFT: teamed sandbox danger-full-access, observed workspace-write"));
    let calm = lines(&readings(true, fold(&same).unwrap()));
    assert_eq!(
        calm[0],
        "posture: mode -, sandbox workspace-write, observed workspace-write:on-request"
    );
    let failed = lines(&readings(false, Value::Null));
    assert_eq!(
        failed.first().map(String::as_str),
        Some("READER FAILED posture: registry unreadable")
    );
}
