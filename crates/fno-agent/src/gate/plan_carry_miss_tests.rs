use super::*;

#[test]
fn a_missing_or_lost_plan_comes_from_the_carrier_before_any_refusal() {
    let args = parse_args(&[]).unwrap_or_else(|_| unreachable!());
    let dir = tempfile::tempdir().unwrap();
    let plan = dir.path().join("p.md");
    let plan_s = plan.to_str().unwrap().to_string();
    let fetch_writes =
        |_: &str, _: &str| -> Result<Option<String>, crate::plan_carry::PlanCarryError> {
            std::fs::write(&plan, "---\nstatus: ready\n---\n").unwrap();
            Ok(Some(plan_s.clone()))
        };
    // A dangling pointer: the carrier writes the file and init proceeds.
    let node = serde_json::json!({"id": "x-1", "plan_path": plan_s});
    let got = resolve_plan_pointer_stage(&args, Some(&node), dir.path(), &fetch_writes);
    assert!(matches!(got, Ok(Some(_))));
    // A null pointer with a carrier row binds the carrier's path.
    std::fs::remove_file(&plan).unwrap();
    let node = serde_json::json!({"id": "x-1", "plan_path": null});
    let got = resolve_plan_pointer_stage(&args, Some(&node), dir.path(), &fetch_writes);
    assert!(matches!(got, Ok(Some(_))));
    // No copy anywhere: the refusal says so.
    std::fs::remove_file(&plan).unwrap();
    let node = serde_json::json!({"id": "x-1", "plan_path": plan_s});
    let none = |_: &str, _: &str| -> Result<Option<String>, crate::plan_carry::PlanCarryError> {
        Err(crate::plan_carry::PlanCarryError::NoPlanPushed)
    };
    let Err(fail) = resolve_plan_pointer_stage(&args, Some(&node), dir.path(), &none) else {
        panic!("a plan absent everywhere must refuse");
    };
    assert!(
        fail.message.contains("no host pushed a plan"),
        "{}",
        fail.message
    );
}
