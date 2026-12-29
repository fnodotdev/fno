//! The closed word lists of the config keys no schema enum names, and the
//! command that corrects a stored value outside one. The readers, `fno config
//! set` and `fno config doctor` all read these.

pub const ON_EXHAUSTED: [&str; 3] = ["queue", "degrade", "refuse"];
pub const ON_LOW: [&str; 3] = ["allow", "prefer_healthy", "skip"];
pub const ON_UNKNOWN: [&str; 2] = ["allow", "skip"];
pub const WORKTREE_POLICIES: [&str; 3] = ["never", "harness-native", "external"];

/// The words a profile (or difficulty overlay) policy field takes.
pub fn slot_policy(field: &str) -> Option<&'static [&'static str]> {
    match field {
        "on_exhausted" => Some(&ON_EXHAUSTED),
        "on_low" => Some(&ON_LOW),
        "on_unknown" => Some(&ON_UNKNOWN),
        _ => None,
    }
}

/// The listed word `text` means once surrounding quotes, space and case drop.
pub fn plain_word<'w>(text: &str, words: &[&'w str]) -> Option<&'w str> {
    let mut text = text.trim();
    while let Some(inner) = ['"', '\'']
        .iter()
        .find_map(|quote| text.strip_prefix(*quote)?.strip_suffix(*quote))
    {
        text = inner.trim();
    }
    words
        .iter()
        .find(|word| word.eq_ignore_ascii_case(text))
        .copied()
}

/// The command that corrects `key` holding `stored`: set the word it means,
/// else unset it so the default applies. `local` names the project file.
pub fn fix_command(key: &str, stored: &str, words: &[&str], local: bool) -> String {
    let flag = if local { " --local" } else { "" };
    match plain_word(stored, words) {
        Some(word) => format!("fno config set{flag} {key} {word}"),
        None => format!("fno config unset{flag} {key}"),
    }
}
