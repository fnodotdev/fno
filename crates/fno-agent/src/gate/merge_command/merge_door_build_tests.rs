use super::*;

#[test]
fn every_receipt_names_the_bytes_that_ran_the_merge() {
    let mut flow = FlowResult::new();
    emit(&mut flow, 284, "merged", "a819d7de9e", "merge", false, None);
    let build = &flow.receipt.as_ref().expect("receipt")["merge_door_build"];
    assert_eq!(build["git_rev"].as_str(), Some(env!("FNO_AGENT_GIT_REV")));
    assert_eq!(
        build["crates_rev"].as_str(),
        Some(env!("FNO_AGENT_CRATES_REV"))
    );
    assert_eq!(
        build["dirty"].as_bool(),
        Some(env!("FNO_AGENT_GIT_DIRTY") == "1")
    );
}
