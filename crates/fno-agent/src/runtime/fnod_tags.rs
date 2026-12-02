//! Where a decision's judge tag lives: a TOML file of one `behavioural` or
//! `state` per decision id, its path in `fnod.judge.tags_file` in fno
//! config. The shadow judge asks fnod only about a behavioural law, one
//! whose obedience the reply text alone can show. A state law (merge, push,
//! install) needs a world read that a transcript judge cannot make. An
//! untagged law is never judged.

use std::path::Path;
use toml::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tag {
    Behavioural,
    State,
    Untagged,
}

/// The tag table, read once per Stop.
pub(crate) struct Tags(Value);

impl Tags {
    /// The file `fnod.judge.tags_file` names. The table is a file of its
    /// own, so a few hundred laws add no parse to any other config read. No
    /// key, an unreadable file or a damaged line tags nothing, which fails
    /// toward never judged.
    pub(crate) fn read(cwd: &Path) -> Self {
        let named = crate::agents_config::config_value_deep(cwd, &["fnod", "judge", "tags_file"])
            .and_then(|value| value.as_str().map(str::to_string));
        Tags(
            named
                .and_then(|path| std::fs::read_to_string(path).ok())
                .and_then(|text| toml::from_str::<Value>(&text).ok())
                .unwrap_or_else(|| Value::Table(Default::default())),
        )
    }

    /// The tag of one decision. A value outside the two words reads
    /// untagged, the same as no entry.
    pub(crate) fn get(&self, decision_id: &str) -> Tag {
        match self.0.get(decision_id).and_then(Value::as_str) {
            Some("behavioural") => Tag::Behavioural,
            Some("state") => Tag::State,
            _ => Tag::Untagged,
        }
    }
}

#[cfg(test)]
#[path = "fnod_tags_tests.rs"]
mod tests;
