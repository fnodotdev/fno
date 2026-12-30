//! Typed argv for the migrated `fno-agent` commands.
//!
//! One derive declaration per flag: for the commands it owns, this module IS the
//! flag registry, and its help strings are the only copy. Parsers run through
//! `try_parse_from`, so the caller keeps process ownership (clap never exits
//! inside library code) and maps failures through [`refusal_line`] into the
//! Footnote contract: one command-qualified line on stderr, exit 2.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

/// The shared machine-output group (contracts build on this): one
/// declaration of `--json`/`-J`, flattened into every command that emits it.
#[derive(Args, Debug)]
pub struct JsonOnly {
    /// Emit machine-readable JSON on stdout instead of human text
    #[arg(short = 'J', long)]
    pub json: bool,
}

/// `fno-agent restart`: swap a (possibly stale) daemon for the current
/// binary. `--json` is the machine surface the Python adapter invokes with
/// text summaries stay on stdout, one JSON object replaces them.
#[derive(Parser, Debug)]
#[command(name = "fno restart", no_binary_name = true)]
pub struct RestartArgs {
    /// Break-glass: SIGKILL the lockfile holder before any probe; plain restart drains gracefully
    #[arg(long)]
    pub force: bool,
    /// Also restart live mux servers: --stale-idle (pane-less stale-wire ones) by default, every live one with --mux
    #[arg(long)]
    pub mux: bool,
    /// Chain-only: swap only when the running daemon measures drifted; quiet exit 0 on fresh, down, or unknown
    #[arg(long)]
    pub if_drifted: bool,
    /// Ensure-only: swap only when the daemon measures down; quiet exit 0 when one is already serving (fresh, drifted, or unknown). The install tail's idempotent start.
    #[arg(long)]
    pub if_down: bool,
    /// Stop the daemon and keep it down: refuses every on-demand and launchd start until `--release`. The value is the reason, shown to whoever is refused.
    #[arg(long, value_name = "REASON", conflicts_with_all = ["release", "force", "mux", "if_drifted", "if_down", "keepers_only"])]
    pub hold: Option<String>,
    /// Lift a `--hold` and start the daemon
    #[arg(long, conflicts_with_all = ["force", "mux", "if_drifted", "if_down", "keepers_only"])]
    pub release: bool,
    /// Internal: run ONLY the stale-store-keeper cycle and print the keepers summary; never restarts the daemon or mux servers. The post-mux pass `fno restart --mux` drives after each kill.
    #[arg(long)]
    pub keepers_only: bool,
    /// Internal: leave the Codex app-server as it is. For a caller whose time limit is shorter than the swap.
    #[arg(long, hide = true)]
    pub no_codex_swap: bool,
    #[command(flatten)]
    pub json: JsonOnly,
}

/// `fno-agent scratch`: evals-loop scratch surgery over the jobs journal.
#[derive(Parser, Debug)]
#[command(name = "fno-agent scratch", no_binary_name = true)]
pub struct ScratchArgs {
    #[command(subcommand)]
    pub cmd: ScratchCmd,
}

#[derive(Subcommand, Debug)]
pub enum ScratchCmd {
    /// Rank stale scratch work and execute (or dry-run) the node moves
    Sweep(SweepArgs),
    /// Render the ranked human table from the journal (read-only)
    Report(ReportArgs),
}

/// Sweep options. An absent option keeps its configuration/default value; a
/// PRESENT option with a missing or malformed value is a refusal, never a
/// silent default.
#[derive(Args, Debug)]
pub struct SweepArgs {
    /// Sweep window in days (overrides the evals config block)
    #[arg(long, value_name = "N")]
    pub since_days: Option<i64>,
    /// Minimum divergence score a finding needs to surface (overrides the evals config block)
    #[arg(long, value_name = "N")]
    pub threshold: Option<usize>,
    /// Jobs directory to sweep (default: the state root's jobs dir)
    #[arg(long, value_name = "PATH")]
    pub jobs_dir: Option<PathBuf>,
    /// Print the planned node moves without executing them
    #[arg(long)]
    pub dry_run: bool,
    #[command(flatten)]
    pub json: JsonOnly,
}

/// Report options (read-only; narrower than sweep on purpose).
#[derive(Args, Debug)]
pub struct ReportArgs {
    /// Ranking window in days
    #[arg(long, value_name = "N")]
    pub since_days: Option<i64>,
    #[command(flatten)]
    pub json: JsonOnly,
}

/// `fno-agent review-summary`: the reviewed-at display line's inputs.
/// Branch and head are required for the display line; the caller turns a
/// parse failure into the command's deliberate silence (print nothing, exit 0),
/// never into a claim. `--evidence` replaces them: observer items on stdin,
/// their review evidence as JSON on stdout.
#[derive(Parser, Debug)]
#[command(name = "fno-agent review-summary", no_binary_name = true)]
pub struct ReviewSummaryArgs {
    /// Path to the .fno/events.jsonl ledger to read
    #[arg(long, value_name = "PATH")]
    pub events: Option<PathBuf>,
    /// Branch name the attestation must match
    #[arg(long, value_name = "BRANCH", required_unless_present_any = ["evidence", "ledger"])]
    pub branch: Option<String>,
    /// Head sha (prefix ok, min 7) the attestation must be pinned to
    #[arg(long, value_name = "SHA", required_unless_present_any = ["evidence", "ledger"])]
    pub head: Option<String>,
    /// Print the newest attestation per branch as one JSON array, newest first
    #[arg(long, conflicts_with_all = ["evidence", "branch", "head"])]
    pub ledger: bool,
    /// Read observer items as JSON on stdin and print their review evidence as JSON
    #[arg(long)]
    pub evidence: bool,
    /// The invocation flags as one JSON array of strings; --declared-round reads them
    #[arg(long, value_name = "JSON", requires = "declared_round")]
    pub flags: Option<String>,
    /// Machine read: with --flags, print {"declared_round": N} when the
    /// invocation carried --verify-fixes, naming the round the verify
    /// verifies; print nothing for any other flag set
    #[arg(long, requires = "flags")]
    pub declared_round: bool,
}

/// The spawn head's axis flags, parsed once and consumed by both the client's
/// spawn dispatch and the spawn-overlay inspection command: route,
/// provider, harness, model, effort, account, substrate. Tokens before the
/// provider argv fence that are not axis flags belong to the rest of the
/// spawn grammar and are ignored here; tokens after the fence are opaque
/// provider payload and never parsed.
#[derive(Parser, Debug, Default, PartialEq, Eq)]
#[command(
    name = "fno agent admit axes",
    no_binary_name = true,
    disable_help_flag = true,
    disable_version_flag = true
)]
pub struct SpawnAxes {
    /// Vendor/model route (vendor/model)
    #[arg(long)]
    pub route: Option<String>,
    /// Per-spawn account selection
    #[arg(long)]
    pub account: Option<String>,
    /// CLI binary axis: which harness launches
    #[arg(short = 'H', long)]
    pub harness: Option<String>,
    /// The retired axis fields stay declared because the spawn-overlay command's
    /// inspection shape names them; `scan` skips their spellings as non-axis
    /// tokens, so they stay unfilled and every live read answers None. The
    /// client-side grammar is the real gate: it refuses `--provider`
    /// (`--harness` owns the binary axis) and passes `--model`/`--effort`
    /// through per D2276.
    #[arg(short = 'P', long)]
    pub provider: Option<String>,
    #[arg(short = 'm', long)]
    pub model: Option<String>,
    #[arg(long)]
    pub effort: Option<String>,
    #[arg(long)]
    pub substrate: Option<String>,
}

impl SpawnAxes {
    /// The axis flag spellings this schema owns, short aliases included.
    /// Every other token is not an axis: the spawn grammar's own arms or the
    /// passthrough forwarding answers it, and scan ignores it.
    pub const AXIS_FLAGS: &'static [&'static str] = &[
        "--route",
        "--account",
        "--harness",
        "-H",
        "--substrate",
        "--as",
    ];

    /// The live lane vocabulary both `--as` and `--substrate` select from.
    pub const LANE_VALUES: &'static [&'static str] = &["pane", "thread", "headless", "cloud"];

    /// Parse the axis flags out of a spawn argv, stopping at the provider
    /// argv fence (`--argv` or bare `--`). Non-axis tokens belong to the rest
    /// of the spawn grammar or the harness-argv law and are ignored here, but
    /// the axes themselves are strict: a valueless live axis flag is an error
    /// in the voice the old cursor parser used, and a repeated live axis flag
    /// is refused so the client and the overlay can never read different
    /// values from the same argv.
    pub fn scan(toks: &[String]) -> Result<(SpawnAxes, usize), String> {
        let fence = toks.iter().position(|t| t == "--argv" || t == "--");
        let head_len = fence.unwrap_or(toks.len());
        let head = &toks[..head_len];
        // Collect only the live axis flag/value pairs, so the strict clap
        // parse never sees the non-axis flags the rest of the grammar owns.
        let mut pairs: Vec<String> = Vec::new();
        let mut i = 0;
        while i < head.len() {
            let tok = head[i].as_str();
            // Equals-form is a live spelling of the value axes (`--account=x`);
            // split it here so the strict clap parse sees flag and value.
            let (long, inline) = match tok.split_once('=') {
                Some((f, v)) if f.starts_with("--") && Self::AXIS_FLAGS.contains(&f) => {
                    (f, Some(v.to_string()))
                }
                _ => (tok, None),
            };
            if Self::AXIS_FLAGS.contains(&long) {
                if matches!(long, "--route" | "--account" | "--harness" | "-H") {
                    match inline {
                        Some(v) => {
                            pairs.push(long.to_string());
                            pairs.push(v);
                            i += 1;
                        }
                        None => {
                            if i + 1 >= head.len() || Self::looks_like_flag(&head[i + 1]) {
                                return Err(format!("{long} needs a value"));
                            }
                            pairs.push(long.to_string());
                            pairs.push(head[i + 1].clone());
                            i += 2;
                        }
                    }
                } else {
                    // The lanes both spellings select from: `--as` is the
                    // public axis, `--substrate` its live alias, and the
                    // vocabulary is the same four lanes for each. The Python
                    // seam's harness scan (`_RUST_PANE_HARNESSES`) only execs
                    // here for the harnesses a pane arm owns, so the binary
                    // door stays as wide as the Python door it replaced.
                    debug_assert!(long == "--as" || long == "--substrate");
                    let value = inline.or_else(|| head.get(i + 1).cloned());
                    let valid =
                        matches!(value.as_deref(), Some(v) if Self::LANE_VALUES.contains(&v));
                    if !valid {
                        let got = value.unwrap_or_default();
                        return Err(format!(
                            "{long} must be one of: pane, thread, headless, cloud (got {got})"
                        ));
                    }
                    let value = value.unwrap();
                    pairs.push("--substrate".to_string());
                    pairs.push(value);
                    i += if tok.contains('=') { 1 } else { 2 };
                }
            } else {
                i += 1;
            }
        }
        let cmd = <Self as clap::CommandFactory>::command();
        let matches = cmd
            .try_get_matches_from(pairs)
            .map_err(|e| refusal_line("fno agent spawn", &e))?;
        let axes = SpawnAxes {
            route: matches.get_one::<String>("route").cloned(),
            account: matches.get_one::<String>("account").cloned(),
            harness: matches.get_one::<String>("harness").cloned(),
            // provider/model/effort stay unfilled: their spellings are not
            // axes here (the client's tombstone and the passthrough law own
            // them), so every live read answers None.
            provider: None,
            model: None,
            effort: None,
            substrate: matches.get_one::<String>("substrate").cloned(),
        };
        Ok((axes, head_len))
    }

    fn looks_like_flag(tok: &str) -> bool {
        tok.starts_with('-') && tok != "-"
    }

    /// Drop the axis flag/value pairs from `toks`, keeping the fence and the
    /// provider payload byte-exact. `scan` must have accepted the same argv
    /// first: every surviving axis flag is paired with its value.
    pub fn strip_axes(toks: &[String], fence: usize) -> Vec<String> {
        let mut out = Vec::with_capacity(toks.len());
        let mut i = 0;
        while i < toks.len() {
            if i >= fence {
                out.extend_from_slice(&toks[i..]);
                break;
            }
            if Self::AXIS_FLAGS.contains(&toks[i].as_str()) {
                i += 2; // flag plus value; scan refused a missing value already
                continue;
            }
            if matches!(toks[i].split_once('='), Some((f, _)) if f.starts_with("--") && Self::AXIS_FLAGS.contains(&f))
            {
                i += 1; // the equals form carries its own value
                continue;
            }
            out.push(toks[i].clone());
            i += 1;
        }
        out
    }
}

/// Fold a token-leading U+2014 (em dash) or U+2013 (en dash) into `--`, the
/// shape iOS smart punctuation turns a typed `--` into. Only the FLAG region
/// folds: once a token is the `--` fence or `--argv`, the rest is provider
/// payload and stays byte-exact. A leading run of long dashes folds to one
/// `--` prefix, so a phone-typed `--model=x` arrives as a flag.
pub fn fold_phone_dashes(toks: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(toks.len());
    for tok in toks {
        let dash_run = tok
            .chars()
            .take_while(|c| *c == '\u{2014}' || *c == '\u{2013}')
            .count();
        let folded = if dash_run > 0 {
            format!("--{}", tok.chars().skip(dash_run).collect::<String>())
        } else {
            tok.clone()
        };
        let is_fence = folded == "--" || folded == "--argv";
        out.push(folded);
        if is_fence {
            out.extend(toks.iter().skip(out.len()).cloned());
            break;
        }
    }
    out
}

/// One command-qualified refusal line for a parse failure. The caller prints
/// it to stderr and exits 2; clap's own multi-line usage block never reaches
/// the operator.
pub fn refusal_line(cmd: &str, err: &clap::Error) -> String {
    let rendered = err.render().to_string();
    let first = rendered
        .lines()
        .next()
        .unwrap_or("invalid arguments")
        .trim()
        .trim_start_matches("error: ")
        .trim();
    format!("{cmd}: {first}")
}

#[cfg(test)]
#[path = "cli_args_tests.rs"]
mod tests;
