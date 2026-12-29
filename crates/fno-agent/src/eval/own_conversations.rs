//! The one switch for background readers that learn from a person's agent
//! conversations: the ones that keep the person's words, or that serve only
//! fno's own improvement. While it is off, none of them opens a conversation
//! fno has no part in. PRIVACY.md names each reader on both sides of the
//! switch.

use std::path::Path;

/// What an unset `user.learn_from_conversations` reads as.
pub(crate) const LEARN_FROM_CONVERSATIONS_DEFAULT: bool = false;

/// Proof that the switch is on. A gated reader's entry takes one, so a caller
/// that did not ask does not compile.
#[derive(Clone, Copy, Debug)]
pub struct Allowed(());

/// Read from the machine's own config only: a cloned repository's config file
/// never opens a person's conversations.
pub(crate) fn allowed() -> Option<Allowed> {
    let value = crate::agents_config::config_lookup_global(&["user", "learn_from_conversations"]);
    allowed_by(crate::agents_config::global_config_broken(), value.as_ref())
}

/// A file that does not read and a value of the wrong type are both off,
/// whatever the default is.
fn allowed_by(broken: bool, value: Option<&toml::Value>) -> Option<Allowed> {
    let on = match value {
        None => LEARN_FROM_CONVERSATIONS_DEFAULT,
        Some(value) => value.as_bool().unwrap_or(false),
    };
    (on && !broken).then_some(Allowed(()))
}

/// [`allowed`] for a command that reads every conversation on the machine.
/// While the switch is off it prints why the command does nothing.
pub(crate) fn allowed_or_say(command: &str) -> Option<Allowed> {
    let allowed = allowed();
    if allowed.is_none() {
        eprintln!(
            "{command}: user.learn_from_conversations is off, so fno opens none of your own conversations. To turn it on, run this in your own terminal: fno config set user.learn_from_conversations true"
        );
    }
    allowed
}

/// Whether a reader that keeps the person's words may open this session: the
/// switch is on, or the session joined fno, because fno started it or the
/// person used fno in it. `root` is the agents home.
pub(crate) fn may_read(root: &Path, session_id: &str) -> bool {
    allowed().is_some() || crate::join_marker::is_joined_any(root, session_id)
}

/// Whether a report the person asked for may keep this session's words in its
/// cache. It still counts the session. No agents home: it keeps none.
pub(crate) fn may_keep_words(session_id: &str) -> bool {
    crate::paths::AgentsHome::from_env_opt().is_some_and(|home| may_read(home.root(), session_id))
}

#[cfg(test)]
#[path = "own_conversations_tests.rs"]
mod tests;
