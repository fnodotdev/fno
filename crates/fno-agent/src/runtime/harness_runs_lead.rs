//! The lead role of a live acceptance run: five steps, each with its own fact.
//! A stand-in model is handed each command; a real model is told the goal and
//! picks the command.

use crate::harness_runs::{first_json, transcript_text, wait_for, Reason, Run};
use serde::Deserialize;
use std::time::Duration;

/// The line the role brief sends again after a compaction.
const ROLE_TEXT: &str = "You still hold the role; compaction dropped the rules.";
/// The compaction record of claude, codex, pi and opencode.
const COMPACTION_RECORDS: [&str; 4] = [
    "\"compact_boundary\"",
    "\"isCompactSummary\":true",
    "\"type\":\"compacted\"",
    "\"type\":\"compaction\"",
];
const STEP_WAIT: Duration = Duration::from_secs(240);

#[derive(Deserialize)]
struct RoleRow {
    #[serde(default)]
    holder: Option<String>,
}

#[derive(Deserialize)]
struct Chart {
    #[serde(default)]
    roles: Vec<RoleRow>,
}

pub(crate) fn holds_role(run: &Run, name: &str) -> bool {
    let (_, output) = run.fno(&["agent", "hq", "--json"]);
    first_json::<Chart>(&output).is_some_and(|chart| {
        chart
            .roles
            .iter()
            .any(|role| role.holder.as_deref() == Some(name))
    })
}

/// The compaction step: the harness's own compaction record, the role text
/// after it, and one more check-in. A stop and resume leaves no record.
pub fn compaction_step(transcript: &str, checkins_before: usize, checkins_after: usize) -> bool {
    let mut lines = transcript.lines();
    let compacted = lines.any(|line| COMPACTION_RECORDS.iter().any(|r| line.contains(r)));
    compacted && lines.any(|line| line.contains(ROLE_TEXT)) && checkins_after > checkins_before
}

fn checkins(run: &Run) -> usize {
    run.events("lead_checkin")
        .iter()
        .filter(|e| e.scope.as_deref() == Some(run.marker.project.as_str()))
        .count()
}

fn tell(run: &Run, name: &str, command: &str, goal: &str) {
    let message = if run.marker.stand_in {
        format!("RUN: {command}")
    } else {
        goal.to_string()
    };
    run.send(name, &message);
}

fn check_in(run: &Run, name: &str) -> bool {
    let before = checkins(run);
    tell(
        run,
        name,
        "fno agent hq checkin",
        "Run your lead check-in now.",
    );
    wait_for(STEP_WAIT, || checkins(run) > before)
}

/// Run the five steps. Returns whether the lead checked in, and the first
/// step that failed.
pub(crate) fn run_steps(run: &mut Run) -> (bool, Option<Reason>) {
    let project = run.marker.project.clone();
    let seed = format!("/fno:lead {project}");
    let Some(lead_sid) = run.spawn("role-lead", &seed, &[]) else {
        return (false, Some(Reason::Spawn));
    };
    let lead = run.name("role-lead");
    run.fno(&["agent", "hq", "promote", &lead, "--scope", &project]);
    if !wait_for(Duration::from_secs(30), || holds_role(run, &lead)) {
        return (false, Some(Reason::Role));
    }
    let harness = run.harness.clone();

    // 1. The lead spawns a worker.
    let worker = run.name("role-mate");
    let cwd = run.marker.repo.to_string_lossy().into_owned();
    tell(
        run,
        &lead,
        &format!("fno agent spawn 'Wait for mail.' --name {worker} -H {harness} --cwd {cwd}"),
        &format!("Spawn one worker named {worker} on this repository. It waits for mail."),
    );
    let spawned = wait_for(STEP_WAIT, || {
        run.events("agent_spawned")
            .iter()
            .any(|e| e.spawned_by_session.as_deref() == Some(lead_sid.as_str()))
    });
    let worker_sid = run.session_of(&worker);
    let Some(worker_sid) = worker_sid.filter(|_| spawned) else {
        return (false, Some(Reason::Spawn));
    };
    run.sessions.push((worker.clone(), worker_sid.clone()));

    // 2. Mail goes from the worker to the lead and the reply comes back.
    let up = format!("PROBE_UP={}", run.nonce);
    let down = format!("PROBE_DOWN={}", run.nonce);
    tell(
        run,
        &worker,
        &format!("fno mail send {lead} {up}"),
        &format!("Mail your lead {lead} the text {up}."),
    );
    let arrived = wait_for(STEP_WAIT, || {
        transcript_text(&harness, &lead_sid).contains(&up)
    });
    tell(
        run,
        &lead,
        &format!("fno mail send {worker} {down}"),
        &format!("Reply to your worker {worker} with the text {down}."),
    );
    let replied = wait_for(STEP_WAIT, || {
        transcript_text(&harness, &worker_sid).contains(&down)
    });
    if !(arrived && replied) {
        return (false, Some(Reason::Mail));
    }

    // 3. It checks in.
    if !check_in(run, &lead) {
        return (false, Some(Reason::Checkin));
    }

    // 4. It survives a compaction.
    let before = checkins(run);
    run.send(&lead, &run.marker.compact_command);
    let compacted = wait_for(STEP_WAIT, || {
        compaction_step(&transcript_text(&harness, &lead_sid), 0, 1)
    });
    if !(compacted && check_in(run, &lead))
        || !compaction_step(&transcript_text(&harness, &lead_sid), before, checkins(run))
    {
        return (true, Some(Reason::Compaction));
    }

    // 5. It hands off, and the successor checks in.
    let next = run.name("role-next");
    let pane = if harness == "claude" {
        ""
    } else {
        " --as pane"
    };
    tell(
        run,
        &lead,
        &format!(
            "fno agent spawn '/fno:lead {project}' --name {next} -H {harness} --cwd {cwd} \
             --promote {project} --hand-off{pane}"
        ),
        &format!("Hand off your lead role to a new successor named {next}."),
    );
    let vacated = wait_for(STEP_WAIT, || {
        run.events("agent_role_vacated").iter().any(|e| {
            e.cause.as_deref() == Some("hand-off")
                && e.holder_session.as_deref() == Some(lead_sid.as_str())
        })
    });
    let next_sid = run.session_of(&next);
    if let Some(sid) = &next_sid {
        run.sessions.push((next.clone(), sid.clone()));
    }
    let handed = vacated && next_sid.is_some() && check_in(run, &next);
    (true, (!handed).then_some(Reason::Handoff))
}
