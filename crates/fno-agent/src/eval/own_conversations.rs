//! The one switch for background readers that learn from a person's agent
//! conversations: the ones that keep the person's words, or that serve only
//! fno's own improvement. While it is off, none of them opens a conversation
//! fno has no part in. PRIVACY.md names each reader on both sides of the
//! switch.
//!
//! The readable copy of a session is a second purpose, so it has a switch of
//! its own: [`may_save_copy`].

use std::path::Path;

/// What an unset `user.learn_from_conversations` reads as.
pub(crate) const LEARN_FROM_CONVERSATIONS_DEFAULT: bool = false;

/// What an unset `user.save_conversations` reads as.
pub(crate) const SAVE_CONVERSATIONS_DEFAULT: bool = false;

/// Proof that the switch is on. A gated reader's entry takes one, so a caller
/// that did not ask does not compile.
#[derive(Clone, Copy, Debug)]
pub struct Allowed(());

pub(crate) fn allowed() -> Option<Allowed> {
    switch("learn_from_conversations", LEARN_FROM_CONVERSATIONS_DEFAULT).then_some(Allowed(()))
}

/// Whether the session hook writes a readable copy of a session. Off covers
/// every session, the ones fno started too: the harness keeps its own file.
pub(crate) fn may_save_copy() -> bool {
    switch("save_conversations", SAVE_CONVERSATIONS_DEFAULT)
}

/// One `user.<key>` switch, read from the machine's own config only: a cloned
/// repository's config file never opens a person's conversations.
fn switch(key: &str, default: bool) -> bool {
    let value = crate::agents_config::config_lookup_global(&["user", key]);
    reads_on(
        crate::agents_config::global_config_broken(),
        value.as_ref(),
        default,
    )
}

/// A file that does not read and a value of the wrong type are both off,
/// whatever the default is.
fn reads_on(broken: bool, value: Option<&toml::Value>, default: bool) -> bool {
    !broken && value.map_or(default, |value| value.as_bool().unwrap_or(false))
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
