use super::*;
use std::cell::RefCell;

/// A scripted world: every field answers its probe, and `calls` records
/// each bypass door the guard asked.
#[derive(Default)]
pub struct Fake {
    pub branch: Option<String>,
    pub node_ids: Vec<String>,
    pub in_flight: Option<Value>,
    pub stamps: PathBuf,
    pub stale_lock: Option<PathBuf>,
    pub calls: RefCell<Vec<String>>,
}

impl Probes for Fake {
    fn current_branch(&self) -> Option<String> {
        self.branch.clone()
    }
    fn branch_node_ids(&self, _head_ref: &str) -> Vec<String> {
        self.node_ids.clone()
    }
    fn in_flight(&self, _branch: &str) -> Option<Value> {
        self.in_flight.clone()
    }
    fn push_stamps_dir(&self) -> PathBuf {
        self.stamps.clone()
    }
    fn stale_index_lock(&self) -> Option<PathBuf> {
        self.stale_lock.clone()
    }
    fn emit_push_bypass(&self, _branch: &str) {
        self.calls.borrow_mut().push("bypass".to_string());
    }
}

pub fn bash(command: &str) -> Value {
    serde_json::json!({"tool_name": "Bash", "tool_input": {"command": command}})
}
