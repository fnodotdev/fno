//! The configured launch defaults (`provider`, `as`, `model`, `effort`,
//! `permission_mode` under `agents.defaults` and `agents.profiles`), turned
//! into the tokens the same typed flags produce. A value the launch cannot
//! carry is named on stderr and left out, never dropped silently and never
//! a refusal. A project file is filtered before these tables are read.

use super::{cfg_str, lane_value, picked_harness, Seam, Stage, LANE_EXCLUSIVE};
use serde_json::{json, Value};

/// Every spelling a harness reads as its permission posture. Two of them on
/// one argv is a harness parse error.
const PERMISSION_FLAGS: [&str; 11] = [
    "--permission-mode",
    "--yolo",
    "-Y",
    "--dangerously-bypass-approvals-and-sandbox",
    "--dangerously-skip-permissions",
    "--sandbox",
    "-s",
    "--ask-for-approval",
    "-a",
    "--full-auto",
    "--approval-mode",
];

/// Whether this spawn takes configured values at all. An `--argv` payload is a
/// whole harness command, a resume comes back as the session it was, and a
/// relayed spawn is composed by the machine that runs it.
fn applies(stage: &Stage) -> bool {
    let argv = &stage.inputs.argv;
    !stage.scan.has_resume
        && !argv.iter().any(|t| t == "--argv")
        && !argv
            .iter()
            .take_while(|t| t.as_str() != "--")
            .any(|t| t == "--machine" || t.starts_with("--machine="))
        && !stage.scan.name.as_deref().is_some_and(|n| n.contains('@'))
}

/// The harness `provider` names, profile over defaults. A route is
/// claude-only and owns its own launch, so it stands the value down.
fn configured_provider(stage: &Stage) -> Option<(String, String)> {
    if !applies(stage)
        || stage.scan.explicit_route
        || !cfg_str(stage.profile, "route").is_empty()
        || !cfg_str(Some(&stage.defaults), "route").is_empty()
    {
        return None;
    }
    let profile = cfg_str(stage.profile, "provider");
    if !profile.is_empty() {
        return Some((
            profile,
            format!("agents.profiles.{}", stage.profile_command),
        ));
    }
    let defaults = cfg_str(Some(&stage.defaults), "provider");
    (!defaults.is_empty()).then(|| (defaults, "agents.defaults".to_string()))
}

/// The configured harness, when it names one fno can launch.
pub(super) fn harness(stage: &Stage) -> Option<String> {
    configured_provider(stage)
        .map(|(harness, _)| harness)
        .filter(|h| crate::provider::KNOWN_PROVIDERS.contains(&h.as_str()))
}

/// Whether any table names a launch value, so composition must not end early.
pub(super) fn configured(stage: &Stage) -> bool {
    [stage.profile, Some(&stage.defaults)].iter().any(|table| {
        [
            "provider",
            "model",
            "effort",
            "permission_mode",
            "as",
            "substrate",
        ]
        .iter()
        .any(|key| !cfg_str(*table, key).is_empty())
    })
}

/// `--harness` from the configured `provider`. A typed flag, a lane or grid
/// pick and a lead pin all answer first.
pub(super) fn harness_stage(stage: &Stage, seam: &mut Seam) {
    if stage.scan.has_harness || seam.harness_settled || picked_harness(stage).is_some() {
        return;
    }
    let Some((harness, rung)) = configured_provider(stage) else {
        return;
    };
    if !crate::provider::KNOWN_PROVIDERS.contains(&harness.as_str()) {
        seam.refuse(format!(
            "fno agent spawn: config.{rung}.provider {harness:?} is not a known harness; valid: {}\n\
             fno agent spawn: refusing; no worker launched",
            crate::provider::known_providers_csv()
        ));
        return;
    }
    if harness == stage.inputs.ambient_harness {
        return;
    }
    seam.inject
        .extend(["--harness".to_string(), harness.clone()]);
    seam.applied.push(json!(["harness", harness, rung]));
}

/// One field's configured value and rung: lane, then the harness-keyed
/// overlay answer, then profile, then defaults.
fn value(stage: &Stage, name: &str) -> Option<(String, String)> {
    let alias = (name == "substrate").then_some("as");
    if let (Some(lane), Some(index)) = (stage.lane.as_ref(), stage.lane_index) {
        let found = alias
            .map(|a| lane_value(lane, a))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| lane_value(lane, name));
        if !found.is_empty() {
            let rung = format!("agents.profiles.{}.lanes[{index}]", stage.profile_command);
            return Some((found, rung));
        }
        if LANE_EXCLUSIVE.contains(&name) {
            return None;
        }
    }
    let overlay = stage
        .overlay_answer
        .as_ref()
        .and_then(|a| a.pointer(&format!("/effective/{name}")));
    if let Some(entry) = overlay {
        let text = |key: &str| entry.get(key).and_then(Value::as_str).map(str::to_string);
        return text("value").zip(text("rung"));
    }
    let read = |table: Option<&toml::Table>| {
        alias
            .map(|a| cfg_str(table, a))
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| cfg_str(table, name))
    };
    let profile = read(stage.profile);
    if !profile.is_empty() {
        let rung = format!("agents.profiles.{}", stage.profile_command);
        return Some((profile, rung));
    }
    let defaults = read(Some(&stage.defaults));
    (!defaults.is_empty()).then(|| (defaults, "agents.defaults".to_string()))
}

/// Whether a token the caller or an `args` bundle already placed behind the
/// fence answers this axis.
fn fenced_has(stage: &Stage, seam: &Seam, flags: &[&str], needle: Option<&str>) -> bool {
    let argv = &stage.inputs.argv;
    let typed = argv
        .iter()
        .position(|t| t == "--")
        .and_then(|at| argv.get(at + 1..))
        .unwrap_or_default();
    typed.iter().chain(seam.bundle.iter()).any(|t| {
        flags.contains(&t.split('=').next().unwrap_or("")) || needle.is_some_and(|n| t.contains(n))
    })
}

fn skip(seam: &mut Seam, rung: &str, key: &str, value: &str, why: &str) {
    seam.note(format!(
        "fno agent spawn: config.{rung}.{key} {value:?} not applied: {why}"
    ));
}

/// Put `tokens` behind the fence. Answers why not when the thread lane
/// cannot carry them.
fn fence(
    stage: &Stage,
    seam: &mut Seam,
    (harness, substrate): (&str, &str),
    tokens: Vec<String>,
) -> Option<String> {
    if substrate == "thread" {
        if let Ok(contract) = crate::harness_capabilities::HarnessContract::packaged() {
            if crate::backlog::dispatch_resolve::thread_seatable(&contract, harness) {
                if let Some(token) = crate::spawn_bare::fence_uncarried(&contract, harness, &tokens)
                {
                    return Some(format!(
                        "the {harness} thread lane has no carrier for {token}; use --as pane"
                    ));
                }
            }
        }
    }
    if seam.bundle.is_empty() && !stage.inputs.argv.iter().any(|t| t == "--") {
        seam.bundle.push("--".to_string());
    }
    seam.bundle.extend(tokens);
    None
}

/// `--as` for the configured lane. Returns the lane the spawn will take.
fn substrate_stage(stage: &Stage, seam: &mut Seam, harness: &str) -> String {
    let normal = |s: &str| match s {
        "bg" => "thread".to_string(),
        other => other.to_string(),
    };
    if let Some(typed) = &stage.scan.explicit_substrate {
        return normal(typed);
    }
    let Some((found, rung)) = value(stage, "substrate") else {
        return "thread".to_string();
    };
    let lane = normal(&found);
    if lane != "cloud" && !crate::effort_surface::substrate_compatible(&lane, harness) {
        let why = format!("harness {harness} has no such lane");
        skip(seam, &rung, "as", &found, &why);
        return "thread".to_string();
    }
    seam.inject.extend(["--as".to_string(), lane.clone()]);
    seam.applied.push(json!(["substrate", lane, rung]));
    lane
}

fn model_stage(stage: &Stage, seam: &mut Seam, harness: &str, substrate: &str) {
    // A route owns the model, and a typed model wins without a word.
    if stage.scan.has_model
        || stage.scan.explicit_vendor_present
        || stage.scan.explicit_route
        || !stage.fields().route.0.is_empty()
        || seam.inject.iter().any(|t| t == "--route")
        || fenced_has(stage, seam, &["--model", "-m"], None)
    {
        return;
    }
    let Some((model, rung)) = value(stage, "model") else {
        return;
    };
    if stage.slot_candidate.is_some() || seam.harness_model.is_some() {
        if seam.harness_model.as_deref() != Some(model.as_str()) {
            skip(
                seam,
                &rung,
                "model",
                &model,
                "a lane or grid pick chose the model",
            );
        }
        return;
    }
    let bound = [
        cfg_str(stage.profile, "provider"),
        cfg_str(Some(&stage.defaults), "provider"),
    ]
    .into_iter()
    .find(|p| !p.is_empty())
    .unwrap_or_else(|| "claude".to_string());
    if bound != harness {
        let why = format!("it belongs to harness {bound}, this spawn launches {harness}");
        skip(seam, &rung, "model", &model, &why);
        return;
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let lanes = crate::route_gather::lanes_serving(harness, &model, &cwd);
    if !lanes.is_empty() {
        let why = format!(
            "declared lane(s) {} serve it; set the route instead",
            lanes.join(", ")
        );
        skip(seam, &rung, "model", &model, &why);
        return;
    }
    let tokens = vec!["--model".to_string(), model.clone()];
    match fence(stage, seam, (harness, substrate), tokens) {
        None => seam.applied.push(json!(["model", model, rung])),
        Some(why) => skip(seam, &rung, "model", &model, &why),
    }
}

fn effort_stage(stage: &Stage, seam: &mut Seam, harness: &str, substrate: &str) {
    let typed = stage
        .inputs
        .scan
        .pointer("/has_effort")
        .and_then(Value::as_bool);
    if typed == Some(true) || fenced_has(stage, seam, &["--effort"], Some("model_reasoning_effort"))
    {
        return;
    }
    let Some((effort, rung)) = value(stage, "effort") else {
        return;
    };
    // A codex pane and thread read `--effort` itself, as when it is typed.
    let spelled = if harness == "codex" && substrate != "headless" {
        Ok(vec!["--effort".to_string(), effort.clone()])
    } else {
        crate::effort_surface::effort_tokens(harness, &effort)
    };
    let why = match spelled {
        Ok(tokens) if tokens.is_empty() => Some(format!("harness {harness} takes no effort flag")),
        Ok(tokens) => fence(stage, seam, (harness, substrate), tokens),
        Err(why) => Some(why),
    };
    match why {
        None => {
            note_project_source(seam, &rung, "effort", &effort);
            seam.applied.push(json!(["effort", effort, rung]));
        }
        Some(why) => skip(seam, &rung, "effort", &effort, &why),
    }
}

/// A project file may set effort, so a launch that takes one from there says
/// which file.
fn note_project_source(seam: &mut Seam, rung: &str, key: &str, value: &str) {
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let mut keys: Vec<&str> = rung.split('.').collect();
    keys.push(key);
    if let Some(file) = crate::agents_config::project_file_setting(&cwd, &keys) {
        seam.note(format!(
            "fno agent spawn: {key} {value:?} comes from project file {}",
            file.display()
        ));
    }
}

/// claude, gemini and grok take any word on the flag and then fail to start,
/// so a saved one is checked against the harness's own modes first. A typed
/// word is the harness's to judge.
fn foreign_word(harness: &str, mode: &str) -> Option<String> {
    if !matches!(harness, "claude" | "gemini" | "grok") {
        return None;
    }
    let contract = crate::harness_capabilities::HarnessContract::packaged().ok()?;
    let modes = contract.harness.get(harness)?.permission_modes.as_ref()?;
    // claude's help also names `manual`, its current word for `default`.
    let known = modes.iter().any(|m| m == mode) || (harness == "claude" && mode == "manual");
    (!known).then(|| {
        format!(
            "it is not a {harness} permission mode; valid: {}",
            modes.join(", ")
        )
    })
}

/// Whether `mode` starts `harness` with no permission check at all.
fn skips_all_checks(harness: &str, mode: &str) -> bool {
    if matches!(
        mode,
        "bypassPermissions" | "yolo" | "danger-full-access:never"
    ) {
        return true;
    }
    let Ok(contract) = crate::harness_capabilities::HarnessContract::packaged() else {
        return false;
    };
    let tokens = crate::codex_posture::permission_pane_tokens(harness, mode).unwrap_or_default();
    contract.harness.get(harness).is_some_and(|row| {
        !tokens.is_empty() && tokens.iter().all(|t| row.permission_bypass.contains(t))
    })
}

fn permission_stage(stage: &Stage, seam: &mut Seam, harness: &str, substrate: &str) {
    if stage.scan.permission_value.is_some() || fenced_has(stage, seam, &PERMISSION_FLAGS, None) {
        return;
    }
    let Some((mode, rung)) = value(stage, "permission_mode") else {
        return;
    };
    use crate::codex_posture::{permission_mappable, permission_pane_tokens};
    // claude, codex and agy panes read the flag itself; the other pane
    // harnesses take their own spelling.
    let flag = || vec!["--permission-mode".to_string(), mode.clone()];
    let why = match foreign_word(harness, &mode)
        .map_or_else(|| permission_mappable(harness, &mode, substrate), Err)
    {
        Err(why) => Some(why),
        Ok(false) => Some(format!(
            "the {harness} {substrate} lane takes no permission mode"
        )),
        Ok(true) if substrate == "pane" && !matches!(harness, "claude" | "codex" | "agy") => {
            match permission_pane_tokens(harness, &mode) {
                Ok(tokens) => fence(stage, seam, (harness, substrate), tokens),
                Err(why) => Some(why),
            }
        }
        Ok(true) => fence(stage, seam, (harness, substrate), flag()),
    };
    match why {
        None => {
            if skips_all_checks(harness, &mode) {
                seam.note(format!(
                    "fno agent spawn: permission_mode {mode:?} from config.{rung}.permission_mode \
                     skips every permission check"
                ));
            }
            seam.applied.push(json!(["permission_mode", mode, rung]))
        }
        Some(why) => skip(seam, &rung, "permission_mode", &mode, &why),
    }
}

/// The lane, model, effort and permission mode, once the harness is settled
/// and any `args` bundle has landed.
pub(super) fn launch_stage(stage: &Stage, seam: &mut Seam, harness: &str) {
    if !applies(stage) {
        return;
    }
    let substrate = substrate_stage(stage, seam, harness);
    model_stage(stage, seam, harness, &substrate);
    effort_stage(stage, seam, harness, &substrate);
    permission_stage(stage, seam, harness, &substrate);
}
