//! The `+` list's attach row: a file or an image rides the first message in
//! the form the harness's own UI gives it, read off the capability table's
//! `composer_attach` key. An attachment is a pill (`attach <path>`), so the card's
//! paint, Backspace removal and value capture need nothing new; only the
//! request build maps it.

use std::path::{Path, PathBuf};

use super::{push_entry, CatalogOutcome, HarnessChoice, LaunchDraft, PickerAction};
use crate::popup::PopupRow;
use crate::proto::agent_launch::AgentLaunchRequest;

/// The pill an attachment rides. Never a launch flag: `pill_argv` skips it.
pub(crate) const PILL: &str = "attach";

const IMAGE_EXTS: [&str; 5] = ["png", "jpg", "jpeg", "gif", "webp"];

/// One harness's attach forms: `mention` appends ` @<path>` to the message,
/// `path` appends the bare path, a `--flag` rides argv as `<flag>=<path>`.
/// `reason` says why a kind with no form is refused.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Forms {
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

impl Forms {
    /// The row's `attach` table, typed. An absent or malformed table offers
    /// no attach row; fno-agent's strict parse refuses a malformed one first.
    pub(crate) fn parse(caps: &toml::Value) -> Self {
        caps.clone()
            .try_into::<Row>()
            .map(|r| r.composer_attach)
            .unwrap_or_default()
    }
}

/// The one key of a capability row this module reads.
#[derive(serde::Deserialize)]
struct Row {
    #[serde(default)]
    composer_attach: Forms,
}

/// Why an attachment cannot ride the launch; the draft survives each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttachError {
    NoPath,
    Remote,
    NotFound(String),
    NoForm {
        harness: String,
        kind: &'static str,
        reason: Option<String>,
    },
    UnknownForm {
        harness: String,
        form: String,
    },
    /// The launch-flag validate the wire door runs refused the argv.
    Flags(String),
}

impl From<AttachError> for String {
    fn from(e: AttachError) -> Self {
        e.to_string()
    }
}

impl std::fmt::Display for AttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPath => f.write_str("attach needs a path; type one after the pill"),
            Self::Remote => f.write_str("attachments need a local launch; drop the attach pill"),
            Self::NotFound(p) => write!(f, "attachment not found: {p}"),
            Self::NoForm {
                harness,
                kind,
                reason,
            } => {
                write!(f, "{harness} takes no {kind} attachments")?;
                match reason {
                    Some(reason) => write!(f, ": {reason}"),
                    None => Ok(()),
                }
            }
            Self::UnknownForm { harness, form } => {
                write!(f, "{harness}: unknown attach form {form:?}")
            }
            Self::Flags(reason) => f.write_str(reason),
        }
    }
}

/// Map the draft's attach pills onto a built request, read against the
/// selected harness's catalog row, then validate the final argv.
pub(crate) fn apply_request(
    draft: &LaunchDraft,
    catalog: &Option<CatalogOutcome>,
    request: &mut AgentLaunchRequest,
) -> Result<(), AttachError> {
    let harness = draft.harness();
    let forms = match catalog {
        Some(CatalogOutcome::Ok(rows, _, _)) => rows
            .iter()
            .find(|r| r.name == harness)
            .map(|r| r.attach.clone())
            .unwrap_or_default(),
        _ => Forms::default(),
    };
    apply(
        &draft.pills,
        &forms,
        &harness,
        &draft.cwd(),
        draft.host.is_some(),
        &mut request.message,
        &mut request.extra_flags,
    )?;
    crate::dispatch_launch::validate_extra_flags(&request.extra_flags).map_err(AttachError::Flags)
}

/// The attach row, after the harness's own flags so they stay in view. A
/// harness with no forms shows it disabled with the reason.
pub(crate) fn push_row(
    rows: &mut Vec<PopupRow>,
    actions: &mut Vec<Option<PickerAction>>,
    catalog_rows: &[HarnessChoice],
    harness: &str,
) {
    let forms = catalog_rows
        .iter()
        .find(|r| r.name == harness)
        .map(|r| &r.attach);
    let offered = forms.is_some_and(|f| f.file.is_some() || f.image.is_some());
    let hint = if offered {
        "add to the first message".to_string()
    } else if let Some(reason) = forms.and_then(|f| f.reason.as_deref()) {
        format!("{harness}: {reason}")
    } else {
        format!("{harness} takes no attachments")
    };
    push_entry(
        rows,
        actions,
        "\u{2022}",
        "attach <file or image>",
        &hint,
        offered,
        offered.then(|| PickerAction::AddPill {
            flag: PILL.to_string(),
            picks_value: true,
        }),
    );
}

/// Map every attach pill onto the request: the message gains its mentions
/// and paths, `flags` gains its argv pairs. A missing file, a remote launch,
/// or a harness with no form for the kind refuses with the reason.
pub(crate) fn apply(
    pills: &[(String, Option<String>)],
    forms: &Forms,
    harness: &str,
    cwd: &str,
    remote: bool,
    message: &mut String,
    flags: &mut Vec<String>,
) -> Result<(), AttachError> {
    for (pill, value) in pills {
        if pill != PILL {
            continue;
        }
        let Some(typed) = value.as_deref().filter(|v| !v.is_empty()) else {
            return Err(AttachError::NoPath);
        };
        if remote {
            return Err(AttachError::Remote);
        }
        let path = resolve(typed, cwd);
        if !path.is_file() {
            return Err(AttachError::NotFound(typed.to_string()));
        }
        let image = is_image(&path);
        let form = if image { &forms.image } else { &forms.file };
        let kind = if image { "image" } else { "file" };
        let Some(form) = form.as_deref() else {
            return Err(AttachError::NoForm {
                harness: harness.to_string(),
                kind,
                reason: forms.reason.clone(),
            });
        };
        let abs = path.to_string_lossy().into_owned();
        match form {
            "mention" => push_word(message, &format!("@{abs}")),
            "path" => push_word(message, &abs),
            // One token: the spawn door reads a bare word before the
            // prompt as the prompt, so `<flag> <path>` loses the path.
            flag if flag.starts_with("--") => flags.push(format!("{flag}={abs}")),
            other => {
                return Err(AttachError::UnknownForm {
                    harness: harness.to_string(),
                    form: other.to_string(),
                })
            }
        }
    }
    Ok(())
}

fn push_word(message: &mut String, word: &str) {
    if !message.is_empty() && !message.ends_with(char::is_whitespace) {
        message.push(' ');
    }
    message.push_str(word);
}

fn resolve(typed: &str, cwd: &str) -> PathBuf {
    let home = std::env::var("HOME").ok().filter(|h| !h.is_empty());
    let expanded = match (typed.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(typed),
    };
    if expanded.is_absolute() {
        expanded
    } else {
        Path::new(cwd).join(expanded)
    }
}

fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forms(file: &str, image: &str) -> Forms {
        Forms {
            file: Some(file.to_string()),
            image: Some(image.to_string()),
            reason: None,
        }
    }

    fn png() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.png");
        std::fs::write(&path, b"png").unwrap();
        (dir, path.to_string_lossy().into_owned())
    }

    #[test]
    fn attach_claude_image_rides_the_message_as_a_mention() {
        let (_dir, path) = png();
        let pills = vec![(PILL.to_string(), Some(path.clone()))];
        let (mut message, mut flags) = ("look".to_string(), Vec::new());
        apply(
            &pills,
            &forms("mention", "mention"),
            "claude",
            "/",
            false,
            &mut message,
            &mut flags,
        )
        .unwrap();
        assert_eq!(message, format!("look @{path}"));
        assert!(flags.is_empty());
    }

    #[test]
    fn attach_codex_image_rides_its_image_flag_relative_to_cwd() {
        let (dir, path) = png();
        let pills = vec![(PILL.to_string(), Some("shot.png".to_string()))];
        let (mut message, mut flags) = (String::new(), Vec::new());
        apply(
            &pills,
            &forms("path", "--image"),
            "codex",
            &dir.path().to_string_lossy(),
            false,
            &mut message,
            &mut flags,
        )
        .unwrap();
        assert_eq!(flags, vec![format!("--image={path}")]);
        assert!(message.is_empty());
    }

    #[test]
    fn attach_refuses_a_missing_file_and_a_harness_without_forms() {
        let pills = vec![(PILL.to_string(), Some("/no/such/file.txt".to_string()))];
        let (mut message, mut flags) = (String::new(), Vec::new());
        let err = apply(
            &pills,
            &forms("mention", "mention"),
            "claude",
            "/",
            false,
            &mut message,
            &mut flags,
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "attachment not found: /no/such/file.txt");

        let (_dir, path) = png();
        let pills = vec![(PILL.to_string(), Some(path))];
        let err = apply(
            &pills,
            &Forms::default(),
            "omp",
            "/",
            false,
            &mut message,
            &mut flags,
        )
        .unwrap_err();
        assert_eq!(err.to_string(), "omp takes no image attachments");

        let pi = Forms {
            reason: Some("no launch carrier".to_string()),
            ..Forms::default()
        };
        let err = apply(&pills, &pi, "pi", "/", false, &mut message, &mut flags).unwrap_err();
        assert_eq!(
            err.to_string(),
            "pi takes no image attachments: no launch carrier"
        );
    }
}
