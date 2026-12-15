//! `--template` / `--slot` / `.toml` spec parsing for `fno mux layout apply`.

/// A `--template <name>` -> [`TemplateName`]. Names match the wire
/// enum's kebab-case spelling.
pub(super) fn parse_template_name(s: &str) -> Result<crate::proto::TemplateName, String> {
    use crate::proto::TemplateName::*;
    match s {
        "main-left" => Ok(MainLeft),
        "main-top" => Ok(MainTop),
        "row-thirds" => Ok(RowThirds),
        "col-thirds" => Ok(ColThirds),
        "grid-2x2" => Ok(Grid2x2),
        other => Err(format!(
            "unknown template {other} (main-left|main-top|row-thirds|col-thirds|grid-2x2)"
        )),
    }
}

/// A `--slot <spec>` -> [`SlotBinding`]. `-` is an explicit shell slot;
/// `sh:<cwd>[:<cmd>]` is a shell that starts in `<cwd>` and, on a hand-run
/// apply, has `<cmd>` typed into it; `fno:<id>` (or a bare `<id>`) binds a
/// session. Only `-` and `sh:` are shells, so a coordinator never
/// accidentally leaves an intended binding empty.
pub(super) fn parse_slot(s: &str) -> crate::proto::SlotBinding {
    use crate::proto::SlotBinding;
    if s == "-" {
        SlotBinding::Shell
    } else if let Some(rest) = s.strip_prefix("sh:") {
        let (cwd, cmd) = match rest.split_once(':') {
            Some((c, m)) => (c, Some(m)),
            None => (rest, None),
        };
        let some = |v: &str| Some(v.to_string()).filter(|v| !v.is_empty());
        SlotBinding::ShellAt {
            cwd: some(cwd),
            cmd: cmd.and_then(some),
        }
    } else if let Some(id) = s.strip_prefix("fno:") {
        SlotBinding::Fno(id.to_string())
    } else {
        SlotBinding::Fno(s.to_string())
    }
}

/// The on-disk `.toml` spec: `template = "main-left"`,
/// `slots = ["fno:af4dac55", "-", ...]`. Strings (not the wire enum shape) so a
/// hand-authored file matches the `.fno` config idiom; converted to a
/// [`LayoutSpec`] here, the same struct the `--template`/`--slot` flags build.
#[derive(serde::Deserialize)]
struct SpecFile {
    template: String,
    slots: Vec<String>,
}

pub(super) fn load_spec_file(path: &str) -> Result<crate::proto::LayoutSpec, String> {
    let raw = std::fs::read_to_string(path).map_err(|e| format!("reading {path}: {e}"))?;
    let sf: SpecFile = toml::from_str(&raw).map_err(|e| format!("parsing {path}: {e}"))?;
    Ok(crate::proto::LayoutSpec {
        template: parse_template_name(&sf.template)?,
        slots: sf.slots.iter().map(|s| parse_slot(s)).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::parse_slot;
    use crate::proto::SlotBinding;

    #[test]
    fn sh_slot_carries_cwd_and_the_rest_as_cmd() {
        assert_eq!(parse_slot("-"), SlotBinding::Shell);
        assert_eq!(
            parse_slot("sh:/w:cargo test -p a:b"),
            SlotBinding::ShellAt {
                cwd: Some("/w".into()),
                cmd: Some("cargo test -p a:b".into())
            }
        );
        assert_eq!(
            parse_slot("sh:/w"),
            SlotBinding::ShellAt {
                cwd: Some("/w".into()),
                cmd: None
            }
        );
    }
}
