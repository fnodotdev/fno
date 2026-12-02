use super::*;

#[test]
fn absent_posture_refuses_on_a_recomputed_row() {
    let row = json!({"coverage": "covered"});
    assert_eq!(
        posture_refusal(&row, true).unwrap(),
        "review posture unknown: a fresh coverage recompute resolved no \
review.posture, so the ladder cannot answer what review the rung demands. \
Remedy: refresh the fno-agent binary (`fno doctor update`) and re-run the \
merge"
    );
}
