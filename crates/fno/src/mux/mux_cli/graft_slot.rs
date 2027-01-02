//! The graft `--slot` value parser, moved out of `mux_cli` under the
//! file-budget gate with the `mod:` form it grew. Also resolves the graft
//! spec from whichever of `--spec`/`--template`+`--slot`/`--layout` the
//! flags named, so `mux_cli::layout_graft_cli` stays a thin flag reader.

use crate::proto::{
    AnchoredLayoutSpec, LayoutBinding, LayoutSlot, LayoutTreeChild, LayoutTreeSpec,
};

/// A graft `--slot` binding: `anchor` -> Anchor, `fno:<id>` -> Fno, `-`/`shell`
/// -> Shell, `mod:<pack>/<mod>` -> Mod.
pub(super) fn parse_graft_slot(s: &str) -> Result<LayoutBinding, String> {
    const FORMS: &str = "anchor|fno:<id>|mod:<pack>/<mod>|- (shell)";
    match s {
        "anchor" | "a" => Ok(LayoutBinding::Anchor),
        "-" | "shell" => Ok(LayoutBinding::Shell),
        other if other.starts_with("fno:") => Ok(LayoutBinding::Fno(other[4..].to_string())),
        other => match other.strip_prefix("mod:") {
            Some(t) if crate::server::mod_target_ok(t) => Ok(LayoutBinding::Mod(t.to_string())),
            Some(t) => Err(format!(
                "graft --slot mod: wants <pack>/<mod>, got {t:?}; accepted: {FORMS}"
            )),
            None => Err(format!("graft --slot must be {FORMS}, got {other:?}")),
        },
    }
}

/// Why `resolve_spec` could not build a graft spec (R6: a caller matches a
/// variant, `layout_graft_cli` only ever prints it).
pub(super) enum SpecProblem {
    Combined(&'static str),
    NeedsOne,
    FewSlots,
    Template(crate::templates::TemplateError),
    SpecFile(String),
    LayoutRead(crate::plugins_feed::ReadFailed),
    LayoutOff { target: String, by_project: bool },
}

impl std::fmt::Display for SpecProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Combined(with) => write!(f, "{with} cannot combine with the others"),
            Self::NeedsOne => write!(
                f,
                "needs --template <name> (+ --slot ...), --spec <file>, or --layout <pack>/<id>"
            ),
            Self::FewSlots => write!(f, "a graft needs at least two --slot bindings"),
            Self::Template(e) => write!(f, "{e}"),
            Self::SpecFile(e) => write!(f, "{e}"),
            Self::LayoutRead(e) => write!(f, "{e}"),
            Self::LayoutOff { target, by_project } => {
                // The config doors split a key on `.`, so a dotted id has no
                // unset command.
                if *by_project && target.contains('.') {
                    write!(
                        f,
                        "{target} is off in this project; delete its line under [mods.switches] in the project's .fno/config.toml"
                    )
                } else if *by_project {
                    write!(
                        f,
                        "{target} is off in this project; remove the entry with `fno config unset --local 'mods.switches.{target}'`"
                    )
                } else {
                    write!(
                        f,
                        "{target} is off; turn it on with `fno config plugin enable {target}`"
                    )
                }
            }
        }
    }
}

/// Build the graft spec from exactly one of `--spec <file>`,
/// `--template <name>` (with >=2 `--slot`), or `--layout <pack>/<id>`. A
/// combination of more than one, too few slots for a template, an unreadable
/// spec file, or an off or unknown layout all come back as the one printable
/// refusal `layout_graft_cli` prints verbatim.
pub(super) fn resolve_spec(
    spec_file: Option<String>,
    template: Option<crate::proto::TemplateName>,
    slot_bindings: Vec<LayoutBinding>,
    layout_target: Option<String>,
) -> Result<AnchoredLayoutSpec, SpecProblem> {
    use crate::templates::template_to_tree;

    if let Some(target) = layout_target {
        if spec_file.is_some() || template.is_some() || !slot_bindings.is_empty() {
            return Err(SpecProblem::Combined("--layout"));
        }
        return pack_layout_spec(&target);
    }
    if let Some(f) = spec_file {
        if template.is_some() || !slot_bindings.is_empty() {
            return Err(SpecProblem::Combined("--spec"));
        }
        return super::load_anchored_spec_file(&f).map_err(SpecProblem::SpecFile);
    }
    let Some(t) = template else {
        return Err(SpecProblem::NeedsOne);
    };
    if slot_bindings.len() < 2 {
        return Err(SpecProblem::FewSlots);
    }
    let names: Vec<String> = (0..slot_bindings.len()).map(|i| format!("s{i}")).collect();
    let tree = template_to_tree(t, &names).map_err(SpecProblem::Template)?;
    let slots = names
        .into_iter()
        .zip(slot_bindings)
        .map(|(n, b)| LayoutSlot::new(n, b))
        .collect();
    Ok(AnchoredLayoutSpec {
        version: 1,
        tree,
        slots,
    })
}

/// Read `pack/id`'s layout row fresh from `ls --json` and turn it into the
/// spec a graft sends. Refuses an off layout with the command that turns it
/// on, and an unknown `pack/id` with the reader's own "no layout" message.
fn pack_layout_spec(target: &str) -> Result<AnchoredLayoutSpec, SpecProblem> {
    let row = crate::plugins_feed::find_layout(target).map_err(SpecProblem::LayoutRead)?;
    if !row.enabled {
        return Err(SpecProblem::LayoutOff {
            target: target.to_string(),
            by_project: row.decided_by.as_deref() == Some("project"),
        });
    }
    let pack = target.split_once('/').map_or(target, |(pack, _)| pack);
    Ok(layout_to_anchored_spec(pack, &row.tree, &row.slots))
}

/// A pack's own `Tree`/`Slot` declaration to the wire's `AnchoredLayoutSpec`,
/// binding each `Binding::Mod(id)` to `<pack>/<id>` (a pack names only its
/// own mods, never another pack's).
fn layout_to_anchored_spec(
    pack: &str,
    tree: &fno_proto::pack::Tree,
    slots: &[fno_proto::pack::Slot],
) -> AnchoredLayoutSpec {
    AnchoredLayoutSpec {
        version: 1,
        tree: tree_spec(tree),
        slots: slots.iter().map(|s| slot_spec(pack, s)).collect(),
    }
}

fn tree_spec(tree: &fno_proto::pack::Tree) -> LayoutTreeSpec {
    match tree {
        fno_proto::pack::Tree::Slot(name) => LayoutTreeSpec::Slot(name.clone()),
        fno_proto::pack::Tree::Split { axis, children } => LayoutTreeSpec::Split {
            axis: axis_spec(*axis),
            children: children.iter().map(child_spec).collect(),
        },
    }
}

fn child_spec(child: &fno_proto::pack::Child) -> LayoutTreeChild {
    LayoutTreeChild {
        weight: child.weight,
        tree: tree_spec(&child.tree),
    }
}

fn axis_spec(axis: fno_proto::pack::Axis) -> crate::proto::Axis {
    match axis {
        fno_proto::pack::Axis::Horizontal => crate::proto::Axis::Horizontal,
        fno_proto::pack::Axis::Vertical => crate::proto::Axis::Vertical,
    }
}

fn slot_spec(pack: &str, slot: &fno_proto::pack::Slot) -> LayoutSlot {
    let binding = match &slot.binding {
        fno_proto::pack::Binding::Anchor => LayoutBinding::Anchor,
        fno_proto::pack::Binding::Shell => LayoutBinding::Shell,
        fno_proto::pack::Binding::Mod(id) => LayoutBinding::Mod(format!("{pack}/{id}")),
    };
    LayoutSlot::new(slot.name.clone(), binding)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fno_proto::pack::{
        Axis as PackAxis, Binding as PackBinding, Child, Slot as PackSlot, Tree,
    };

    #[test]
    fn graft_slot_takes_a_mod_target_and_refuses_an_empty_one() {
        assert_eq!(
            parse_graft_slot("mod:fno-panels/review-ledger"),
            Ok(LayoutBinding::Mod("fno-panels/review-ledger".into()))
        );
        let err = parse_graft_slot("mod:").unwrap_err();
        assert!(
            err.contains("anchor|fno:<id>|mod:<pack>/<mod>|- (shell)"),
            "{err}"
        );
    }

    #[test]
    fn pack_layout_tree_binds_a_mod_slot_to_pack_slash_id() {
        let tree = Tree::Split {
            axis: PackAxis::Horizontal,
            children: vec![
                Child {
                    weight: 2.0,
                    tree: Tree::Slot("caller".into()),
                },
                Child {
                    weight: 1.0,
                    tree: Tree::Slot("ledger".into()),
                },
            ],
        };
        let slots = vec![
            PackSlot {
                name: "caller".into(),
                binding: PackBinding::Anchor,
            },
            PackSlot {
                name: "ledger".into(),
                binding: PackBinding::Mod("review-ledger".into()),
            },
        ];
        let spec = layout_to_anchored_spec("fno-panels", &tree, &slots);
        assert_eq!(spec.version, 1);
        assert_eq!(
            spec.slots,
            vec![
                LayoutSlot::new("caller".into(), LayoutBinding::Anchor),
                LayoutSlot::new(
                    "ledger".into(),
                    LayoutBinding::Mod("fno-panels/review-ledger".into())
                ),
            ]
        );
        assert_eq!(
            spec.tree,
            LayoutTreeSpec::Split {
                axis: crate::proto::Axis::Horizontal,
                children: vec![
                    LayoutTreeChild {
                        weight: 2.0,
                        tree: LayoutTreeSpec::Slot("caller".into())
                    },
                    LayoutTreeChild {
                        weight: 1.0,
                        tree: LayoutTreeSpec::Slot("ledger".into())
                    },
                ]
            }
        );
    }

    #[test]
    fn pack_layout_rejects_layout_combined_with_template_or_spec() {
        let err = resolve_spec(
            None,
            Some(crate::proto::TemplateName::MainLeft),
            vec![LayoutBinding::Shell, LayoutBinding::Shell],
            Some("fno-panels/review-desk".into()),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("--layout cannot combine"), "{err}");

        let err = resolve_spec(
            Some("x.toml".into()),
            None,
            Vec::new(),
            Some("fno-panels/review-desk".into()),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("--layout cannot combine"), "{err}");
    }

    #[test]
    fn pack_layout_names_both_no_template_and_no_spec_in_its_usage_error() {
        let err = resolve_spec(None, None, Vec::new(), None)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--spec"), "{err}");
        assert!(err.contains("--layout"), "{err}");
    }
}
