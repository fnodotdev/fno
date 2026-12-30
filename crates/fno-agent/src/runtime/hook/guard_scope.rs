//! `fno-agent hook guard-scope --root <dir>` - whether the shell write guard
//! owns this checkout for this session. The PreToolUse payload arrives on
//! stdin. One answer line: `deny`, `open`, or `unreadable<TAB><path>`.
//! `hooks/lib/guard-scope.sh` opens the guard on a clean `open` only, so
//! every other outcome keeps the refusal.

use crate::backlog::tracking::{chosen, governed, Choice};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize, Default)]
#[serde(default)]
struct Caller {
    session_id: Option<String>,
    #[serde(rename = "conversationId")]
    conversation_id: Option<String>,
    cwd: Option<String>,
}

pub fn run(args: &[String]) -> i32 {
    let root = match args {
        [flag, dir] if flag == "--root" => Path::new(dir),
        _ => {
            eprintln!("fno-agent hook guard-scope: usage: hook guard-scope --root <dir>");
            return 2;
        }
    };
    let env = |key: &str| std::env::var(key).ok().filter(|v| !v.is_empty());
    super::emit_line(&answer(root, &super::read_stdin(), &env));
    0
}

fn answer(root: &Path, payload: &str, env: &dyn Fn(&str) -> Option<String>) -> String {
    match chosen(root) {
        Choice::On => return "deny".to_string(),
        Choice::Unreadable(path) => return format!("unreadable\t{}", path.display()),
        Choice::Off => {}
    }
    let caller: Caller = serde_json::from_str(payload.trim()).unwrap_or_default();
    let session = caller
        .session_id
        .or(caller.conversation_id)
        .filter(|s| !s.is_empty())
        .or_else(|| env("CLAUDE_CODE_SESSION_ID"))
        .or_else(|| env("CODEX_THREAD_ID"))
        .unwrap_or_default();
    // The hosted wires name themselves. Claude and codex share a payload
    // shape, and codex's PreToolUse command sets no marker of its own, so
    // there the id's shape names the harness.
    let harness = env("FNO_HOOK_HARNESS")
        .or_else(|| env("FNO_PLATFORM").filter(|p| p == "codex" || p == "gemini"))
        .or_else(|| crate::identity::harness_of_session_id(&session).map(str::to_string))
        .unwrap_or_else(|| "claude".to_string());
    let cwd = caller.cwd.as_deref().map_or(root, Path::new);
    let home = crate::paths::AgentsHome::from_env();
    // `governed` reads a registry it cannot load as "no role". Here that is
    // no answer, so it refuses. A missing file loads as an empty registry.
    if crate::state::load_registry(&home.registry_json()).is_err()
        || governed(home.root(), &harness, &session, cwd)
    {
        "deny".to_string()
    } else {
        "open".to_string()
    }
}
