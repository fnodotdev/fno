//! The pane argv grammar (`fno mux pane <command> ...`): one parser, [`parse_pane_args`],
//! for every pane command including `run`'s embedded command argv. A child
//! module of `mux_cli` on purpose: the file-budget gate keeps the parent
//! shrink-only, and `use super::*` keeps the proto types, the selector
//! parsers, and the shared `MuxCommon` group in one place.
use super::*;

pub(super) fn kill_command(
    pane: u64,
    hand_off_to: Option<String>,
    expected_child_pid: Option<u32>,
) -> ControlCommand {
    match expected_child_pid {
        Some(expected_child_pid) => ControlCommand::PaneKillChecked {
            pane,
            expected_child_pid,
            hand_off_to,
        },
        None => ControlCommand::PaneKill { pane, hand_off_to },
    }
}

pub(super) fn replace_command(pane: u64, expected_child_pid: u32, with: u64) -> ControlCommand {
    ControlCommand::PaneReplace {
        pane,
        expected_child_pid,
        with,
    }
}

/// The result of parsing the tokens after `mux pane`. Public for the same
/// reason as [`PaneCmd`]: the daemon-side refusal round-trip test reads it.
#[derive(Debug, PartialEq, Eq)]
pub struct ParsedPane {
    pub session: Option<String>,
    pub json: bool,
    pub cmd: PaneCmd,
}

pub const PANE_REFERENCE_USAGE: &str =
    "pane refs are <pane-id> or <session>:<pane-id>; --session overrides the prefix";

/// `pane send`'s one non-obvious flag, stated where an operator looks for it
/// (node). The default is the surprising half, so name it first and show
/// the raw case with a real payload rather than a placeholder: an envelope
/// around the character `1` is the nonsense the flag exists to avoid.
pub const PANE_SEND_RAW_HELP: &str = "pane send wraps the text in an <fno_mail> envelope by \
default, so a worker can tell a peer's message from its operator's, and refuses a pane showing \
an option prompt. The enveloped body passes the same style gate as mail; \
--style-exception <reason> excepts one reasoned send. --raw types the bytes verbatim for \
genuine keystrokes: `fno mux pane send 45 --text 1 --raw --submit` answers a prompt with a digit. \
Every send writes one audit row to ~/.fno/agents/events.jsonl naming the pane, the recipient and \
the caller; --source <label> declares that provenance (the mail lane declares mail; a bare \
invocation reads unattributed:<pid>).";

/// `pane run --worker`'s one line, same posture as [`PANE_SEND_RAW_HELP`]: the
/// flag records the pane as a squad member joined to the registry row by name,
/// so a non-claude worker survives a mux restart as an idle, resumable row
/// instead of vanishing. Without it nothing is recorded - a plain
/// `pane run` stays byte-identical.
pub const PANE_RUN_WORKER_HELP: &str = "pane run --worker <registry-name> records the pane as a \
squad member joined to that registry row: after a mux restart the member stays as an idle row in \
the agent panel, and selecting it resumes the session through its own harness. Every pane now \
runs keeper-hosted, so any pane outlives its server and a fresh server re-adopts it in place \
(`fno mux pane keeper list` reads them); a keeper that cannot start falls back to an inline pane \
marked unkept, and `fno mux kill-server` refuses while one is live. A run without --worker \
records no member. pane run --size 144x40, or --width 144 --height 40, sets the pane's columns and rows; a client that views \
its tab later fits it to that screen. pane run --shot <out.png> [--rect x,y,w,h | --window-id <n>] \
[--timeout <secs>] takes one screen capture and prints its path: the pane runs under the mux \
server's terminal app, which holds Screen Recording when your own shell does not. The capture is \
scanned for the live host name, home paths and session ids; a hit refuses the shot, and \
scripts/ops/mux-demo-snapshot.sh shoots demo frames that pass.";

/// What the `fno_id` column answers, stated where the listing is
/// read: identity, never idleness or reusability. The dash is reserved for
/// panes with no fno evidence at all; `unresolved:<reason>` marks an fno pane
/// whose session id never resolved, so it can never share the dash.
pub const PANE_LS_IDENTITY_HELP: &str = "pane ls fno_id answers identity, not idleness: `-` means \
no fno evidence at all; `unresolved:spawned-name` / `unresolved:name-as-id` mean an fno pane whose \
session id never resolved. Whether a pane is idle or reusable is `fno mux pane wait --quiet-ms <n>` \
(or the `pristine_idle_shell` field in --json), never this column. `--all` \
lists every session on this host, falling back to the keeper sockets for a \
session whose server did not answer; each row's `state` reads `live`, \
`keeper`, `stale` or `unqueryable`. The `--all` rows carry the union shape \
(session, pane, state, holder, ...), not the single-session PaneInfo shape, \
so a `--json` consumer keys on the union fields alone.";

/// `pane wait`'s own exit-detail line, plus the one case it cannot answer:
/// a thread worker's pane rarely exits when ITS task finishes (the harness
/// idles for the next turn), so an exit is never proof of a finished task
/// there - only of the pane's own child.
pub const PANE_WAIT_EXIT_HELP: &str = "pane wait's `exited` outcome names what it actually saw. \
`exit_status` is `success`, `failure` (with `exit_code`), or `unknown`. `unknown` covers a closed \
pane, a lost keeper, or a server that went away mid-wait. It is never reported as success. The \
process exit code stays 12 in all three. Scripts keep working. The detail rides beside it in \
--json and the plain line. A thread worker has another completion surface. Its pane's child, the \
harness loop, usually keeps running after the worker's own task is done. So `pane wait`'s exit \
never proves that task finished. Read `fno agent fleet feed` or the node's own state for that.";

/// The word (+ code, for a failure) behind a `PaneExited` outcome. A missing
/// `exit_detail` (older server, or genuinely never learned) reads the same
/// as an explicit `Unknown` - never as success. `wait_exit_code` is
/// unchanged by this: every case here still exits 12.
pub fn pane_exit_fields(detail: Option<PaneExitDetail>) -> (&'static str, Option<i32>) {
    match detail {
        Some(PaneExitDetail::Success) => ("success", None),
        Some(PaneExitDetail::Failure(code)) => ("failure", Some(code)),
        Some(PaneExitDetail::Unknown) | None => ("unknown", None),
    }
}

/// `ServerMsg::WaitDone`'s whole reply, `--json` or plain: the word, the
/// `PaneExited` exit detail beside it, and the `--command-done` degradation
/// note. Printing, not returning, because every other reply arm in
/// `render_reply` also prints directly - a returned `String` here would be
/// the one outlier.
pub fn render_wait_done(
    json: bool,
    outcome: WaitOutcome,
    exit_detail: Option<PaneExitDetail>,
    command_done_requested: bool,
) {
    let word = match outcome {
        WaitOutcome::Quiet => "quiet",
        WaitOutcome::Matched => "matched",
        WaitOutcome::Timeout => "timeout",
        WaitOutcome::PaneExited => "exited",
        WaitOutcome::CommandDone { .. } => "command-done",
    };
    // --command-done that settled some other way = the pane emitted no
    // OSC 133 D (markerless); surface the degradation, never silently.
    let degraded = command_done_requested && !matches!(outcome, WaitOutcome::CommandDone { .. });
    let pane_exited = matches!(outcome, WaitOutcome::PaneExited);
    let (exit_status, exit_code) = pane_exit_fields(exit_detail);
    if json {
        let mut obj = serde_json::Map::new();
        obj.insert("outcome".to_string(), serde_json::json!(word));
        if let WaitOutcome::CommandDone { exit } = outcome {
            obj.insert("exit".to_string(), serde_json::json!(exit));
        }
        if pane_exited {
            obj.insert("exit_status".to_string(), serde_json::json!(exit_status));
            obj.insert("exit_code".to_string(), serde_json::json!(exit_code));
        }
        if degraded {
            obj.insert(
                "degraded".to_string(),
                serde_json::json!("no OSC 133 markers; settled by quiet/timeout"),
            );
        }
        println!("{}", serde_json::Value::Object(obj));
    } else if pane_exited {
        match exit_code {
            Some(code) => println!("{word} ({exit_status} {code})"),
            None => println!("{word} ({exit_status})"),
        }
    } else {
        println!("{word}");
    }
}

/// The pane loops' token strings: a non-UTF-8 token is the old refusal,
/// never a silent drop.
fn sargs_of(args: &[OsString]) -> Result<Vec<String>, String> {
    args.iter()
        .map(|a| a.to_str().map(str::to_string))
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "non-UTF-8 argument".to_string())
}

/// FNO_PANE as the calling pane's id (trimmed, `%N` stripped), or None when
/// the caller has no pane of its own.
pub(crate) fn pane_from_env() -> Option<u64> {
    std::env::var("FNO_PANE")
        .ok()
        .map(|s| s.trim().trim_start_matches('%').to_string())
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<u64>().ok())
}

/// The line a split with no anchor refuses with when the caller has no pane.
pub(crate) const SPLIT_ANCHOR_HELP: &str = "a --split needs an anchor: pass \
--from <portal N|worker name|current> to name the cell it halves";

/// The dispatch-side application of the split default to a parsed pane
/// command: a split with no anchor halves the caller's own pane, and a
/// pane-less caller is refused with `--from` named. Dispatch-time, after
/// the fit refusal has had its say. Lives beside the rule it applies; the
/// doors call this instead of re-deriving it.
pub(crate) fn apply_split_anchor_default(parsed: &mut ParsedPane) -> Result<(), String> {
    let PaneCmd::Run { placement, .. } = &mut parsed.cmd else {
        return Ok(());
    };
    match anchor_or_refuse(
        placement.split.is_some(),
        placement.at,
        placement.from.as_deref(),
        pane_from_env(),
    )? {
        Some(anchor) => placement.at = Some(anchor),
        None => {}
    }
    Ok(())
}

/// The split default: a split with no anchor halves the caller's own pane,
/// as tmux splits the current pane. A caller with no pane of its own names
/// `--from` or is refused with the flag named. Returns the pane to anchor
/// on (Some only when the default fired); pure over the FNO_PANE read so
/// tests pass the value.
pub(crate) fn anchor_or_refuse(
    split: bool,
    at: Option<u64>,
    from: Option<&str>,
    fno_pane: Option<u64>,
) -> Result<Option<u64>, String> {
    if !split || at.is_some() || from.is_some_and(|f| !f.trim().is_empty()) {
        return Ok(None);
    }
    match fno_pane {
        Some(pane) => Ok(Some(pane)),
        None => Err(SPLIT_ANCHOR_HELP.to_string()),
    }
}

/// Parse the tokens after `mux pane`. Pure, so the whole grammar (commands, flags,
/// the exit-code-bearing outcomes) is unit-testable without a socket, and the
/// agents daemon's tests can feed a refusal's printed command to this real
/// parser rather than a copy of its grammar.
pub fn parse_pane_args(
    op: &crate::cli_args::PaneOp,
    args: &[OsString],
) -> Result<ParsedPane, String> {
    // Hidden command subtree: `pane keeper list` reads the keeper sockets
    // directly (no server), so it parses here and dispatches before any
    // session resolution.
    if matches!(op, crate::cli_args::PaneOp::Keeper { .. }) {
        let mut json = false;
        let mut stale_after = None;
        let mut i = 0;
        while i < args.len() {
            let tok = args[i]
                .to_str()
                .ok_or_else(|| "non-UTF-8 argument".to_string())?;
            match tok {
                "--json" | "-J" => json = true,
                "--stale-after" => {
                    let Some(value) = args.get(i + 1).and_then(|a| a.to_str()) else {
                        return Err("--stale-after needs a value".into());
                    };
                    stale_after = Some(parse_duration(value)?);
                    i += 1;
                }
                other => return Err(format!("unknown flag: {other}")),
            }
            i += 1;
        }
        return Ok(ParsedPane {
            session: None,
            json,
            cmd: PaneCmd::KeeperList { json, stale_after },
        });
    }

    // `run` is special: leading options/directives, then the command argv
    // verbatim (its own flags are NOT ours to parse), optionally after `--`.
    if matches!(op, crate::cli_args::PaneOp::Run(_)) {
        let mut cwd = None;
        let mut claim = false;
        let mut worker = None;
        let mut fno_id = None;
        let mut squad = None;
        let mut split = None;
        let mut tab = None;
        let mut at = None;
        let mut from: Option<String> = None;
        let mut at_current = false;
        let mut max_panes = None;
        let mut size = None;
        let mut width: Option<u16> = None;
        let mut height: Option<u16> = None;
        let mut shot: Option<String> = None;
        let mut shot_area: Option<pane_shot::Area> = None;
        let mut shot_timeout: Option<std::time::Duration> = None;
        // run keeps the common flags as loop arms, not a fence-less
        // MuxCommon::take: everything from the first bare token or `--` is
        // the spawned command's argv verbatim, and a payload token that
        // spells --server/--session/--json is never ours to parse.
        let mut session = None;
        let mut json = false;
        let mut fit = false;
        let sargs = sargs_of(args)?;
        let mut i = 0;
        while i < sargs.len() {
            let tok = sargs[i].as_str();
            match tok {
                "-h" | "--help" => return Err(crate::cli_args::pane_group_help()),
                "--" => {
                    i += 1;
                    break;
                }
                "--json" | "-J" => json = true,
                "--server" | "--session" => {
                    note_server_flag(tok);
                    let Some(v) = sargs.get(i + 1) else {
                        return Err(format!("{tok} needs a value"));
                    };
                    session = Some(v.clone());
                    i += 1;
                }
                "--claim" => claim = true,
                "--fit" => fit = true,
                "--cwd" => {
                    let Some(v) = sargs.get(i + 1) else {
                        return Err("--cwd needs a value".into());
                    };
                    cwd = Some(v.clone());
                    i += 1;
                }
                // The registry name of the worker this pane hosts.
                // Validated here with the same rule the store's load gate
                // holds, so an unrecordable name refuses before any pane
                // exists rather than landing in the store and being dropped
                // at the next load.
                "--worker" => {
                    let Some(name) = sargs.get(i + 1).cloned() else {
                        return Err("--worker needs a value".into());
                    };
                    if !crate::squad_store::valid_worker_name(&name) {
                        return Err(
                            "--worker needs a registry name ([A-Za-z0-9._-], <=64 chars)".into(),
                        );
                    }
                    worker = Some(name);
                    i += 1;
                }
                // The caller's preassigned session id for a harness whose
                // binding strategy is `preassigned`: the id rode into the
                // child at exec time, so the server can treat the pane as
                // addressable before its registry row exists.
                "--fno-id" => {
                    let Some(v) = sargs.get(i + 1) else {
                        return Err("--fno-id needs a value".into());
                    };
                    // Stored TRIMMED: the birthright key must equal the id
                    // the registry row later carries, or the two identity
                    // sources split and the pane reads unresolvable again.
                    let id = v.trim();
                    if id.is_empty() {
                        return Err("--fno-id needs a nonblank session id".into());
                    }
                    fno_id = Some(id.to_string());
                    i += 1;
                }
                "--workspace" | "--squad" | "-s" | "workspace" | "squad" => {
                    let Some(name) = sargs.get(i + 1).cloned() else {
                        return Err(format!("{tok} needs a value"));
                    };
                    if name.trim().is_empty() {
                        return Err("--workspace/-s needs a nonblank workspace name".into());
                    }
                    squad = Some(name);
                    i += 1;
                }
                "--split" | "-x" | "split" => {
                    let Some(v) = sargs.get(i + 1) else {
                        return Err(format!("{tok} needs a value"));
                    };
                    split = Some(parse_dir(v, "split/-x")?);
                    i += 1;
                }
                // exact placement: land in a named tab, adjacent to an
                // anchor pane.
                "--tab" => {
                    let Some(v) = sargs.get(i + 1) else {
                        return Err("--tab needs a value".into());
                    };
                    tab = Some(parse_tab_sel(v)?);
                    i += 1;
                }
                // Bare "at" mirrors bare "split" above: mux_spawn.py's
                // placement_args sends directives unprefixed.
                "--at" | "at" => {
                    let Some(v) = sargs.get(i + 1) else {
                        return Err("--at needs a value".into());
                    };
                    if v == "current" {
                        at_current = true;
                    } else {
                        at = Some(parse_u64(v, "--at")?);
                    }
                    i += 1;
                }
                // The named cell a split halves: `portal N`, a worker
                // name, or `current` (resolved here from FNO_PANE, the
                // way --at current is). Resolved server-side to the pane
                // the named cell's screen runs.
                "--from" | "from" => {
                    let Some(v) = sargs.get(i + 1) else {
                        return Err("--from needs a value".into());
                    };
                    if v == "current" {
                        at_current = true;
                    } else {
                        from = Some(v.to_string());
                    }
                    i += 1;
                }
                "--max-panes" => {
                    let Some(value) = sargs.get(i + 1) else {
                        return Err("--max-panes needs a value".into());
                    };
                    let parsed = value.parse::<usize>().map_err(|_| {
                        format!("--max-panes needs a positive integer, got {value:?}")
                    })?;
                    if parsed == 0 {
                        return Err("--max-panes needs a positive integer, got 0".into());
                    }
                    max_panes = Some(parsed);
                    i += 1;
                }
                "--size" => {
                    let Some(v) = sargs.get(i + 1) else {
                        return Err("--size needs a value like 144x40".into());
                    };
                    size = Some(parse_size(v)?);
                    i += 1;
                }
                "--width" | "--height" => {
                    let Some(v) = sargs.get(i + 1) else {
                        return Err(format!("{tok} needs a value"));
                    };
                    let Some(n) = parse_dim(v) else {
                        return Err(format!("{tok} needs an integer from 1 to 1000, got {v:?}"));
                    };
                    if tok == "--width" {
                        width = Some(n);
                    } else {
                        height = Some(n);
                    }
                    i += 1;
                }
                "--shot" | "--rect" | "--window-id" | "--timeout" => {
                    let Some(v) = sargs.get(i + 1) else {
                        return Err(format!("{tok} needs a value"));
                    };
                    match tok {
                        "--shot" => shot = Some(v.clone()),
                        "--rect" | "--window-id" if shot_area.is_some() => {
                            return Err("--rect and --window-id are one choice".into())
                        }
                        "--rect" => {
                            shot_area = Some(pane_shot::parse_rect(v).ok_or_else(|| {
                                format!("--rect needs x,y,w,h as four non-negative integers (w and h above 0), got {v:?}")
                            })?)
                        }
                        "--window-id" => {
                            shot_area =
                                Some(pane_shot::Area::Window(v.parse().map_err(|_| {
                                    format!("--window-id needs a number, got {v:?}")
                                })?))
                        }
                        _ => {
                            let secs =
                                v.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| {
                                    format!(
                                        "--timeout needs a positive number of seconds, got {v:?}"
                                    )
                                })?;
                            shot_timeout = Some(std::time::Duration::from_secs(secs));
                        }
                    }
                    i += 1;
                }
                t if t.starts_with("--") => return Err(format!("unknown flag: {t}")),
                _ => break, // first bare token begins the command argv
            }
            i += 1;
        }
        let argv = sargs[i..].to_vec();
        if shot.is_none() && (shot_area.is_some() || shot_timeout.is_some()) {
            return Err("--rect, --window-id and --timeout belong to --shot".into());
        }
        if shot.is_some() && !argv.is_empty() {
            return Err("--shot writes its own command; give it no payload after the flags".into());
        }
        if argv.is_empty() && shot.is_none() {
            return Err("pane run needs a command".to_string());
        }
        let mut fallback = PlacementFallback::NewTab;
        if at_current {
            // `--at current` resolves the calling pane from FNO_PANE here in the
            // one parser both high- and low-level callers route through, and opts
            // into strict placement (Refuse). FNO_SESSION selects the server via
            // resolve_session; a missing/invalid FNO_PANE is a usage error before
            // any process is spawned (AC1-ERR).
            if split.is_none() {
                return Err("--at current requires --split".to_string());
            }
            let fno_pane = std::env::var("FNO_PANE")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| {
                    "--at current requires a numeric FNO_PANE (run it inside a mux pane)"
                        .to_string()
                })?;
            at = Some(fno_pane);
            fallback = PlacementFallback::Refuse;
        }
        let placement = PanePlacement {
            target: squad
                .map(PaneTarget::SquadName)
                .unwrap_or(PaneTarget::CurrentRoute),
            split,
            tab,
            at,
            from,
            fallback,
            max_panes,
            fit,
            ..Default::default()
        };
        let size = match (size, width, height) {
            (s, None, None) => s,
            (None, Some(w), Some(h)) => Some((w, h)),
            (Some(_), _, _) => return Err("--size and --width/--height are one choice".into()),
            _ => return Err("--width and --height go together".into()),
        };
        if let Some((_, msg)) = crate::server::placement_fit::refuse_fit_with_geometry(&placement) {
            return Err(msg);
        }
        if let Some(out) = shot {
            let spec = pane_shot::ShotSpec {
                out,
                area: shot_area.unwrap_or(pane_shot::Area::Display),
                timeout: shot_timeout.unwrap_or(pane_shot::DEFAULT_TIMEOUT),
                cwd,
                placement,
            };
            return Ok(ParsedPane {
                session,
                json,
                cmd: PaneCmd::Shot(Box::new(spec)),
            });
        }
        return Ok(ParsedPane {
            session,
            json,
            cmd: PaneCmd::Run {
                cwd,
                argv,
                claim,
                worker,
                fno_id,
                placement,
                size,
            },
        });
    }

    // Every other command: a single flag/positional pass (no embedded argv).
    // The common flags stay loop arms (not MuxCommon::take) for the same
    // reason run has them inline: the commands' flag VALUES are arbitrary text,
    // and a fence-less pre-pass would strip a value that spells
    // --json/--server/--session instead of reading it.
    let mut session = None;
    let mut json = false;
    let mut all = false;
    let sargs = sargs_of(args)?;
    let mut lines = None;
    let mut text = None;
    let mut stdin = false;
    let mut guarded = false;
    let mut submit = false;
    let mut raw = false;
    let mut harness: Option<String> = None;
    let mut clear_composer = false;
    let mut hold_pass = false;
    let mut style_exception: Option<String> = None;
    let mut provenance: Option<String> = None;
    let mut quiet_ms = None;
    let mut hand_off_to: Option<String> = None;
    let mut seat_to: Option<u64> = None;
    let mut expected_child_pid = None;
    let mut pattern = None;
    let mut timeout_s = None;
    let mut pid = None;
    let mut block = None;
    let mut command_done = false;
    let mut direction = None;
    let mut focus = false;
    let mut fzf = false;
    let mut name = None;
    let mut fno_id = None;
    let mut positionals: Vec<String> = Vec::new();
    let mut i = 0;
    while i < sargs.len() {
        let tok = sargs[i].as_str();
        // One value read for a value-carrying flag; names the flag in the
        // refusal, the same voice the shared group uses.
        macro_rules! value_of {
            () => {
                match sargs.get(i + 1) {
                    Some(v) => {
                        i += 1;
                        v.clone()
                    }
                    None => return Err(format!("{tok} needs a value")),
                }
            };
        }
        match tok {
            "--json" | "-J" => json = true,
            // ls-only; the guard below refuses it on every other command.
            "--all" => all = true,
            "--server" | "--session" => {
                note_server_flag(tok);
                let Some(v) = sargs.get(i + 1) else {
                    return Err(format!("{tok} needs a value"));
                };
                session = Some(v.clone());
                i += 1;
            }
            // split/break/ls flags.
            "--direction" | "-d" => {
                let v = value_of!();
                direction = Some(parse_dir(&v, tok)?);
            }
            "--focus" => focus = true,
            // focus-only: open the interactive pane picker.
            "--fzf" => fzf = true,
            "--name" => name = Some(value_of!()),
            "--fno-id" => fno_id = Some(value_of!()),
            "--pid" => {
                let v = value_of!();
                pid = Some(parse_u64(&v, "--pid")? as u32);
            }
            "--lines" => {
                let v = value_of!();
                lines = Some(parse_u64(&v, "--lines")? as u16);
            }
            "--block" => {
                let v = value_of!();
                block = Some(parse_block_sel(&v)?);
            }
            "--command-done" => command_done = true,
            "--text" => text = Some(value_of!()),
            "--stdin" => stdin = true,
            "--guarded" => guarded = true,
            "--submit" => submit = true,
            "--raw" => raw = true,
            // Composer read-back opt-in: the harness name selects the
            // capabilities row whose keys drive the recovery loop.
            "--harness" => {
                harness = Some(value_of!());
            }
            // Send the harness's composer-clear keys and verify the empty
            // marker before any payload.
            "--clear-composer" => clear_composer = true,
            // (v94) Hidden: exists for the Rust hold gate's transport arms
            // (own send, control mail, parked replay), never interactive use.
            "--hold-pass" => hold_pass = true,
            "--style-exception" => style_exception = Some(value_of!()),
            "--source" => provenance = Some(value_of!()),
            "--quiet-ms" => {
                let v = value_of!();
                quiet_ms = Some(parse_u64(&v, "--quiet-ms")?);
            }
            "--pattern" => pattern = Some(value_of!()),
            // `pane kill --hand-off-to <socket>` is the opposite of a kill:
            // the keeper socket moves to that path and the child keeps
            // running. It rides `kill` because it is the same command from the
            // server's side - this pane stops being ours - and a second
            // command would duplicate the pane-resolution and refusal ladder.
            "--hand-off-to" => hand_off_to = Some(value_of!()),
            "--seat-to" => seat_to = Some(parse_u64(&value_of!(), "--seat-to")?),
            "--expect-child-pid" => {
                let v = value_of!();
                let pid = parse_u64(&v, "--expect-child-pid")?;
                if pid == 0 || pid > i32::MAX as u64 {
                    return Err("--expect-child-pid needs a positive process id".into());
                }
                expected_child_pid = Some(pid as u32);
            }
            "--timeout" => {
                let v = value_of!();
                timeout_s = Some(parse_u64(&v, "--timeout")?);
            }
            t if t.starts_with("--") => return Err(format!("unknown flag: {t}")),
            other => positionals.push(other.to_string()),
        }
        i += 1;
    }

    // A pane positional is a bare pane id (`76`) or a `<session>:<pane>`
    // selector (`main:76`) - the exact form the daemon's pane-worker
    // refusals print and the agents JSON contract documents as the kill
    // remedy. An explicit `--session` flag wins over the selector's
    // session, the same explicit-flag-first order `resolve_session`
    // applies to FNO_SESSION.
    let mut selector_session: Option<String> = None;
    let mut pane_arg = |what: &str| -> Result<u64, String> {
        let raw = positionals
            .first()
            .ok_or_else(|| format!("pane {what} needs a pane id"))?;
        let (session, pane) = parse_pane_ref(raw)?;
        if selector_session.is_none() {
            selector_session = session;
        }
        Ok(pane)
    };

    // Before the match: the Send arm below MOVES `style_exception`, and a
    // post-match validation would not compile. Same refusal shape as the
    // `--raw` check, which sits after only because bool is Copy.
    if style_exception.is_some() && !matches!(op, crate::cli_args::PaneOp::Send(_)) {
        return Err("--style-exception pairs only with pane send".into());
    }
    if all && !matches!(op, crate::cli_args::PaneOp::Ls(_)) {
        return Err("--all pairs only with pane ls".into());
    }
    if provenance.is_some() && !matches!(op, crate::cli_args::PaneOp::Send(_)) {
        return Err("--source pairs only with pane send".into());
    }
    let cmd = match op {
        crate::cli_args::PaneOp::Ls(_) => PaneCmd::Ls { fno_id, all },
        crate::cli_args::PaneOp::Read(_) => PaneCmd::Read {
            pane: pane_arg("read")?,
            lines,
            block,
        },
        crate::cli_args::PaneOp::Split(_) => PaneCmd::Split {
            pane: pane_arg("split")?,
            direction: direction
                .ok_or_else(|| "pane split needs --direction <left|right|up|down>".to_string())?,
            focus,
        },
        crate::cli_args::PaneOp::Break(_) => PaneCmd::Break {
            pane: pane_arg("break")?,
            name: name.filter(|n| !n.trim().is_empty()),
        },
        crate::cli_args::PaneOp::Focus(_) => {
            if fzf && positionals.len() > 1 {
                return Err("--fzf takes at most one node token".into());
            }
            let (target, session) = if fzf {
                let seed = positionals.first().map(|t| t.trim().to_string());
                let seed = seed.filter(|t| !t.is_empty());
                (FocusTarget::Pick { seed }, None)
            } else {
                parse_focus_target(positionals.first())?
            };
            if selector_session.is_none() {
                selector_session = session;
            }
            PaneCmd::Focus { target }
        }
        crate::cli_args::PaneOp::Send(_) => {
            let pane = pane_arg("send")?;
            let source = match (text, stdin) {
                (Some(_), true) => return Err("pane send takes --text OR --stdin, not both".into()),
                (Some(t), false) => SendSource::Text(t),
                (None, true) => SendSource::Stdin,
                // The bare-submit keystroke the attribution refusal names as
                // `--raw`: an omitted payload is an empty text ONLY when both
                // flags are present. Every other source-less form keeps the
                // arity error, because it expresses no operation.
                (None, false) if raw && submit => SendSource::Text(String::new()),
                (None, false) => return Err("pane send needs --text <s> or --stdin".into()),
            };
            PaneCmd::Send {
                pane,
                source,
                guarded,
                submit,
                raw,
                expected_identity: fno_id,
                style_exception,
                provenance,
                hold_pass,
                harness,
                clear_composer,
            }
        }
        crate::cli_args::PaneOp::Wait(_) => PaneCmd::Wait {
            pane: pane_arg("wait")?,
            quiet_ms,
            pattern,
            timeout_ms: timeout_s.unwrap_or(DEFAULT_WAIT_TIMEOUT_S) * 1000,
            command_done,
        },
        crate::cli_args::PaneOp::Kill(_) if seat_to.is_some() => {
            match (seat_to, expected_child_pid, &hand_off_to) {
                (Some(with), Some(child), None) => PaneCmd::Replace(pane_arg("kill")?, child, with),
                _ => return Err("--seat-to needs --expect-child-pid and no --hand-off-to".into()),
            }
        }
        crate::cli_args::PaneOp::Kill(_) => PaneCmd::Kill {
            pane: pane_arg("kill")?,
            hand_off_to,
            expected_child_pid,
        },
        crate::cli_args::PaneOp::Claim(_) => PaneCmd::Claim {
            pane: pane_arg("claim")?,
            // The holder is the CALLER (it outlives this one-shot CLI); the
            // parent pid is the honest default when --pid is not passed.
            pid: pid.unwrap_or_else(std::os::unix::process::parent_id),
        },
        crate::cli_args::PaneOp::Release(_) => PaneCmd::Release {
            pane: pane_arg("release")?,
        },
        // Both are handled before the generic parse: run's own loop, and
        // the keeper read.
        crate::cli_args::PaneOp::Run(_) | crate::cli_args::PaneOp::Keeper { .. } => {
            unreachable!("run and keeper parse in their own branches above")
        }
    };
    if fzf && !matches!(op, crate::cli_args::PaneOp::Focus(_)) {
        return Err("--fzf pairs only with pane focus".into());
    }
    if raw && !matches!(op, crate::cli_args::PaneOp::Send(_)) {
        return Err("--raw pairs only with pane send".into());
    }
    if expected_child_pid.is_some() && !matches!(op, crate::cli_args::PaneOp::Kill(_)) {
        return Err("--expect-child-pid pairs only with pane kill".into());
    }
    if session.is_none() {
        session = selector_session;
    }
    Ok(ParsedPane { session, json, cmd })
}

/// Resolve `pane run --cwd` to an absolute path CLIENT-side. The server is a
/// detached daemon with its own cwd, so a RELATIVE path would resolve against
/// the wrong directory there (gemini review). Absolute passes through; a
/// relative path is joined onto `client_cwd`; omitted defaults to `client_cwd`.
/// `client_cwd` is passed in (not read here) so the branch is unit-testable.
pub(crate) fn resolve_run_cwd(
    cwd: Option<String>,
    client_cwd: Option<std::path::PathBuf>,
) -> String {
    let join = |rel: &str| -> Option<String> {
        client_cwd
            .as_ref()
            .map(|d| d.join(rel).to_string_lossy().into_owned())
    };
    match cwd {
        Some(c) if std::path::Path::new(&c).is_absolute() => c,
        Some(c) => join(&c).unwrap_or(c),
        None => client_cwd
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

fn parse_dim(s: &str) -> Option<u16> {
    s.parse::<u16>().ok().filter(|n| (1..=1000).contains(n))
}

/// `--size 144x40`: columns, then rows, each 1..=1000.
pub(crate) fn parse_size(v: &str) -> Result<(u16, u16), String> {
    v.split_once('x')
        .and_then(|(c, r)| Some((parse_dim(c)?, parse_dim(r)?)))
        .ok_or_else(|| format!("--size needs <cols>x<rows> like 144x40, got {v:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    fn op_of(word: &str) -> crate::cli_args::PaneOp {
        use crate::cli_args::{MuxTail, PaneOp};
        let t = || MuxTail { tail: Vec::new() };
        match word {
            "run" => PaneOp::Run(t()),
            "send" => PaneOp::Send(t()),
            "read" => PaneOp::Read(t()),
            "focus" => PaneOp::Focus(t()),
            "kill" => PaneOp::Kill(t()),
            _ => panic!("no test op mapping for {word}"),
        }
    }

    /// `--fzf` carries at most one node token as the picker seed; bare
    /// `--fzf` keeps the unseeded roster.
    #[test]
    fn focus_fzf_takes_one_node_token_as_the_seed() {
        let pick = |a: &[&str]| parse_pane_args(&op_of("focus"), &os(a)).map(|p| p.cmd);
        let seeded = |seed: Option<&str>| PaneCmd::Focus {
            target: FocusTarget::Pick {
                seed: seed.map(str::to_string),
            },
        };
        assert_eq!(pick(&["--fzf", "df9e"]), Ok(seeded(Some("df9e"))));
        assert_eq!(pick(&["df9e", "--fzf"]), Ok(seeded(Some("df9e"))));
        assert_eq!(pick(&["--fzf"]), Ok(seeded(None)));
        assert_eq!(
            pick(&["--fzf", "df9e", "a632"]),
            Err("--fzf takes at most one node token".to_string())
        );
    }

    /// Moved from mux_cli.rs: this file owns the run grammar, the test
    /// travels with it. Leading flags are ours; the command argv (incl.
    /// ITS flags) is not; the preassigned id parses into the Run command.
    #[test]
    fn pane_parse_run_argv_rows() {
        let p = parse_pane_args(
            &op_of("run"),
            &os(&["--cwd", "/code/foo", "--", "claude", "--print", "hi"]),
        )
        .unwrap();
        assert_eq!(
            p,
            ParsedPane {
                session: None,
                json: false,
                cmd: PaneCmd::Run {
                    cwd: Some("/code/foo".into()),
                    argv: vec!["claude".into(), "--print".into(), "hi".into()],
                    claim: false,
                    placement: PanePlacement::default(),
                    worker: None,
                    fno_id: None,
                    size: None,
                },
            }
        );
        // The preassigned id parses into the Run command; a blank value
        // refuses at the parser like any value-carrying flag.
        let p = parse_pane_args(
            &op_of("run"),
            &os(&["--worker", "peer", "--fno-id", "019f-id", "--", "footnote"]),
        )
        .unwrap();
        assert!(matches!(
            p.cmd,
            PaneCmd::Run {
                worker: Some(ref w),
                fno_id: Some(ref id),
                ..
            } if w == "peer" && id == "019f-id"
        ));
        assert!(parse_pane_args(&op_of("run"), &os(&["--fno-id", " ", "--", "x"])).is_err());
        // The `--` is optional: the first bare token begins the argv.
        assert_eq!(parse_size("144x40"), Ok((144, 40)));
        assert!(parse_pane_args(&op_of("run"), &os(&["--size", "144", "sh"])).is_err());
        let run_size = |a: &[&str]| match parse_pane_args(&op_of("run"), &os(a)).map(|p| p.cmd) {
            Ok(PaneCmd::Run { size, .. }) => Ok(size),
            Ok(_) => unreachable!(),
            Err(e) => Err(e),
        };
        assert_eq!(
            run_size(&["--width", "144", "--height", "40", "sh"]),
            Ok(Some((144, 40)))
        );
        assert!(run_size(&["--width", "144", "sh"]).is_err());
        assert!(run_size(&["--width", "0", "--height", "40", "sh"]).is_err());
        assert!(run_size(&["--size", "9x9", "--width", "1", "--height", "1", "sh"]).is_err());
        let p = parse_pane_args(&op_of("run"), &os(&["echo", "marker"])).unwrap();
        assert!(
            matches!(p.cmd, PaneCmd::Run { argv, .. } if argv == vec!["echo".to_string(), "marker".into()])
        );
        // An empty command is a usage error.
        assert!(parse_pane_args(&op_of("run"), &os(&["--cwd", "/x"])).is_err());
        let kill = |args: &[&str]| parse_pane_args(&op_of("kill"), &os(args)).map(|p| p.cmd);
        let seat = ["7", "--seat-to", "9", "--expect-child-pid", "70"];
        assert_eq!(kill(&seat), Ok(PaneCmd::Replace(7, 70, 9)));
        assert!(kill(&["7", "--seat-to", "9"]).is_err(), "no child to check");

        let p = parse_pane_args(
            &op_of("run"),
            &os(&["squad", "review", "split", "left", "claude", "--print"]),
        )
        .unwrap();
        assert!(matches!(
            p.cmd,
            PaneCmd::Run {
                placement: PanePlacement {
                    tab: None,
                    at: None,
                    target: PaneTarget::SquadName(ref name),
                    split: Some(crate::tree::Dir::Left),
                    ..
                },
                ref argv,
                ..
            } if name == "review" && argv == &["claude", "--print"]
        ));
        let aliases = parse_pane_args(
            &op_of("run"),
            &os(&["-s", "review", "-x", "right", "--", "echo"]),
        )
        .unwrap();
        assert!(matches!(
            aliases.cmd,
            PaneCmd::Run {
                placement: PanePlacement {
                    tab: None,
                    at: None,
                    target: PaneTarget::SquadName(ref name),
                    split: Some(crate::tree::Dir::Right),
                    ..
                },
                ..
            } if name == "review"
        ));
        let long = parse_pane_args(
            &op_of("run"),
            &os(&["--squad", "review", "--split", "up", "--", "echo"]),
        )
        .unwrap();
        assert!(matches!(
            long.cmd,
            PaneCmd::Run {
                placement: PanePlacement {
                    tab: None,
                    at: None,
                    target: PaneTarget::SquadName(ref name),
                    split: Some(crate::tree::Dir::Up),
                    ..
                },
                ..
            } if name == "review"
        ));
        // --workspace is an alias for --squad (US2): same PaneTarget.
        let ws = parse_pane_args(
            &op_of("run"),
            &os(&["--workspace", "review", "--split", "up", "--", "echo"]),
        )
        .unwrap();
        assert!(matches!(
            ws.cmd,
            PaneCmd::Run {
                placement: PanePlacement {
                    target: PaneTarget::SquadName(ref name),
                    ..
                },
                ..
            } if name == "review"
        ));
        assert!(parse_pane_args(&op_of("run"), &os(&["squad", " ", "--", "echo"])).is_err());
        assert!(parse_pane_args(&op_of("run"), &os(&["--workspace", " ", "--", "echo"])).is_err());
        assert!(parse_pane_args(&op_of("run"), &os(&["split", "diagonal", "--", "echo"])).is_err());
        assert!(
            parse_pane_args(&op_of("run"), &os(&["--target", "review", "--", "echo"])).is_err()
        );
        // Bare "at" (mux_spawn.py's placement_args contract) used to have no
        // alias, so the parser broke its loop on "at" and folded it plus
        // everything after into argv instead of recognizing it as placement
        // - here paired with bare "split", the combo that crashed.
        let bare_at = parse_pane_args(
            &op_of("run"),
            &os(&["split", "right", "at", "3", "--json", "--", "codex"]),
        )
        .unwrap();
        assert!(bare_at.json);
        assert!(matches!(
            bare_at.cmd,
            PaneCmd::Run {
                placement: PanePlacement {
                    split: Some(crate::tree::Dir::Right),
                    at: Some(3),
                    ..
                },
                ref argv,
                ..
            } if argv == &["codex"]
        ));
    }

    #[test]
    fn pane_exit_fields_tells_success_failure_and_unknown_apart() {
        assert_eq!(
            pane_exit_fields(Some(PaneExitDetail::Success)),
            ("success", None)
        );
        assert_eq!(
            pane_exit_fields(Some(PaneExitDetail::Failure(17))),
            ("failure", Some(17))
        );
        assert_eq!(
            pane_exit_fields(Some(PaneExitDetail::Unknown)),
            ("unknown", None)
        );
        // A missing detail (older server, or genuinely never learned) reads
        // the same as an explicit `Unknown` - never as success.
        assert_eq!(pane_exit_fields(None), ("unknown", None));
        // `wait_exit_code` stays 12 for `PaneExited` regardless of detail:
        // no script reading the process exit code breaks.
        assert_eq!(wait_exit_code(WaitOutcome::PaneExited), EXIT_WAIT_EXITED);
    }
}
