//! The closed word lists of the config keys no schema enum names, and the
//! text that says how to correct a stored value outside one. The readers, `fno config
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

/// Keys where unsetting a meaningless value could switch off a check, a
/// sandbox, a review or a permission, so no command picks for the user. `*`
/// stands for one segment.
const USER_PICKS: [&str; 15] = [
    "agents.confirm",
    "autonomy.mode",
    "context.artifacts.*.sensitivity",
    "dispatch.command_registry.*.asserts",
    "dispatch.command_registry.*.requires",
    "guards.preset",
    "provider_cap.mode",
    "review.human",
    "review.posture",
    "review.reviewer_registry.*.asserts",
    "review.reviewer_registry.*.context",
    "review.reviewer_registry.*.kind",
    "review.reviewer_registry.*.requires",
    "sandbox.on_unavailable",
    "sandbox.provider",
];

fn user_picks(key: &str) -> bool {
    USER_PICKS.iter().any(|pattern| {
        pattern.split('.').count() == key.split('.').count()
            && pattern
                .split('.')
                .zip(key.split('.'))
                .all(|(want, got)| want == "*" || want == got)
    })
}

/// What a message says to correct `key` holding `stored`: set the word it
/// means, else unset it so the default applies, or for a safety key name the
/// words and leave the pick to the user. `local` names the project file.
pub fn fix_clause(key: &str, stored: &str, words: &[&str], local: bool) -> String {
    let flag = if local { " --local" } else { "" };
    match plain_word(stored, words) {
        Some(word) => format!("correct it with: fno config set{flag} {key} {word}"),
        None if user_picks(key) => format!(
            "no command corrects it: the user picks one of {}",
            words.join("|")
        ),
        None => format!("correct it with: fno config unset{flag} {key}"),
    }
}
