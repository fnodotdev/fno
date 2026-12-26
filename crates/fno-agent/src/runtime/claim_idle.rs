use crate::claims::ClaimRecord;
use std::path::Path;

pub(crate) fn shared_host_idle(
    rec: &ClaimRecord,
    session: Option<&str>,
    codex_root: Option<&Path>,
    now: i64,
) -> bool {
    if !(rec.key.starts_with("node:") || rec.key.starts_with("task:"))
        || crate::claims::pid_dies_with_session(rec.harness.as_deref())
        || rec.holder.starts_with("spawn-handover:")
        || rec.holder.starts_with("spawn-gate:")
    {
        return false;
    }
    let Some(session) = session.filter(|s| !s.is_empty()) else {
        return false;
    };
    let activity = match rec
        .harness
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("codex") => {
            let Some(path) = crate::codex_store::codex_rollout_path(codex_root, session) else {
                return false;
            };
            let Some((activity, open)) = crate::codex_watch::quiet::claim_activity(&path, now)
            else {
                return false;
            };
            if open {
                return false;
            }
            activity
        }
        Some("opencode") => {
            let Some(activity) = crate::opencode_transcript::opencode_session_time_updated(session)
            else {
                return false;
            };
            activity as i64
        }
        _ => return false,
    };
    activity > 0 && crate::awake_idle_secs(activity, now) > crate::gc::SKILL_IDLE_RETIRE_SECS
}
