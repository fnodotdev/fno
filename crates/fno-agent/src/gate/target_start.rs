//! `fno do target start`: the native port of the Python command. One-command
//! cold-start: resolve the node, run the pre-allocation gates (hold,
//! containment, foreign holder), `fno agent workspace worktree ensure` the isolated tree,
//! bind an existing manifest (idempotent re-run / successor takeover), then
//! call the native init by its door with the flags forwarded - `--steps`
//! included, which the Python command never carried (the driver set
//! `TARGET_TURN_MODE` inline; ruling d-b7ef7d2d puts the flag here).
//!
//! The parity contract was `tests/golden/target_start/`, captured from the
//! Python leg, asserted by `tests/target_start_parity.rs` until the
//! orienter's python twin deleted and the suite went with it. Every receipt,
//! refusal and timeout keeps
//! the Python text; the 540s deadline and its per-stage grace keep their
//! values. The claim-acquiring leg stays the init helper's (one acquire per
//! session, unchanged); this module only reads claims, plus the one
//! successor re-acquire path.
//!
//! Known port degradation, fail-closed:
//! - The codex-desktop handoff's worktree-policy read walks the same config
//!   candidate order as `backlog::settings` (env > global > default) without
//!   Python's `_match_project_entry` slug machinery; an unreadable or
//!   invalid policy answers "no native handoff", the direction the Python
//!   caller already takes on a policy error.

use crate::bounded_cmd::{OutputBounded, LOCAL_SECS};
use crate::harness::Harness;
use crate::pid::Pid;
use regex::Regex;
use serde_json::{json, Value};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Instant;

use crate::backlog::target_binding::{self, Phase, Request};
use crate::paths::AgentsHome;
use crate::state::RegistryEntry;

/// Below the Claude Bash tool's 600s call cap, well below the 10+ minute
/// stalls this bound targets. Keep the Python value.
const START_DEADLINE_S: u64 = 540;
/// A stage's process group dies this long before the watchdog would.
const STAGE_GRACE_S: u64 = 15;
/// Bounds the setup hook well below the 10+ minute cleanup-leg stalls.
const SETUP_HOOK_TIMEOUT_S: u64 = 120;
const CODEX_NATIVE_HANDOFF_EXIT: i32 = 75;

const USAGE: &str = "usage: fno do target start <node|text> [--plan-path <path>] \
[--size S|M|L] [--model <m>] [--harness <h>] [--beastmode|--beast] [--no-merge] [--advisory] \
[--deliverables <n>] [--steps]\n";

/// A refusal: the message prints on stderr and the run exits with `code`.
struct Fail {
    message: String,
    code: i32,
}

fn refuse(message: impl Into<String>) -> Fail {
    Fail {
        message: message.into(),
        code: 1,
    }
}

fn fail_code(message: impl Into<String>, code: i32) -> Fail {
    Fail {
        message: message.into(),
        code,
    }
}

/// The parsed command surface. The node is the one positional.
struct Args {
    node: String,
    plan_path: Option<String>,
    size: Option<String>,
    model: Option<String>,
    harness: Option<String>,
    beastmode: bool,
    no_merge: bool,
    advisory: bool,
    deliverables: Option<i64>,
    steps: bool,
}

/// The argv both start sites hand to init. Only a typed `--size` goes through.
/// The node's own size does not: init turns size S into `no_external`, and the
/// stop gate then skips outside reviews.
fn init_args(node: &str, args: &Args, plan_path: Option<&str>, model: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = vec!["--input".into(), node.to_string()];
    let valued = [
        ("--plan-path", plan_path.map(str::to_string)),
        ("--size", args.size.clone()),
        ("--model", model.map(str::to_string)),
        ("--harness", args.harness.clone()),
        ("--deliverables", args.deliverables.map(|n| n.to_string())),
    ];
    for (flag, value) in valued {
        if let Some(value) = value {
            out.extend([flag.to_string(), value]);
        }
    }
    let switches = [
        ("--beastmode", args.beastmode),
        ("--no-merge", args.no_merge),
        ("--advisory", args.advisory),
        ("--steps", args.steps),
    ];
    out.extend(
        switches
            .into_iter()
            .filter(|(_, on)| *on)
            .map(|(flag, _)| flag.to_string()),
    );
    out
}

fn parse_args(rest: &[String]) -> Result<Args, Fail> {
    let mut node: Option<String> = None;
    let mut plan_path = None;
    let mut size = None;
    let mut model = None;
    let mut harness = None;
    let mut beastmode = false;
    let mut no_merge = false;
    let mut advisory = false;
    let mut deliverables = None;
    let mut steps = false;
    let mut it = rest.iter();
    while let Some(tok) = it.next() {
        match tok.as_str() {
            "--help" | "-h" => {
                print!("{USAGE}");
                print!(
                    "\nCold-start a worktree-isolated target session in ONE command.\n\n\
                     --steps  run this target one instructed step at a time; the\n\
                     \x20        flag forwards to init, which stamps turn_mode.\n\
                     --advisory  forward the no-PR intent to target init.\n"
                );
                return Err(Fail {
                    message: String::new(),
                    code: 0,
                });
            }
            "--plan-path" => plan_path = Some(next_value(&mut it, tok)?),
            "--size" => size = Some(next_value(&mut it, tok)?),
            "--model" | "-m" => model = Some(next_value(&mut it, tok)?),
            "--harness" | "-H" => harness = Some(next_value(&mut it, tok)?),
            // Retired spelling: the harness axis is --harness/-H. A value is
            // consumed so the error names the axis; any non-empty value refuses.
            "--provider" => {
                let value = next_value(&mut it, tok)?;
                if !value.trim().is_empty() {
                    return Err(fail_code(
                        "--provider was split at the axis rename: the CLI binary is \
                         --harness/-H; the route owns the model vendor \
                         (native form: docs/HARNESSES.md).",
                        2,
                    ));
                }
            }
            "--beastmode" | "--beast" => beastmode = true,
            "--no-merge" => no_merge = true,
            "--advisory" => advisory = true,
            "--deliverables" => {
                let raw = next_value(&mut it, tok)?;
                let parsed: i64 = raw.trim().parse().map_err(|_| {
                    fail_code(
                        format!(
                            "fno do target start: invalid --deliverables {raw:?}; \
                             expected a positive integer."
                        ),
                        2,
                    )
                })?;
                deliverables = Some(parsed);
            }
            "--steps" => steps = true,
            other => {
                if other.starts_with("--") {
                    return Err(usage_fail(&format!("unknown flag {other}")));
                }
                if node.is_some() {
                    return Err(usage_fail(&format!(
                        "unexpected extra argument {other:?}; the command takes one node"
                    )));
                }
                node = Some(other.to_string());
            }
        }
    }
    let node = match node {
        Some(n) if !n.trim().is_empty() => n,
        _ => return Err(usage_fail("the command takes a node id or feature text")),
    };
    Ok(Args {
        node,
        plan_path,
        size,
        model,
        harness,
        beastmode,
        no_merge,
        advisory,
        deliverables,
        steps,
    })
}

fn next_value<'a, I>(it: &mut I, flag: &str) -> Result<String, Fail>
where
    I: Iterator<Item = &'a String>,
{
    match it.next() {
        Some(v) => Ok(v.clone()),
        None => Err(usage_fail(&format!("flag {flag} needs a value"))),
    }
}

fn usage_fail(detail: &str) -> Fail {
    Fail {
        message: format!("usage: fno do target start: {detail}\n{USAGE}"),
        code: 2,
    }
}

/// The public entry: the door hands the argv after `do target start`.
pub fn run(rest: &[String]) -> i32 {
    let args = match parse_args(rest) {
        Ok(a) => a,
        Err(f) => return finish_fail(&f),
    };
    let deadline = Instant::now() + std::time::Duration::from_secs(START_DEADLINE_S);
    match run_body(&args, deadline) {
        Ok(code) => code,
        Err(f) => {
            let code = finish_fail(&f);
            eprintln!("{}", crate::target_orient::refused_lines(&f.message));
            code
        }
    }
}

fn finish_fail(f: &Fail) -> i32 {
    if !f.message.is_empty() {
        eprint!("{}", f.message);
        if !f.message.ends_with('\n') {
            eprintln!();
        }
    }
    f.code
}

fn run_body(args: &Args, deadline: Instant) -> Result<i32, Fail> {
    let mut node = args.node.clone();
    let mut plan_path = args.plan_path.clone();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    // Bare id: init binds. Scope may fork a child, so the binding check
    // runs first - only for a multi-word input (a scope) or an explicit
    // in-review allowance, exactly as the Python body gated it. A merge
    // hold does not gate this step: it binds the merge gate, and the start
    // notice names it (`note_merge_hold`, the cold-start body).
    let allow_in_review = std::env::var("TARGET_ALLOW_IN_REVIEW").as_deref() == Ok("1");
    if node.split_whitespace().count() > 1 || allow_in_review {
        let receipt = target_binding::prepare(
            &Request {
                input: node.clone(),
                node: None,
                plan_path: plan_path.clone(),
                phase: Phase::Start,
                allow_in_review,
            },
            &cwd,
        );
        if !receipt.message.is_empty() {
            eprintln!("{}", receipt.message);
        }
        if receipt.verdict == "refused" || (receipt.verdict == "forked" && is_linked_worktree(&cwd))
        {
            let next = receipt.next.as_ref().map(|next| format!("next: {next}"));
            return Err(Fail {
                message: next.unwrap_or_default(),
                code: receipt.exit_code(),
            });
        }
        if receipt.verdict == "forked" {
            node = receipt.effective_node.unwrap_or(node);
            plan_path = receipt.effective_plan.or(plan_path);
        }
    }

    // Boundary: already isolated -> no-op, create nothing. But first refuse
    // if a DIFFERENT live session holds this node's claim: this cwd is that
    // session's worktree and sharing its git index corrupts the build.
    if is_linked_worktree(&cwd) {
        let node_id = resolve_node_id(&node, None);
        if let Some((_, _, Some(holder))) = classify_holder(&node_id) {
            print_foreign_holder_park(&node_id, &holder, &cwd);
            return Err(Fail {
                message: String::new(),
                code: 1,
            });
        }
        if let Some(canonical) = codex_native_repo(&cwd) {
            return start_codex_native(
                &canonical,
                &cwd,
                &node_id,
                args,
                plan_path.as_deref(),
                deadline,
            );
        }
        if under_codex_worktrees(&cwd) {
            return Err(refuse(
                "fno do target start: this linked worktree is under CODEX_HOME, but \
                 native ownership could not be verified for the current Desktop \
                 thread and canonical repository; refusing to no-op or claim it.",
            ));
        }
        println!("already isolated at {}; nothing created.", cwd.display());
        // fno's own files must never dirty this tree either: the common-dir
        // write covers every worktree of this repository.
        super::exclude::ensure(&cwd);
        // Receipt-only here: nothing branches off the base on this path, so an
        // unresolvable remote degrades to the in-place spelling instead of
        // refusing a bind the tree does not need the ref for.
        let base_label = remote_base_ref(&cwd, false).unwrap_or_else(|| "in-place".to_string());
        if bind_worktree(
            &node_id,
            &cwd,
            &base_label,
            false,
            false,
            args.beastmode,
            args.no_merge,
            args.steps,
        )? {
            return Ok(rebind_on_success(&node_id, &cwd, 0));
        }
        // No manifest in this tree (a stranded session): bind the EXISTING
        // tree instead of creating one - skip ensure and setup entirely.
        return init_from_worktree(
            &node_id,
            &cwd,
            &base_label,
            false,
            false,
            "",
            args,
            plan_path.as_deref(),
            deadline,
        )
        .map(|code| rebind_on_success(&node_id, &cwd, code));
    }

    let repo_root_s = git_out(&cwd, &["rev-parse", "--show-toplevel"]);
    let Some(repo_root_s) = repo_root_s else {
        return Err(refuse(format!(
            "fno do target start: {} is not a git repository.",
            cwd.display()
        )));
    };
    let repo_root = PathBuf::from(repo_root_s);
    // fno's own files must never dirty this tree: register the ignore
    // patterns in the common dir so every worktree, created or existing,
    // hides them from git status. A push without a start still calls the
    // same helper itself.
    super::exclude::ensure(&repo_root);
    // One graph read feeds the slug resolution, the find, and the hold
    // notice. An unreadable graph on a node-shaped argument still refuses:
    // the node row carries the containment redirect, so a start that cannot
    // read it claims blind. Nothing was claimed.
    let entries = crate::target_init::graph_rows(&cwd);
    if entries.is_none() && crate::target_init::input_may_name_a_node(&node) {
        return Err(fail_code(
            &format!(
                "fno do target start: dispatch-hold-invalid: backlog graph is \
                 unreadable; refusing to claim blind. Nothing was claimed. Fix or \
                 restore {} and retry.",
                crate::target_init::graph_store_label(&cwd)
            ),
            2,
        ));
    }
    let node = resolve_node_id(&node, entries.as_deref());
    let start_node = entries.as_deref().and_then(|rows| {
        rows.iter()
            .find(|e| e.get("id").and_then(Value::as_str) == Some(node.as_str()))
            .cloned()
    });
    note_merge_hold(
        "fno do target start",
        start_node.as_ref(),
        entries.as_deref(),
    );
    // Redirect a contained node BEFORE `worktree ensure`: by init's gate the
    // worktree and branch would already exist beside the refusal.
    redirect_if_contained(start_node.as_ref(), entries.as_deref())?;
    let name = wt_name(&node);

    // Codex Desktop owns the only supported native worktree transition; the
    // retry from the registered linked worktree ran in the branch above. The
    // handoff receipt always exits 75, so nothing past this block runs native.
    if codex_desktop_handoff_policy(&repo_root) {
        if let Some((_, _, Some(holder))) = classify_holder(&node) {
            print_foreign_holder_park(&node, &holder, &repo_root);
            return Err(Fail {
                message: String::new(),
                code: 1,
            });
        }
        let Some(native_base) = remote_base_ref(&repo_root, true) else {
            return Err(Fail {
                message: String::new(),
                code: 1,
            });
        };
        let base = base_receipt(&repo_root, &native_base)?;
        request_codex_native_handoff(&repo_root, &node, &base, deadline);
    }

    // Init refuses without its helper, and a refusal after the claim would
    // leave the node held. Ask first.
    if !crate::target_init::resolve_init_script().is_file() {
        return Err(fail_code(
            &format!(
                "fno do target start: needs the footnote plugin (skills + hooks): {} \
                 Nothing was claimed.",
                crate::target_init::NO_PLUGIN_FILES
            ),
            2,
        ));
    }
    // Claim the node BEFORE the slow allocation steps (ensure, setup hook,
    // init): the 2026-10-17 incident killed init at the 540s bound and left a
    // half-made worktree with no claim and no manifest, so a re-dispatch read
    // the node free and no receipt could name a holder. The holder string
    // matches the init helper's own, and a same-holder acquire re-asserts,
    // so the helper's later claim stays the single ownership story. Released
    // when start itself fails before init runs; afterwards the claim belongs
    // to the helper.
    let early_claim = if start_node.is_some() {
        Some(early_node_claim(&node, &repo_root)?)
    } else {
        None
    };

    // 1. Create/reuse the worktree off origin/main via the ensure command (the
    //    one create/reuse path). Forward the current session's harness so a
    //    claude cold-start lands harness-native; no ambient marker omits it
    //    and ensure degrades to the external base. Plain `fno` off PATH.
    let ambient_harness = crate::claims::resolve_identity().1;
    let mut ensure_cmd = Command::new("fno");
    ensure_cmd
        .args(["agent", "workspace", "worktree", "ensure", "--repo"])
        .arg(&repo_root)
        .args(["--name", &name]);
    if let Some(harness) = ambient_harness.filter(|h| !h.is_empty()) {
        ensure_cmd.args(["--harness", &harness]);
    }
    let ens =
        crate::bounded_cmd::output_with_timeout_result(ensure_cmd, stage_timeout_secs(deadline));
    let Ok(ens) = ens else {
        release_early_claim(&early_claim);
        return Err(refuse(
            "fno do target start: worktree ensure failed (step: ensure): could not run fno",
        ));
    };
    if ens.status.code().is_none() {
        release_early_claim(&early_claim);
        let note = if early_claim.is_some() {
            "The early node claim was released; nothing was claimed."
        } else {
            "Nothing was claimed."
        };
        stage_timeout_exit("ensure", note);
    }
    let ens_out = String::from_utf8_lossy(&ens.stdout).trim().to_string();
    let ens_err = String::from_utf8_lossy(&ens.stderr).to_string();
    if !ens.status.success() || ens_out.is_empty() {
        release_early_claim(&early_claim);
        return Err(refuse(format!(
            "fno do target start: worktree ensure failed (step: ensure): {}",
            if ens_err.trim().is_empty() {
                "no path on stdout"
            } else {
                ens_err.trim()
            }
        )));
    }
    let wt_path = PathBuf::from(&ens_out);
    // Whether the tree is THIS invocation's creation decides the init-failure
    // receipt: ensure stamps created=true|false; an installed ensure that
    // predates the token is read through its reuse wording instead.
    let created_this_run = match Regex::new(r"\bcreated=(true|false)\b")
        .ok()
        .and_then(|re| re.captures(&ens_err))
    {
        Some(c) => c.get(1).map_or(false, |m| m.as_str() == "true"),
        None => !ens_err.contains("reusing"),
    };
    // ensure names the branch's provenance (continued/salvaged/fresh); a
    // re-dispatched worker must see it is continuing.
    let from_note = Regex::new(r" base=(\S+)")
        .ok()
        .and_then(|re| re.captures(&ens_err))
        .and_then(|c| c.get(1))
        .map(|m| format!("  from={}", m.as_str()))
        .unwrap_or_default();

    // policy=never: ensure returned the repo main checkout itself. Init still
    // runs, in place.
    let in_place = resolve_soft(&wt_path) == resolve_soft(&repo_root);

    // 2. Link the remaining shared non-fno state (the harness config dirs,
    //    the vault) via the canonical setup hook. Non-fatal: name a failure,
    //    never abort.
    if !in_place {
        let (rc, tail) = run_setup_worktree_hook(&repo_root, &wt_path);
        if rc != 0 && rc != -1 {
            eprintln!("fno do target start: setup-worktree.sh exited {rc} (non-fatal): {tail}");
        }
    }

    let base_label = if in_place {
        "in-place".to_string()
    } else {
        match remote_base_ref(&repo_root, false) {
            Some(b) => b,
            None => {
                release_early_claim(&early_claim);
                return Err(Fail {
                    message: String::new(),
                    code: 1,
                });
            }
        }
    };

    // Bind an existing manifest (idempotent re-run: never double-claim or
    // error) or fall through to a fresh init against this tree.
    match bind_worktree(
        &node,
        &wt_path,
        &base_label,
        in_place,
        !in_place,
        args.beastmode,
        args.no_merge,
        args.steps,
    ) {
        Ok(true) => return Ok(rebind_on_success(&node, &wt_path, 0)),
        Ok(false) => {}
        Err(f) => {
            release_early_claim(&early_claim);
            return Err(f);
        }
    }
    // 3. Init the session FROM the worktree (binds owner_cwd, claims the node
    //    exactly once - the helper's one-call claim).
    init_from_worktree(
        &node,
        &wt_path,
        &base_label,
        in_place,
        created_this_run,
        &from_note,
        args,
        plan_path.as_deref(),
        deadline,
    )
    .map(|code| rebind_on_success(&node, &wt_path, code))
}

/// Point this session's registry row at the node it now holds, before the
/// worker enters the worktree. A worker redirected to a second node keeps
/// a row naming its first node, and the relocation hook reads that row
/// first. The session id is the one init stamped in the manifest. A missing
/// manifest, id or row, or a failed write, changes nothing: the claims leg
/// of the hook still answers.
fn rebind_on_success(node: &str, wt_path: &Path, code: i32) -> i32 {
    if code != 0 {
        return code;
    }
    let sid = worktree_manifest(wt_path)
        .and_then(|m| std::fs::read_to_string(m).ok())
        .and_then(|text| crate::hook::stop::first_raw_field(&text, &["harness_session_id"]));
    let (Some(sid), Some(home)) = (sid, AgentsHome::from_env_opt()) else {
        return code;
    };
    let registry = home.registry_json();
    let stale = crate::state::load_registry(&registry)
        .ok()
        .and_then(|reg| crate::hook::worktree_relocation_allow::claimed_node(&reg, &sid))
        .is_some_and(|held| held != node);
    if stale {
        if let Err(e) = crate::state::update_registry(&registry, |reg| rebind_row(reg, &sid, node))
        {
            eprintln!("fno do target start: registry rebind to {node} failed (non-fatal): {e}");
        }
    }
    code
}

/// Rebind the first row the hook reads for `sid` to `node`. The basis is
/// cleared, because a claimed node reads as claimed by its absence. Returns
/// true when a row changed.
fn rebind_row(reg: &mut crate::state::Registry, sid: &str, node: &str) -> bool {
    let row = reg
        .entries
        .iter_mut()
        .find(|e| crate::hook::worktree_relocation_allow::row_names_session(e, sid));
    match row {
        Some(row) if row.node.as_deref() != Some(node) => {
            row.node = Some(node.to_string());
            row.node_basis = None;
            true
        }
        _ => false,
    }
}

fn stage_timeout_secs(deadline: Instant) -> u64 {
    let left = deadline
        .checked_duration_since(Instant::now())
        .map(|d| d.saturating_sub(std::time::Duration::from_secs(STAGE_GRACE_S)))
        .unwrap_or_default();
    std::cmp::max(1, left.as_secs())
}

/// The Python `_stage_timeout_exit` spelling; typer.Exit(124).
fn stage_timeout_exit(step: &str, extra: &str) -> ! {
    eprintln!(
        "fno do target start: step: {step} exceeded the {START_DEADLINE_S}s start \
         bound; its process group was killed. {extra}"
    );
    std::process::exit(124);
}

/// `git -C <cwd> <args>` stdout, trimmed, or None (the `_git_out` twin).
fn git_out(cwd: &Path, args: &[&str]) -> Option<String> {
    let out = fno_proto::git::git_at(cwd)
        .args(args)
        .output_bounded(LOCAL_SECS)
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// `Path.resolve()` without the existence requirement.
fn resolve_soft(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// True when `cwd` is inside a git LINKED worktree (git-dir != common-dir):
/// the location verdict `ok` condition in pure git terms.
fn is_linked_worktree(cwd: &Path) -> bool {
    let Some(gdir) = git_out(cwd, &["rev-parse", "--git-dir"]) else {
        return false;
    };
    let Some(common) = git_out(cwd, &["rev-parse", "--git-common-dir"]) else {
        return false;
    };
    resolve_soft(&abs_against(cwd, &gdir)) != resolve_soft(&abs_against(cwd, &common))
}

fn abs_against(cwd: &Path, p: &str) -> PathBuf {
    let path = Path::new(p);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

/// Filesystem-safe worktree name from a node id/slug or feature text
/// (`_wt_name`): non-name runs become one hyphen, strip, bound at 60, strip
/// again - truncation can land on a hyphen.
fn wt_name(node: &str) -> String {
    let lowered = node.trim().to_lowercase();
    let mut out = String::with_capacity(lowered.len());
    let mut prev_sep = false;
    for ch in lowered.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
            prev_sep = false;
        } else if !prev_sep {
            out.push('-');
            prev_sep = true;
        }
    }
    let stripped = out.trim_matches('-').to_string();
    let bounded: String = stripped.chars().take(60).collect();
    let stripped = bounded.trim_matches('-').to_string();
    if stripped.is_empty() {
        "target".to_string()
    } else {
        stripped
    }
}

/// The verified remote default-branch ref (`_remote_base_ref`). With `fetch`,
/// one refresh per (cwd, remote) per process; a fetch timeout warns and
/// carries on (the receipt's own base line reports `behind=unmeasured`), any
/// other fetch failure refuses.
fn remote_base_ref(cwd: &Path, fetch: bool) -> Option<String> {
    if fetch {
        let (ok, err) = refresh_remote(cwd, "origin");
        if !ok && err == TIMED_OUT {
            eprintln!(
                "fno do target start: remote refresh timed out; \
                 resolving the base against possibly stale refs."
            );
        } else if !ok {
            eprintln!(
                "fno do target start: could not refresh remote base: {}",
                if err.is_empty() {
                    "git fetch origin failed"
                } else {
                    &err
                }
            );
            return None;
        }
    }
    for candidate in ["origin/main", "origin/master"] {
        let spec = format!("{candidate}^{{commit}}");
        if git_out(cwd, &["rev-parse", "--verify", &spec]).is_some() {
            return Some(candidate.to_string());
        }
    }
    eprintln!("fno do target start: neither origin/main nor origin/master resolves.");
    None
}

/// Remote ref plus the actual fork commit, never a symbolic base claim.
fn base_receipt(cwd: &Path, base: &str) -> Result<String, Fail> {
    let Some(fork) = git_out(cwd, &["merge-base", "HEAD", base]) else {
        return Err(refuse(format!(
            "fno do target start: HEAD has no merge base with {base}; refusing \
             to report false base provenance."
        )));
    };
    Ok(format!("{base}@{}", &fork[..fork.len().min(12)]))
}

const TIMED_OUT: &str = "fetch timed out after 60s";

/// The Python fetch ran under `timeout=60`; keep the value.
const REMOTE_FETCH_BUDGET_S: u64 = 60;

/// Keys are `cwd|remote`. The Python twin keys the refspec too; start's two
/// callers both fetch the whole remote, so one key shape serves both sets.
fn fetch_state() -> &'static Mutex<(
    std::collections::HashSet<String>,
    std::collections::HashSet<String>,
)> {
    static STATE: std::sync::LazyLock<
        Mutex<(
            std::collections::HashSet<String>,
            std::collections::HashSet<String>,
        )>,
    > = std::sync::LazyLock::new(|| {
        Mutex::new((
            std::collections::HashSet::new(),
            std::collections::HashSet::new(),
        ))
    });
    &STATE
}

/// One fetch per (repo, remote) per process, 60s bound. A timeout is not a
/// fetch verdict: it lands in the second set and callers tell the two apart.
fn refresh_remote(cwd: &Path, remote: &str) -> (bool, String) {
    let key = format!("{}|{remote}", cwd.display());
    if let Ok(state) = fetch_state().lock() {
        if state.0.contains(&key) {
            return (true, String::new());
        }
        if state.1.contains(&key) {
            return (false, TIMED_OUT.to_string());
        }
    }
    let mut cmd = fno_proto::git::git_at(cwd);
    cmd.args(["fetch", "--quiet", remote]);
    let out = crate::bounded_cmd::output_with_timeout_result(cmd, REMOTE_FETCH_BUDGET_S);
    match out {
        Err(e) => (false, e.to_string()),
        Ok(o) if o.status.success() => {
            if let Ok(mut state) = fetch_state().lock() {
                state.0.insert(key);
            }
            (true, String::new())
        }
        Ok(o) if o.status.signal().is_some() => {
            // The bound killed the group and git never answered. A timeout is
            // not a fetch verdict, and the key lands in the second set so the
            // next caller of this remote pays no second 60s.
            if let Ok(mut state) = fetch_state().lock() {
                state.1.insert(key);
            }
            (false, TIMED_OUT.to_string())
        }
        Ok(o) => (false, String::from_utf8_lossy(&o.stderr).trim().to_string()),
    }
}

/// `_truthful_base`: the base label with a MEASURED distance, or an explicit
/// unmeasured marker. `measure=false` is the idempotent path's spelling: no
/// network. ONE renderer decides the shape of every base receipt.
fn truthful_base(cwd: &Path, base_label: &str, measure: bool) -> String {
    if base_label == "in-place" {
        return base_label.to_string();
    }
    if !measure {
        return unmeasured_base(base_label, "idempotent-path-does-no-network");
    }
    let bare = base_label.rsplit_once('@').map_or(base_label, |(b, _)| b);
    let Some((remote, _)) = bare.split_once('/') else {
        // No `<remote>/<branch>` shape means the label names a LOCAL ref, and
        // `HEAD..<local-branch>` is exactly the stale-ref silent zero this
        // function exists to refuse.
        return unmeasured_base(base_label, "base-names-no-remote-ref");
    };
    let (ok, err) = refresh_remote(cwd, remote);
    if !ok {
        return unmeasured_base(
            base_label,
            if err == TIMED_OUT {
                "fetch-timed-out"
            } else {
                "fetch-failed"
            },
        );
    }
    let count =
        git_out(cwd, &["rev-list", "--count", &format!("HEAD..{bare}")]).unwrap_or_default();
    if !count.is_empty() && count.chars().all(|c| c.is_ascii_digit()) {
        format!("{base_label} behind={count}")
    } else {
        unmeasured_base(base_label, "rev-list-failed")
    }
}

fn unmeasured_base(base_label: &str, why: &str) -> String {
    format!("{base_label} behind=unmeasured:{why}")
}

/// scripts/setup/setup-worktree.sh inside the new worktree; (-1, "") when the
/// script is absent (silently tolerated), 124 when its group was killed.
fn run_setup_worktree_hook(repo_root: &Path, worktree_path: &Path) -> (i32, String) {
    let script = repo_root
        .join("scripts")
        .join("setup")
        .join("setup-worktree.sh");
    if !script.exists() {
        return (-1, String::new());
    }
    let mut cmd = Command::new("bash");
    cmd.arg(&script)
        .current_dir(worktree_path)
        .env("CANONICAL", repo_root)
        .env("WORKTREE", worktree_path);
    match crate::bounded_cmd::output_with_timeout_result(cmd, SETUP_HOOK_TIMEOUT_S) {
        Ok(out) if out.status.code() == Some(0) => (0, String::new()),
        Ok(out) => {
            let raw = if out.stderr.is_empty() {
                String::from_utf8_lossy(&out.stdout).to_string()
            } else {
                String::from_utf8_lossy(&out.stderr).to_string()
            };
            let tail: String = raw
                .chars()
                .rev()
                .take(500)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            (out.status.code().unwrap_or(1), tail)
        }
        Err(_) => (-1, String::new()),
    }
}

// ---------------------------------------------------------------------------
// Claim classification + the bind path
// ---------------------------------------------------------------------------

/// The manifest for a worktree: the worktree slice of the space when that
/// exists, else the checkout-local `.fno/target-state.md`, else None. A
/// symlinked manifest reads as absent (the init helper owns that file).
pub(crate) fn worktree_manifest(wt_path: &Path) -> Option<PathBuf> {
    let space = crate::paths::worktree_space_dir(wt_path).join("target-state.md");
    if space.is_file() && !space.is_symlink() {
        return Some(space);
    }
    let legacy = wt_path.join(".fno").join("target-state.md");
    if legacy.is_file() && !legacy.is_symlink() {
        return Some(legacy);
    }
    None
}

fn manifest_identity(manifest: &Path) -> String {
    let text = std::fs::read_to_string(manifest).unwrap_or_default();
    let field =
        |key| crate::hook::stop::first_raw_field(&text, &[key]).unwrap_or_else(|| "?".into());
    format!(
        "manifest={}  session_id={}  harness_session_id={}",
        manifest.display(),
        field("session_id"),
        field("harness_session_id")
    )
}

/// The manifest's claimed `graph_node_id`, or None if absent/null/unreadable.
fn manifest_node_id(manifest: &Path) -> Option<String> {
    let text = std::fs::read_to_string(manifest).ok()?;
    let re = Regex::new(r"(?m)^graph_node_id\s*:\s*(.+)$").ok()?;
    let val = re.captures(&text)?.get(1)?.as_str().trim().to_string();
    let val = val.trim_matches('"').trim_matches('\'').to_string();
    if val.is_empty() || val == "null" {
        None
    } else {
        Some(val)
    }
}

/// The manifest's turn mode; None when the line is absent, which is an
/// ordinary (looping) run - the helper writes the line only for steps.
fn manifest_turn_mode(manifest: &Path) -> Option<String> {
    let text = std::fs::read_to_string(manifest).ok()?;
    let re = Regex::new(r"(?m)^turn_mode\s*:\s*(.+)$").ok()?;
    let val = re.captures(&text)?.get(1)?.as_str().trim().to_string();
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

/// The graph node row for an exact id, or None. An archived row reads as
/// absent, exactly like the Python `_find_node` readback.
fn find_node(node_id: &str, entries: Option<&[Value]>) -> Option<Value> {
    let rows = match entries {
        Some(rows) => rows.to_vec(),
        None => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            crate::target_init::graph_rows(&cwd)?
        }
    };
    let hit = crate::backlog::node_ref::find_node(&rows, node_id)?;
    if truthy(hit.get("archived_at")) {
        return None;
    }
    Some(hit.clone())
}

/// `claim_status` for `node:<id>` as `(state, record)`. A corrupted claim
/// reads as free (a re-acquire candidate) so an unreadable claims dir never
/// wedges start - the Python probe's exception arm.
fn read_node_claim(
    node_id: &str,
) -> (
    crate::claims::ClaimState,
    Option<crate::claims::ClaimRecord>,
) {
    let (state, rec) = crate::claims::status(&format!("node:{node_id}"), None);
    if matches!(state, crate::claims::ClaimState::Corrupted) {
        return (crate::claims::ClaimState::Free, None);
    }
    (state, rec)
}

/// True iff `holder` is THIS session's identity (any claim state). THE one
/// own-session check, shared verbatim by the start pre-check and the init
/// helper's adopt door (`fno agent claim adopt-flags`), so a claim one
/// surface adopts the other can never refuse - start once parked its own
/// beneficiary while init adopted it. The rungs mirror init's: the spawn's
/// env carrier, the exact session holder, the launch-window handover
/// (worker name, registry row, recorded session id, suspect takeover),
/// then durable session pid + machine. An uncapturable own pid reads as
/// not-ours: park or re-acquire, never assume ownership.
pub(crate) fn claim_names_current_session(holder: &str, rec: &crate::claims::ClaimRecord) -> bool {
    // The spawn exports its holder in the worker's environment; naming it
    // exactly is the successorship proof, and the acquire re-checks holder
    // equality. Start once parked its own beneficiary (measured 2026-11-13).
    if let Ok(carrier) = std::env::var("FNO_NODE_CLAIM_HOLDER") {
        if !carrier.is_empty() && carrier == holder {
            return true;
        }
    }
    for env_var in ["TARGET_SESSION_ID", "CODEX_THREAD_ID"] {
        if let Ok(own) = std::env::var(env_var) {
            if !own.is_empty() && holder == format!("target-session:{own}") {
                return true;
            }
        }
    }
    let home = AgentsHome::from_env();
    let owned =
        crate::spawn_context::resolve_self_identity(&|k| std::env::var(k).ok(), None, None, &home);
    let own_sid = owned
        .session_id
        .clone()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(sid) = &own_sid {
        if holder == format!("target-session:{sid}") {
            return true;
        }
    }
    // A launch-window claim names its worker, not its session: the spawn
    // wrote `spawn-handover:<worker>` before this session existed. The
    // registry join and the name rung below are the only proofs, and an
    // unresolvable row once refused here (measured live 2026-10-26).
    if let Some(worker) = holder.strip_prefix(crate::claim_commands::HANDOVER_HOLDER_PREFIX) {
        // The dispatch name rides the environment for workers whose registry
        // row is not resolvable yet.
        if std::env::var("FNO_WORKER_NAME")
            .ok()
            .is_some_and(|n| n.trim() == worker)
        {
            return true;
        }
        let entries = crate::state::load_registry(&home.registry_json())
            .map(|r| r.entries)
            .unwrap_or_default();
        if handover_row_is_ours(&entries, worker, own_sid.as_deref()) {
            return true;
        }
        // The harness stamps its own session id into the worker's env. A
        // spawned row can carry no pid, and the resolver can decline an env
        // it reads as inherited; the stamped id still names the row.
        let env_sid = std::env::var("CLAUDE_CODE_SESSION_ID").ok();
        if handover_row_is_ours(&entries, worker, env_sid.as_deref()) {
            return true;
        }
        // The pid proof: a worker whose session-id markers do not resolve
        // in its own subprocess still descends from the harness process the
        // spawn registered under its name.
        let (ambient_pid, _) = crate::spawn_context::session_identity_ambient(std::process::id());
        if handover_row_pid_is_ours(&entries, worker, ambient_pid) {
            return true;
        }
        // The session-id proof: a beneficiary stamp naming THIS session
        // adopts, the respawned worker whose earlier process still holds
        // the window (measured live 2026-10-30).
        if handover_beneficiary_is(rec, own_sid.as_deref()) {
            return true;
        }
        // A fresh window stores no minter metadata, and its session_id is
        // whoever wrote it, so either id joins the launch record it names:
        // the launcher writes it before the child exists, and only the
        // child itself claims it, so a spawner's own id never answers
        // there for this worker's name.
        for sid in [own_sid.as_deref(), env_sid.as_deref()] {
            if handover_launch_record_names_session(&home.root(), worker, rec, sid) {
                return true;
            }
        }
        if handover_launch_record_names_node(&home.root(), worker, rec, env_sid.as_deref()) {
            return true;
        }
        // The native lane hands its worker no env carrier, and its row holds
        // only the bare session handle until the title push lands. Claude's
        // own job record keeps the `--name` the daemon launched the session
        // under, so it answers at the first `target start` when the record
        // join above found nothing to claim.
        let claude = crate::claude_ask::ClaudeHome::from_env();
        for sid in [own_sid.as_deref(), env_sid.as_deref()] {
            if handover_claude_job_names_worker(&claude, worker, sid) {
                return true;
            }
        }
        // A launch window that outlived its launcher: the pid probe proves
        // the spawner gone (basis pid-absent) while the TTL grace still
        // runs (state suspect), so the named worker never reached init.
        // A pid-unavailable suspect stays refused (measured live 2026-10-28).
        let (state, basis) = crate::claim_commands::status_verdict(rec);
        if matches!(state, crate::claims::ClaimState::Suspect)
            && basis == crate::claims::basis::PID_ABSENT
        {
            return true;
        }
        return false;
    }
    if rec.pid_unavailable {
        return false;
    }
    let (own_pid, _harness) = crate::spawn_context::session_identity_ambient(std::process::id());
    let same_machine = crate::claims::is_same_machine(&rec.host, rec.machine_id.as_deref());
    matches!(own_pid, Some(p) if rec.pid == Some(p as i32)) && same_machine
}

/// True when the window carries a beneficiary stamp naming `own_sid`: a
/// session_id distinct from the `dispatched_by_session` minter, the pair
/// the birth transfer and the init rebind write. Every writer of that
/// metadata stores the minter, and a window with no metadata records
/// whoever minted it, so neither shape proves a beneficiary here; the
/// launch-record join decides those.
fn handover_beneficiary_is(rec: &crate::claims::ClaimRecord, own_sid: Option<&str>) -> bool {
    fn trimmed(s: Option<&str>) -> Option<&str> {
        s.map(str::trim).filter(|s| !s.is_empty())
    }
    let (Some(recorded), Some(minter), Some(own)) = (
        trimmed(rec.session_id.as_deref()),
        trimmed(rec.dispatched_by_session()),
        trimmed(own_sid),
    ) else {
        return false;
    };
    !crate::claims::same_session_id(recorded, minter)
        && crate::claims::same_session_id(recorded, own)
}

/// The env-stamped id against the launch record the id names. The env id
/// is inheritable (a child carries its spawner's copy) and a fresh window
/// stores no minter metadata, so the window's recorded session counts as
/// the beneficiary stamp only when the launch record claims the same id
/// for a child answering to the worker's name: the launcher writes the
/// record before the child exists, and the child session claims it, so a
/// spawner's own id reads `launcher_session` there, never `child_session`.
fn handover_launch_record_names_session(
    root: &Path,
    worker: &str,
    rec: &crate::claims::ClaimRecord,
    env_sid: Option<&str>,
) -> bool {
    let recorded = rec
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let own = env_sid.map(str::trim).filter(|s| !s.is_empty());
    let (Some(recorded), Some(own)) = (recorded, own) else {
        return false;
    };
    if !crate::claims::same_session_id(recorded, own) {
        return false;
    }
    crate::spawn::launch_record::claimed_edge(root, own).is_some_and(|r| {
        r.child_session
            .as_deref()
            .is_some_and(|c| crate::claims::same_session_id(c, own))
            && r.launch.name.as_deref() == Some(worker)
    })
}

/// How far the launch record's stamp may sit from the window's mint time.
const HANDOVER_LAUNCH_SKEW_MS: u64 = 60_000;

/// The launch record this session claimed, joined to the window by node. A
/// thread launch carries no worker name (its title lands after the first
/// turn) and a fresh window stores no session id, so the label rungs and the
/// name join above have nothing to match at the first `target start`. The
/// launcher wrote this record before the child existed and the child claimed
/// it under its own session id, so a record that names the window's node
/// and no other worker proves the window was reserved for this session. A
/// record naming a different worker belongs to that worker's window. The
/// launcher mints the window and writes the record in one step, so a record
/// stamped far from the window's mint time belongs to a later launch for the
/// same node, never to this window.
fn handover_launch_record_names_node(
    root: &Path,
    worker: &str,
    rec: &crate::claims::ClaimRecord,
    env_sid: Option<&str>,
) -> bool {
    let Some(own) = env_sid.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let Some(node) = rec.key.strip_prefix("node:") else {
        return false;
    };
    crate::spawn::launch_record::claimed_edge(root, own).is_some_and(|r| {
        r.child_session
            .as_deref()
            .is_some_and(|c| crate::claims::same_session_id(c, own))
            && r.launch.node.as_deref() == Some(node)
            && r.launch.name.as_deref().is_none_or(|n| n == worker)
            && r.launched_at_ms.abs_diff(rec.acquired_at) <= HANDOVER_LAUNCH_SKEW_MS
    })
}

/// True when `holder` is a launch-window handover and claude's job record
/// for `sid` names its worker. A fresh thread has no registry row, manifest
/// or claimed launch record at its first tool call, so the job record is
/// the one identity it can already show.
pub(crate) fn handover_job_names_holder(
    claude: &crate::claude_ask::ClaudeHome,
    holder: &str,
    sid: &str,
) -> bool {
    holder
        .strip_prefix(crate::claim_commands::HANDOVER_HOLDER_PREFIX)
        .filter(|worker| !worker.is_empty())
        .is_some_and(|worker| handover_claude_job_names_worker(claude, worker, Some(sid)))
}

/// True when the claude job record for `sid`'s own 8-character head names
/// `worker` as the `--name` the session was launched with. The job dir is
/// keyed by this session's head, so a spawner's id reads the spawner's job and
/// never the child's; a head that is not a plain id reads nothing.
fn handover_claude_job_names_worker(
    claude: &crate::claude_ask::ClaudeHome,
    worker: &str,
    sid: Option<&str>,
) -> bool {
    let Some(sid) = sid.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let head = crate::identity::canonical_handle(sid);
    if !head
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(claude.jobs_dir_for(&head).join("state.json")) else {
        return false;
    };
    #[derive(serde::Deserialize)]
    struct JobState {
        #[serde(default, rename = "respawnFlags")]
        respawn_flags: Vec<String>,
    }
    let Ok(job) = serde_json::from_str::<JobState>(&text) else {
        return false;
    };
    let mut tokens = job.respawn_flags.iter().map(String::as_str);
    while let Some(token) = tokens.next() {
        if token == "--name" || token == "-n" {
            return tokens.next() == Some(worker);
        }
    }
    false
}

/// True when the registry rows carry a row answering to `worker` whose session
/// id equals this session's own. The session id is the identity proof; the
/// `worker` half matches labels only - the row `name`, the harness title, or
/// an alias - because a store adopt names its row after the bare session
/// handle and the dispatch name rides the title. A `--bg` mint can leave
/// `harness_session_id` unresolved and track the row as spawning on the
/// claude job id alone, which is a pure prefix of the session uuid, so an
/// unresolved row joins by that prefix. A resolved id that differs still
/// refuses. Rows come from the caller, so the join stays testable without a
/// store.
pub(crate) fn handover_row_is_ours(
    entries: &[RegistryEntry],
    worker: &str,
    own_sid: Option<&str>,
) -> bool {
    let Some(own) = own_sid.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    entries.iter().any(|e| {
        let labelled = e.name == worker
            || e.harness_title.as_deref() == Some(worker)
            || e.aliases.iter().any(|a| a == worker);
        if !labelled {
            return false;
        }
        match e.harness_session_id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => id == own,
            _ => job_id_prefixes_session(&e.short_id, own),
        }
    })
}

/// True when `job_id` (the claude jobId a `--bg` mint records in `short_id`)
/// is a full 8-character prefix of `session`. A shorter or empty id proves
/// nothing.
fn job_id_prefixes_session(job_id: &str, session: &str) -> bool {
    let job = job_id.trim();
    job.len() >= 8
        && session.len() >= job.len()
        && session.is_char_boundary(job.len())
        && session[..job.len()].eq_ignore_ascii_case(job)
}

/// True when a registry row answering to `worker` carries this session's own
/// durable pid. Same label arms as `handover_row_is_ours`; the pid replaces
/// the session id for a worker whose id markers do not resolve.
pub(crate) fn handover_row_pid_is_ours(
    entries: &[RegistryEntry],
    worker: &str,
    own_pid: Option<u32>,
) -> bool {
    let Some(own) = own_pid else {
        return false;
    };
    entries.iter().any(|e| {
        e.pid == Some(own)
            && (e.name == worker
                || e.harness_title.as_deref() == Some(worker)
                || e.aliases.iter().any(|a| a == worker))
    })
}

/// True when the manifest's node is the requested node's graph parent: the
/// fork receipt's own remedy (`fno do target start <child>`) re-binding this
/// tree. The receipt guarantees the relationship and the graph row names it
/// again; anything else is another node's session and keeps the refusal.
fn row_names_requester_as_child(mnode: &str, child_row: Option<&Value>) -> bool {
    child_row
        .and_then(|r| r.get("parent"))
        .and_then(Value::as_str)
        == Some(mnode)
}

/// Re-point a parent-node manifest at its forked child after the child claim
/// lands: the node lines and the claim pair follow the child, the parent's
/// plan binding resets (the child binds its own), and every other line stays
/// byte-identical. Field positions keep frontmatter parsing intact; the
/// dropped ttl line falls back to the stop gate's 2h default.
fn rebind_manifest_content_for_child(content: &str, child: &str, holder: &str) -> String {
    let mut out = String::with_capacity(content.len() + 128);
    for line in content.lines() {
        let trimmed = line.trim_start();
        let replacement: Option<String> = if trimmed.starts_with("input:") {
            Some(format!("input: \"{child}\""))
        } else if trimmed.starts_with("plan_path:") {
            Some("plan_path: \"\"".to_string())
        } else if trimmed.starts_with("graph_node_id:") {
            Some(format!("graph_node_id: {child}"))
        } else if trimmed.starts_with("target_claim_key:") {
            Some(format!("target_claim_key: \"node:{child}\""))
        } else if trimmed.starts_with("target_claim_holder:") {
            Some(format!("target_claim_holder: \"{holder}\""))
        } else if trimmed.starts_with("target_claim_ttl:") {
            None
        } else {
            Some(line.to_string())
        };
        if let Some(line_out) = replacement {
            out.push_str(&line_out);
            out.push('\n');
        }
    }
    out
}

/// The side-effectful half: flock + read + rewrite under the same manifest
/// lock `fno do state set` holds, reusing the claim-refresh module's writer.
/// The claim already landed, so a failed rewrite leaves the claim live and
/// the tree's manifest stale - named on stderr, never fatal to the receipt.
fn rebind_manifest_for_child(manifest: &Path, child: &str, holder: &str) {
    if holder.is_empty() {
        // reacquire_node_claim already refused an unattributable session, so
        // this is defense, not the expected path: an empty holder line would
        // poison the manifest the stop gate reads.
        eprintln!("target start: child manifest rebind skipped for {child}: no holder");
        return;
    }
    let Some(_lock) = crate::claim_cli::manifest_refresh::lock_manifest(manifest) else {
        eprintln!(
            "target start: child manifest rebind skipped: {} stayed locked",
            manifest.display()
        );
        return;
    };
    let Ok(content) = std::fs::read_to_string(manifest) else {
        eprintln!(
            "target start: child manifest rebind skipped for {child}: unreadable {}",
            manifest.display()
        );
        return;
    };
    let out = rebind_manifest_content_for_child(&content, child, holder);
    if let Err(e) = crate::claim_cli::manifest_refresh::atomic_write(manifest, &out) {
        eprintln!("target start: child manifest rebind failed for {child}: {e}");
    }
}

fn rebind_manifest_content_for_successor(
    content: &str,
    predecessor: &str,
    successor: &str,
    legacy: &str,
    pid: Option<u32>,
    started: &str,
) -> Option<String> {
    if crate::hook::stop::first_raw_field(content, &["harness_session_id"]).as_deref()
        != Some(predecessor)
    {
        return None;
    }
    let (harness, other) = if legacy == "codex_thread_id" {
        ("codex", "claude_session_id")
    } else {
        ("claude", "codex_thread_id")
    };
    let mut fields = vec![
        ("harness", harness.to_string()),
        (other, "null".to_string()),
        ("harness_session_id", successor.to_string()),
        (legacy, successor.to_string()),
        (
            "owner_pid",
            pid.map_or_else(|| "null".to_string(), |pid| pid.to_string()),
        ),
        ("owner_started_at", started.to_string()),
        (
            "target_claim_holder",
            format!("\"target-session:{successor}\""),
        ),
    ];
    let mut out = String::with_capacity(content.len() + 128);
    for line in content.split_inclusive('\n') {
        let key = line.split_once(':').map(|(key, _)| key.trim());
        if let Some(index) = fields.iter().position(|(field, _)| Some(*field) == key) {
            let (key, value) = fields.remove(index);
            out.push_str(&format!("{key}: {value}"));
            if line.ends_with('\n') {
                out.push('\n');
            }
        } else {
            out.push_str(line);
        }
    }
    if !fields.is_empty() {
        let missing = fields
            .into_iter()
            .map(|(key, value)| format!("{key}: {value}\n"))
            .collect::<String>();
        let insert = if out.starts_with("---\n") { 4 } else { 0 };
        out.insert_str(insert, &missing);
    }
    Some(out)
}

/// Take this worker's own launch-window claim under its session holder, so
/// the claim and the rebound manifest name one owner. True when the claim
/// moved. A refused swap leaves both as they were, and says why.
fn adopt_launch_claim(node: &str, record: Option<&crate::claims::ClaimRecord>) -> bool {
    let Some(launch) = record
        .map(|r| r.holder.as_str())
        .filter(|holder| holder.starts_with(crate::claim_commands::HANDOVER_HOLDER_PREFIX))
    else {
        return false;
    };
    let holder = session_holder();
    let Some(session) = holder
        .as_deref()
        .and_then(|holder| holder.strip_prefix("target-session:"))
    else {
        eprintln!("target start: claim {launch} kept: this session's identity is not proven");
        return false;
    };
    let (pid, _) = crate::spawn_context::session_identity_ambient(std::process::id());
    let key = format!("node:{node}");
    match crate::claim_cli::acquire::adopt_handover(&key, launch, session, pid, claim_ttl_ms()) {
        Ok(()) => true,
        Err(reason) => {
            eprintln!("target start: claim {launch} kept: {reason}");
            false
        }
    }
}

/// Point the manifest at this session. `owner_pid` is `null` for a session
/// with no durable pid: a dead predecessor's number can be reused, and a
/// reader takes any live number as proof of life.
fn rebind_manifest_for_successor(manifest: &Path, node: &str) {
    let Some(holder) = session_holder() else {
        return;
    };
    let Some(successor) = holder.strip_prefix("target-session:") else {
        return;
    };
    let Ok(before) = std::fs::read_to_string(manifest) else {
        return;
    };
    let Some(predecessor) = crate::hook::stop::first_raw_field(&before, &["harness_session_id"])
    else {
        return;
    };
    if predecessor == successor {
        return;
    }
    let Some(_lock) = crate::claim_cli::manifest_refresh::lock_manifest(manifest) else {
        eprintln!("target start: successor rebind skipped: manifest stayed locked");
        return;
    };
    // Re-read the claim under the manifest lock: identity changes are legal
    // only while this session still owns the requested node.
    let (verdict, _, record) = classify_node_claim(node);
    if verdict != "ours" || record.as_ref().map(|r| r.holder.as_str()) != Some(holder.as_str()) {
        eprintln!("target start: successor rebind skipped: node claim changed");
        return;
    }
    let (pid, harness) = crate::spawn_context::session_identity_ambient(std::process::id());
    let legacy = match harness {
        Some("codex") => "codex_thread_id",
        Some("claude") => "claude_session_id",
        _ => {
            eprintln!("target start: successor rebind skipped: unsupported harness identity");
            return;
        }
    };
    let result = std::fs::read_to_string(manifest).and_then(|content| {
        let Some(out) = rebind_manifest_content_for_successor(
            &content,
            &predecessor,
            successor,
            legacy,
            pid,
            &crate::daemon::now_rfc3339_like(),
        ) else {
            eprintln!("target start: successor rebind skipped: predecessor changed");
            return Ok(());
        };
        crate::claim_cli::manifest_refresh::atomic_write(manifest, &out)?;
        println!("successor rebind: manifest re-pointed from {predecessor}");
        Ok(())
    });
    if let Err(error) = result {
        eprintln!("target start: successor rebind failed: {error}");
    }
}

/// The same successor write for a claude successor the caller proved from
/// its transcript lineage, not from a node claim it holds. `Ok(false)` when
/// the manifest names another session.
pub(crate) fn rebind_manifest_to(
    manifest: &Path,
    predecessor: &str,
    successor: &str,
    pid: Option<u32>,
) -> std::io::Result<bool> {
    let Some(_lock) = crate::claim_cli::manifest_refresh::lock_manifest(manifest) else {
        return Err(std::io::Error::other("the manifest stayed locked"));
    };
    let content = std::fs::read_to_string(manifest)?;
    let Some(out) = rebind_manifest_content_for_successor(
        &content,
        predecessor,
        successor,
        "claude_session_id",
        pid,
        &crate::daemon::now_rfc3339_like(),
    ) else {
        return Ok(false);
    };
    crate::claim_cli::manifest_refresh::atomic_write(manifest, &out)?;
    Ok(true)
}

/// `(verdict, state word, record)` for `node:<id>` from THIS session's view:
/// verdict in {ours, foreign_live, dead_predecessor, free}. Liveness is
/// pid-based, so a busy owner whose TTL lapsed still reads live. Read-only;
/// a probe failure reads as free.
fn classify_node_claim(
    node_id: &str,
) -> (&'static str, String, Option<crate::claims::ClaimRecord>) {
    let (state, rec) = read_node_claim(node_id);
    let word = state.as_str().to_string();
    let Some(rec) = rec else {
        return ("free", word, None);
    };
    if matches!(state, crate::claims::ClaimState::Free) {
        return ("free", word, Some(rec));
    }
    if claim_names_current_session(&rec.holder, &rec) {
        return ("ours", word, Some(rec));
    }
    if matches!(
        state,
        crate::claims::ClaimState::Live | crate::claims::ClaimState::Suspect
    ) {
        return ("foreign_live", word, Some(rec));
    }
    ("dead_predecessor", word, Some(rec))
}

/// The claim row iff a DIFFERENT live/suspect session holds the node.
fn classify_holder(
    node_id: &str,
) -> Option<(&'static str, String, Option<crate::claims::ClaimRecord>)> {
    let (verdict, word, rec) = classify_node_claim(node_id);
    (verdict == "foreign_live").then_some((verdict, word, rec))
}

/// Loud park naming the live holder so a second session does not assume the
/// node went idle. Both start exits call this so the message is identical.
fn print_foreign_holder_park(node_id: &str, rec: &crate::claims::ClaimRecord, wt_path: &Path) {
    eprintln!(
        "fno do target start: node {node_id} is held by a live session\n\
         \x20 {holder} (pid={pid}, host={host}).\n\
         \x20 Refusing to displace a live claim (a shared git index would corrupt both sessions).\n\
         \x20 If this is your session, cd {wt} to resume from there;\n\
         \x20 otherwise wait for it to release the claim, or pick another node.\n\
         \x20 If that session is dead: fno agent claim release node:{node_id} --force --reason \"...\"",
        holder = rec.holder,
        pid = rec.pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into()),
        host = rec.host,
        wt = wt_path.display(),
    );
}

/// Classify and re-bind an existing manifest. Ok(true) when the caller is
/// done; Ok(false) means no manifest exists here and the caller should run
/// init against this tree.
#[allow(clippy::too_many_arguments)]
fn bind_worktree(
    node: &str,
    wt_path: &Path,
    base_label: &str,
    in_place: bool,
    node_match_guaranteed: bool,
    beastmode: bool,
    no_merge: bool,
    steps: bool,
) -> Result<bool, Fail> {
    let Some(manifest) = worktree_manifest(wt_path) else {
        return Ok(false);
    };
    if steps && manifest_turn_mode(&manifest).as_deref() != Some("steps") {
        warn_steps_dropped(&manifest);
    }
    // A manifest means init ran. Classify the live node claim from this
    // session's view: foreign-live -> park; ours -> idempotent
    // already-claimed; a dead predecessor -> re-acquire under this session so
    // the lockfile never keeps naming a dead pid that silently expires
    // (successor-takeover gap: two sessions once shared one worktree because
    // start short-circuited here without re-acquiring the claim).
    let (verdict, state_word, claim_info) = classify_node_claim(node);
    if verdict == "foreign_live" {
        print_foreign_holder_park(
            node,
            claim_info
                .as_ref()
                .expect("foreign_live carries its record"),
            wt_path,
        );
        return Err(Fail {
            message: String::new(),
            code: 1,
        });
    }
    // In-place (policy=never) manifests live in the SHARED canonical .fno, and
    // an isolated caller reached this tree without ensure reserving it for
    // THIS node - in both cases the fast-path's "manifest => THIS node's init
    // ran" invariant does not hold. A node mismatch is another node's session;
    // refuse rather than re-acquire under its roof.
    let mnode = manifest_node_id(&manifest);
    // The forked receipt's remedy (`fno do target start <child>`) is the one
    // legal node mismatch: the tree's manifest names the parent and the graph
    // names the parent again as the requested node's own. In place (shared
    // .fno) the escape never fires - another session may live under that roof.
    let child_rebind = match mnode.as_deref() {
        Some(m) if !in_place && m != node => {
            row_names_requester_as_child(m, find_node(node, None).as_ref())
        }
        _ => false,
    };
    if (in_place || !node_match_guaranteed) && !child_rebind {
        if let Some(mnode) = &mnode {
            if mnode != node {
                return Err(refuse(format!(
                    "fno do target start: {} belongs to node {mnode}, not {node}; \
                     refusing to run in place under another node's session. End that \
                     session from its own harness (touch .fno/.target-cancelled in its \
                     worktree) or isolate a worktree.",
                    manifest.display()
                )));
            }
        }
    }
    // Ghost node: the manifest references a node no longer in the graph
    // (superseded / removed). Never re-acquire a claim for a ghost. A
    // free-text/plan-only session (graph_node_id null) has no node by design
    // and is NOT a ghost - skip so a valid rerun proceeds.
    if let Some(mnode) = &mnode {
        if find_node(mnode, None).is_none() {
            return Err(refuse(format!(
                "fno do target start: node {mnode} is not in the backlog graph \
                 (superseded or removed); refusing to re-acquire its claim. End the \
                 stale session (touch .fno/.target-cancelled in its worktree) or pick \
                 a live node."
            )));
        }
    }
    if verdict == "ours" {
        let (state_word, claim_info) = if adopt_launch_claim(node, claim_info.as_ref()) {
            let (_, state_word, claim_info) = classify_node_claim(node);
            (state_word, claim_info)
        } else {
            (state_word, claim_info)
        };
        rebind_manifest_for_successor(&manifest, node);
        let holder = claim_info
            .as_ref()
            .map(|r| r.holder.clone())
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "?".to_string());
        println!(
            "{}",
            crate::target_orient::report(wt_path, crate::target_orient::Entry::Own)
        );
        println!(
            "worktree={}  base={}  node=already-claimed holder={holder} state={state_word}  {}",
            wt_path.display(),
            truthful_base(wt_path, base_label, false),
            manifest_identity(&manifest),
        );
        if beastmode {
            warn_if_authority_not_granted(wt_path);
        }
        if no_merge {
            warn_no_merge_dropped();
        }
        return Ok(true);
    }
    if is_linked_worktree(wt_path) {
        if let Some(reason) = takeover_refusal(node, wt_path, &manifest) {
            return Err(refuse(format!(
                "fno do target start: refusing takeover of {}: {reason}",
                wt_path.display()
            )));
        }
    }
    // A successor inheriting a predecessor's worktree, or a stale-free claim:
    // re-acquire under this session so the lockfile names a live holder.
    reacquire_node_claim(node, wt_path)?;
    rebind_manifest_for_successor(&manifest, node);
    let prior = match claim_info.as_ref() {
        Some(r) => format!(
            "prior holder {} (state={state_word})",
            if r.holder.is_empty() {
                "?"
            } else {
                r.holder.as_str()
            }
        ),
        None => "no prior claim".to_string(),
    };
    let outcome_note = if child_rebind {
        // The child claim is the serialization point: rewrite the manifest
        // only after it lands, so a refused claim never re-points a tree.
        let holder = session_holder().unwrap_or_default();
        rebind_manifest_for_child(&manifest, node, &holder);
        format!(
            "child rebind: manifest re-pointed from parent {}",
            mnode.as_deref().unwrap_or("?")
        )
    } else {
        format!("successor took over from {prior}")
    };
    println!(
        "{}",
        crate::target_orient::report(wt_path, crate::target_orient::Entry::Takeover)
    );
    println!(
        "worktree={}  base={}  node=reacquired ({outcome_note})",
        wt_path.display(),
        truthful_base(wt_path, base_label, false),
    );
    eprintln!("cd {} to continue the pipeline.", wt_path.display());
    if beastmode {
        warn_if_authority_not_granted(wt_path);
    }
    if no_merge {
        warn_no_merge_dropped();
    }
    Ok(true)
}

/// The node-claim TTL in ms (init-target-state.sh mirror): `2h`, overridable
/// via `TARGET_CLAIM_TTL` as `30m` / `3600s`.
fn claim_ttl_ms() -> i64 {
    let raw = std::env::var("TARGET_CLAIM_TTL").unwrap_or_default();
    let trimmed = raw.trim();
    if let Some(re) = Regex::new(r"^(\d+)\s*([hms])$").ok().as_ref() {
        if let Some(c) = re.captures(trimmed) {
            let n: i64 = c.get(1).and_then(|m| m.as_str().parse().ok()).unwrap_or(0);
            let mult = match c.get(2).map(|m| m.as_str()) {
                Some("h") => 3600,
                Some("m") => 60,
                _ => 1,
            };
            return n * mult * 1000;
        }
    }
    2 * 60 * 60 * 1000
}

/// Re-acquire `node:<id>` under THIS session (successor takeover of a
/// predecessor's dead/stale claim). The Python twin also stamps the do row on
/// acquire; the native `acquire` emits its own audit event.
fn reacquire_node_claim(node_id: &str, wt_path: &Path) -> Result<(), Fail> {
    let key = format!("node:{node_id}");
    let Some(holder) = session_holder() else {
        // Not the user-cancel sentinel (an identity refusal is not a user
        // cancel), and not the predecessor's manifest either: it is
        // write-once per session with the init hook as sole owner. The
        // stderr line is this refusal's trace.
        return Err(refuse(format!(
            "fno do target start: holder_unattributable for {key}; the current \
             harness session could not be proven, so no successor claim was written."
        )));
    };
    let (durable_pid, _harness) =
        crate::spawn_context::session_identity_ambient(std::process::id());
    let mut opts = crate::claims::AcquireOpts {
        ttl_ms: Some(claim_ttl_ms()),
        reason: Some("target start successor re-acquire".to_string()),
        ..Default::default()
    };
    if let Some(p) = durable_pid {
        opts.pid = Some(p);
    } else {
        opts.pid_unavailable = true;
    }
    if let Some((record, why)) = codex_holder_still_runs(&key, &holder) {
        print_foreign_holder_park(node_id, &record, wt_path);
        eprintln!("  {why}");
        return Err(Fail {
            message: String::new(),
            code: 1,
        });
    }
    match crate::claim_cli::acquire::acquire_asking_session(&key, &holder, opts) {
        crate::claims::AcquireOutcome::Acquired(_) => Ok(()),
        crate::claims::AcquireOutcome::HeldByOther { holder, pid, host } => {
            print_foreign_holder_park(
                node_id,
                &crate::claims::ClaimRecord {
                    holder,
                    pid,
                    host,
                    ..placeholder_record(&key)
                },
                wt_path,
            );
            Err(Fail {
                message: String::new(),
                code: 1,
            })
        }
        crate::claims::AcquireOutcome::Error(exc) => Err(refuse(format!(
            "fno do target start: cannot re-acquire {key}: {exc}. The claim state \
             is unreadable or contended; refusing to risk a duplicate claim. Clear \
             it (fno agent claim release {key} --force -R <why>) and retry."
        ))),
    }
}

/// The record and reason when another codex session holds `key` and may still
/// run. A codex server can keep a thread after its window died, so the claim
/// verdict alone does not free it. An unreadable row is the acquire's to report.
fn codex_holder_still_runs(
    key: &str,
    holder: &str,
) -> Option<(crate::claims::ClaimRecord, String)> {
    let record = crate::claim_store::read(key, None).ok().flatten()?;
    let codex = record
        .harness
        .as_deref()
        .is_some_and(|h| h.eq_ignore_ascii_case("codex"));
    if !codex
        || record.holder == holder
        || !crate::claims::is_same_machine(&record.host, record.machine_id.as_deref())
    {
        return None;
    }
    let session = record.session_id.as_deref().filter(|s| !s.is_empty())?;
    // A launch window names its worker and carries its dispatcher's session.
    if record.holder != format!("target-session:{session}") {
        return None;
    }
    let why = crate::session_holder::live_refusal("codex", session)?;
    Some((record, why))
}

/// The `(key, holder)` start holds while the allocation steps run.
type EarlyClaim = (String, String);

/// This session's claim holder string (`target-session:<id>`), or None when
/// the identity cannot be proven: the same resolution the re-acquire path
/// refuses on, so the holder both paths write is spelled once.
fn session_holder() -> Option<String> {
    let home = AgentsHome::from_env();
    let owned =
        crate::spawn_context::resolve_self_identity(&|k| std::env::var(k).ok(), None, None, &home);
    owned
        .session_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|sid| format!("target-session:{sid}"))
}

/// Acquire `node:<id>` under THIS session before any slow allocation step.
/// A foreign live claim parks (before ensure pays its cost); an ours claim
/// passes through unchanged, and a dead predecessor is re-acquired: the same
/// acquire the successor-takeover path uses. Returns the `(key, holder)` the
/// caller releases on a pre-init failure.
fn early_node_claim(node_id: &str, park_hint: &Path) -> Result<EarlyClaim, Fail> {
    let (verdict, _state_word, rec) = classify_node_claim(node_id);
    if verdict == "foreign_live" {
        print_foreign_holder_park(
            node_id,
            rec.as_ref().expect("foreign_live carries its record"),
            park_hint,
        );
        return Err(Fail {
            message: String::new(),
            code: 1,
        });
    }
    if verdict == "ours" {
        let holder = rec.as_ref().map(|r| r.holder.clone()).unwrap_or_default();
        return Ok((format!("node:{node_id}"), holder));
    }
    // free or a dead predecessor: the same acquire the successor-takeover
    // path uses; it refuses when this session's identity cannot be proven.
    reacquire_node_claim(node_id, park_hint)?;
    let holder = session_holder().unwrap_or_default();
    Ok((format!("node:{node_id}"), holder))
}

/// Best-effort release of the early claim: start failed before init ran, so
/// the claim must not outlive this run for its full TTL. Non-strict: a lost
/// race or a foreign re-take releases as a no-op.
fn release_early_claim(claim: &Option<EarlyClaim>) {
    if let Some((key, holder)) = claim {
        if !holder.is_empty() {
            let _ = crate::claims::release(key, holder, None, None);
        }
    }
}

/// The minimal record shape the park printer reads, for a holder named by an
/// acquire refusal rather than read off disk.
pub(super) fn placeholder_record(key: &str) -> crate::claims::ClaimRecord {
    crate::claims::ClaimRecord {
        schema_version: 1,
        key: key.to_string(),
        holder: String::new(),
        acquired_at: 0,
        pid: None,
        host: String::new(),
        pid_unavailable: false,
        expires_at: None,
        reason: None,
        harness: None,
        session_id: None,
        pid_provenance: None,
        machine_id: None,
        metadata: Default::default(),
    }
}

/// Why this session cannot take `wt_path` over, or `None` when it can. A
/// finished tree is free. Another one is free when this session is the one the
/// manifest names, or when nothing holds that session any more.
fn takeover_refusal(node: &str, wt_path: &Path, manifest: &Path) -> Option<String> {
    let verdict = crate::worktree_reapable::reapable(&wt_path.to_string_lossy());
    if verdict.reapable {
        return None;
    }
    if verdict.reason == "probe-failed" {
        return Some(format!(
            "its state could not be read ({}). A human must clear it, then retry.",
            verdict.detail
        ));
    }
    let Some((session, record)) = super::predecessor::manifest_owner(manifest, node) else {
        return Some(
            "it has unfinished work and its manifest names no session. A human must \
             clear it, then retry."
                .to_string(),
        );
    };
    if session_holder().as_deref() == Some(record.holder.as_str()) {
        return None;
    }
    super::predecessor::hold(&record, &session, wt_path).map(|why| {
        format!(
            "it holds unfinished work of session {session}, and {why}. Nothing was \
             changed. Retry when that clears, or ask its lead."
        )
    })
}

/// Name a --no-merge that did not take: start's idempotent early returns
/// create no manifest, and the manifest is write-once.
fn warn_no_merge_dropped() {
    eprintln!(
        "WARNING: --no-merge did NOT take - this session wrote no manifest, and \
         the manifest is write-once. Merge posture is whatever the existing \
         manifest says. Verify with:\n  sed -n \
         's/^auto_merge_approved:[[:space:]]*//p' \"$(fno-agent state path \
         target-state)\"\nand if it is not `false`, do not rely on this flag."
    );
}

/// Name a --steps that did not take. The idempotent and successor paths
/// re-bind an existing write-once manifest, so a mode the caller asked for
/// and the manifest did not record stays a silent divergence unless this
/// prints.
fn warn_steps_dropped(manifest: &Path) {
    eprintln!(
        "WARNING: --steps did NOT take - the manifest at {} is write-once and \
         does not carry turn_mode: steps. The stop gate keeps its normal \
         looping posture for this session. To run steps mode, end this \
         session (touch .fno/.target-cancelled) and re-start the node with --steps.",
        manifest.display()
    );
}

/// Name a --beastmode that did not take. The verdict comes from the orient
/// module's own predicate, so this warning and the `attended` line can never
/// disagree about whether the grant holds.
fn warn_if_authority_not_granted(project_root: &Path) {
    let raw = crate::target_orient::read_manifest(project_root);
    if crate::target_orient::authority_granted(&raw) {
        return;
    }
    let stamped = raw
        .as_ref()
        .and_then(|m| m.get("authority"))
        .map(|v| v.trim().to_ascii_lowercase())
        .as_deref()
        == Some("full");
    if stamped {
        eprintln!(
            "--beastmode was stamped but has NOTHING LIVE TO ANCHOR IT - this \
             session will not act with authority.\nAuthority needs a LIVE CLAIM: \
             a free-text run claims no node, and a stale claim proves nothing, \
             so an abandoned session would be indistinguishable from a live \
             one. The grant is refused rather than left to outlive its session.\n\
             Re-run against a backlog node (`fno do target start --beastmode \
             <node>`), or continue without authority."
        );
        return;
    }
    let fix = if raw.is_some() {
        "The manifest is write-once and one already existed, so the flag was a \
         no-op. To run with authority, finish or cancel this session first \
         (`/fno:cancel-target`), then start a fresh one."
    } else {
        "No manifest was written, so nothing consumed the flag. Run `fno do \
         target init --beastmode --input <node>` to claim this session with a \
         grant."
    };
    eprintln!("--beastmode did NOT take - this session has no authority grant.\n{fix}");
}

// ---------------------------------------------------------------------------
// The hold notice and containment gates
// ---------------------------------------------------------------------------

/// Notice the merge hold on the start node's ancestry, never refuse. A hold
/// set before dispatch binds the MERGE gate (the probes chain reads the
/// same block), so a worker dispatched against a merge-held node starts,
/// builds, and reads the hold again when its PR reaches a merge door. The
/// notice exists so the worker learns the hold here instead of at the merge.
/// An external tracker backend carries no graph-resident hold, so the
/// notice skips there, and a declared-but-invalid block still warns: the
/// merge gate fails closed on it later. Init prints the same notice through
/// this one reader, under its own `door` name.
pub(crate) fn note_merge_hold(door: &str, node: Option<&Value>, entries: Option<&[Value]>) {
    let Some(node) = node else {
        return;
    };
    if crate::tracker::backend_name(None) != "graph" {
        return;
    }
    let Some(rows) = entries else {
        return;
    };
    let by_id: std::collections::BTreeMap<String, Value> = rows
        .iter()
        .filter_map(|e| {
            let id = e.get("id").and_then(Value::as_str)?;
            Some((id.to_string(), e.clone()))
        })
        .collect();
    let Some(verdict) = crate::backlog_ready::hold_verdict_receipt(node, &by_id) else {
        return;
    };
    if verdict.held {
        eprintln!(
            "{door}: merge hold on {} (set_by {}): {}. Release when: {}. \
             The start proceeds; the hold binds the merge gate. Nothing was lifted.",
            verdict.owner, verdict.set_by, verdict.reason, verdict.release_when
        );
        return;
    }
    eprintln!(
        "{door}: merge hold on {} is invalid ({}); the merge gate \
         will refuse until the block is fixed or removed. The start proceeds.",
        verdict.owner, verdict.detail
    );
}

/// Route a named contained node to the delivery unit that owns its PR. A
/// REDIRECT, not a refusal: naming a node is consent; the answer is which
/// node owns it. Exits before any allocation, so nothing is claimed and no
/// manifest is written. The message text names init: the Python twin shares
/// it across both commands verbatim.
fn redirect_if_contained(node: Option<&Value>, entries: Option<&[Value]>) -> Result<(), Fail> {
    let Some(node) = node else {
        return Ok(());
    };
    let Some(owner) = node
        .get("contained_in")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return Ok(());
    };
    let nid = node
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("that node");
    let Some(owner_node) = find_node(&owner, entries) else {
        return Err(fail_code(
            format!(
                "fno do target init: {nid} is marked as shipping inside {owner}, but \
                 no node {owner} exists.\nThat containment is stale and nothing will \
                 clear it automatically. Clear it with `fno backlog update {nid} \
                 parent=null`, then dispatch this node on its own. Nothing was \
                 claimed."
            ),
            2,
        ));
    };
    let superseded = truthy(owner_node.get("superseded_by"));
    let deferred = truthy(owner_node.get("deferred_at"));
    let completed = truthy(owner_node.get("completed_at"));
    if (superseded || deferred) && !completed {
        let state = if superseded { "superseded" } else { "deferred" };
        return Err(fail_code(
            format!(
                "fno do target init: {nid} is marked as shipping inside {owner}, but \
                 {owner} is {state} and will never ship it.\nThat containment is \
                 stale. Clear it with `fno backlog update {nid} parent=null`, then \
                 dispatch this node on its own. Nothing was claimed."
            ),
            2,
        ));
    }
    if completed {
        let where_note = owner_node
            .get("pr_number")
            .and_then(Value::as_i64)
            .map(|p| format!(" in PR #{p}"))
            .unwrap_or_default();
        return Err(fail_code(
            format!(
                "fno do target init: {nid} already shipped inside {owner}{where_note}, \
                 which is done - there is nothing left to build here.\n{nid} was \
                 folded into {owner} as a contained node, so it has no PR of its own \
                 and is not separately costed. Nothing was claimed."
            ),
            2,
        ));
    }
    Err(fail_code(
        format!(
            "fno do target init: {nid} ships inside {owner}'s PR; run `/fno:target \
             {owner}`.\n{nid} was folded into {owner} as a contained node, so it \
             has no PR of its own and is not separately costed. Nothing was \
             claimed."
        ),
        2,
    ))
}

/// Python truthiness for the graph-row flags the gates read: None, false,
/// zero, and the empty string are falsy; every other JSON value (including
/// the strings "null" and "False") is truthy, exactly as the Python dict
/// reads.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Number(n)) => n.as_f64().map_or(false, |f| f != 0.0),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(_)) => true,
    }
}

/// Resolve a slug / bare-hex input to its canonical backlog node id: the
/// deterministic exact tiers only. A non-match (free text) returns the arg
/// unchanged - init accepts text - so this only ever upgrades a resolvable
/// id, never blocks one. Any read failure falls through to raw.
fn resolve_node_id(node: &str, entries: Option<&[Value]>) -> String {
    let owned;
    let rows: &[Value] = match entries {
        Some(rows) => rows,
        None => {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            match crate::target_init::graph_rows(&cwd) {
                Some(rows) => {
                    owned = rows;
                    &owned
                }
                None => return node.to_string(),
            }
        }
    };
    match crate::backlog::node_ref::resolve_tiers(rows, node) {
        Some(hit) => hit
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or(node)
            .to_string(),
        None => node.to_string(),
    }
}

// ---------------------------------------------------------------------------
// The codex-desktop handoff legs
// ---------------------------------------------------------------------------

fn codex_sessions_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("FNO_CODEX_SESSIONS_DIR") {
        if !override_dir.is_empty() {
            return PathBuf::from(override_dir);
        }
    }
    if let Ok(home) = std::env::var("CODEX_HOME") {
        if !home.is_empty() {
            return expand_user(&home).join("sessions");
        }
    }
    expand_user("~/.codex/sessions")
}

/// Rollout jsonl for a codex `session_id`, or None. Fast path: codex embeds
/// the session uuid in the rollout filename, so a filename substring match
/// wins without opening a file. Fallback: scan newest-first for a rollout
/// whose first `session_meta` line names the id.
fn codex_rollout_for_session(session_id: &str) -> Option<PathBuf> {
    if session_id.is_empty() {
        return None;
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut stack = vec![codex_sessions_dir()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|n| n.to_str())
                .map_or(false, |n| {
                    n.starts_with("rollout-") && n.ends_with(".jsonl")
                })
            {
                paths.push(path);
            }
        }
    }
    for path in &paths {
        if path
            .file_name()
            .and_then(|n| n.to_str())
            .map_or(false, |n| n.contains(session_id))
        {
            return Some(path.clone());
        }
    }
    let mut by_mtime: Vec<(std::time::SystemTime, PathBuf)> = paths
        .into_iter()
        .map(|p| {
            let mtime = std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (mtime, p)
        })
        .collect();
    by_mtime.sort_by(|a, b| b.0.cmp(&a.0));
    for (_mtime, path) in by_mtime {
        if let Some(meta) = codex_rollout_meta(&path) {
            if meta.0 == session_id {
                return Some(path);
            }
        }
    }
    None
}

/// `(session_id, payload)` from a rollout's first line, or None.
fn codex_rollout_meta(path: &Path) -> Option<(String, Value)> {
    let text = std::fs::read_to_string(path).ok()?;
    let first = text.lines().next()?;
    let record: Value = serde_json::from_str(first).ok()?;
    if record.get("type").and_then(Value::as_str) != Some("session_meta") {
        return None;
    }
    let payload = record.get("payload")?;
    let id = payload.get("id").and_then(Value::as_str)?.to_string();
    Some((id, payload.clone()))
}

/// Canonical repo iff `cwd` is this Desktop chat's app-owned worktree.
/// Location alone is deliberately insufficient: an external allocator can
/// create a linked worktree below `CODEX_HOME/worktrees` without making Codex
/// Desktop its lifecycle owner. The rollout originator authenticates the
/// Desktop chat; git's common dir authenticates registration and yields the
/// stable canonical repository identity used for project roll-up.
fn codex_native_repo(cwd: &Path) -> Option<PathBuf> {
    let (session_id, harness) = crate::claims::resolve_identity();
    if harness.as_deref().map(Harness::parse) != Some(Harness::Codex) {
        return None;
    }
    let session_id = session_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())?;
    let meta = codex_rollout_for_session(&session_id).and_then(|p| codex_rollout_meta(&p))?;
    if meta.1.get("originator").and_then(Value::as_str) != Some("Codex Desktop") {
        return None;
    }
    let resolved = resolve_soft(cwd);
    let codex_home = resolve_soft(
        &std::env::var("CODEX_HOME")
            .map(|s| expand_user(&s))
            .unwrap_or_else(|_| expand_user("~/.codex")),
    );
    let native_root = codex_home.join("worktrees");
    if resolved == native_root || !resolved.starts_with(&native_root) {
        return None;
    }
    if !is_linked_worktree(&resolved) {
        return None;
    }
    let common = git_out(&resolved, &["rev-parse", "--git-common-dir"])?;
    let common_dir = resolve_soft(&abs_against(&resolved, &common));
    if common_dir.file_name().and_then(|n| n.to_str()) != Some(".git") {
        return None;
    }
    let canonical = resolve_soft(common_dir.parent()?);
    let recorded = meta.1.get("cwd").and_then(Value::as_str)?;
    if resolve_soft(&expand_user(recorded)) != canonical {
        return None;
    }
    if !codex_project_assignment(&session_id, &resolved, &canonical) {
        return None;
    }
    let registered = git_out(&canonical, &["worktree", "list", "--porcelain"])?;
    let listed: std::collections::HashSet<PathBuf> = registered
        .lines()
        .filter_map(|line| line.strip_prefix("worktree "))
        .map(|line| resolve_soft(&expand_user(line)))
        .collect();
    if listed.contains(&resolved) && listed.contains(&canonical) {
        Some(canonical)
    } else {
        None
    }
}

/// Whether `cwd` is inside the app's reserved worktree namespace.
fn under_codex_worktrees(cwd: &Path) -> bool {
    let codex_home = resolve_soft(
        &std::env::var("CODEX_HOME")
            .map(|s| expand_user(&s))
            .unwrap_or_else(|_| expand_user("~/.codex")),
    );
    let native_root = codex_home.join("worktrees");
    let resolved = resolve_soft(cwd);
    resolved != native_root && resolved.starts_with(&native_root)
}

/// True iff Desktop maps this exact thread/cwd to the canonical project. The
/// assignment overlay is read-only, strict, and fail-closed; Footnote never
/// creates, repairs, or writes this private app state.
fn codex_project_assignment(session_id: &str, cwd: &Path, canonical: &Path) -> bool {
    let codex_home = std::env::var("CODEX_HOME")
        .map(|s| expand_user(&s))
        .unwrap_or_else(|_| expand_user("~/.codex"));
    let codex_home = resolve_soft(&codex_home);
    let Ok(state) = std::fs::read_to_string(codex_home.join(".codex-global-state.json")) else {
        return false;
    };
    let Ok(state) = serde_json::from_str::<Value>(&state) else {
        return false;
    };
    let Some(assignment) = state
        .get("thread-project-assignments")
        .and_then(|m| m.get(session_id))
    else {
        return false;
    };
    if assignment.get("projectKind").and_then(Value::as_str) != Some("local") {
        return false;
    }
    let recorded = match assignment.get("cwd").and_then(Value::as_str) {
        Some(c) => resolve_soft(&expand_user(c)),
        None => return false,
    };
    if recorded != resolve_soft(cwd) {
        return false;
    }
    let project_id = match assignment.get("projectId") {
        Some(Value::String(p)) => p.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return false,
    };
    let Some(roots) = state
        .get("local-projects")
        .and_then(|m| m.get(&project_id))
        .and_then(|p| p.get("rootPaths"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    let canonical_resolved = resolve_soft(canonical);
    roots.iter().any(|root| {
        root.as_str()
            .map(|r| resolve_soft(&expand_user(r)) == canonical_resolved)
            .unwrap_or(false)
    })
}

/// `~` expansion for the recorded paths.
fn expand_user(path: &str) -> PathBuf {
    let path = path.trim();
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home).join(rest);
            }
        }
    }
    PathBuf::from(path)
}

/// True iff this is a canonical Codex Desktop Local chat with the
/// harness-native worktree policy: the only shape the supported same-thread
/// handoff serves. A confirmed Desktop origin with no verified project
/// assignment is the one hard refusal (the external fallback would split
/// Remote roll-up).
fn codex_desktop_handoff_policy(repo_root: &Path) -> bool {
    let (session_id, harness) = crate::claims::resolve_identity();
    if harness.as_deref().map(Harness::parse) != Some(Harness::Codex) {
        return false;
    }
    let Some(session_id) = session_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let Some((_id, meta)) =
        codex_rollout_for_session(&session_id).and_then(|p| codex_rollout_meta(&p))
    else {
        return false;
    };
    if meta.get("originator").and_then(Value::as_str) != Some("Codex Desktop") {
        return false;
    }
    let recorded = match meta.get("cwd").and_then(Value::as_str) {
        Some(c) => resolve_soft(&expand_user(c)),
        None => return false,
    };
    if recorded != resolve_soft(repo_root) {
        return false;
    }
    if codex_requested_worktree_policy().as_deref() != Some("harness-native") {
        return false;
    }
    if !codex_project_assignment(&session_id, repo_root, repo_root) {
        eprintln!(
            "fno do target start: Codex Desktop origin is confirmed, but this \
             thread has no verified assignment to the canonical project; refusing \
             external fallback because it would split Remote roll-up."
        );
        std::process::exit(1);
    }
    true
}

/// The requested (pre-degradation) worktree policy word: env > the config
/// candidates' `worktree.policy` > the built-in default. An invalid word
/// reads as no native handoff, the direction the Python caller's policy
/// error arm already takes.
fn codex_requested_worktree_policy() -> Option<String> {
    const VALID: [&str; 3] = ["never", "harness-native", "external"];
    if let Ok(env_policy) = std::env::var("FNO_WORKTREE_POLICY") {
        let word = env_policy.trim().to_string();
        return VALID.contains(&word.as_str()).then_some(word);
    }
    let mut policy: Option<String> = None;
    for cfg in crate::backlog::settings::config_candidates() {
        if let Some(word) = cfg
            .get("worktree")
            .and_then(|w| w.get("policy"))
            .and_then(Value::as_str)
            .map(str::to_string)
        {
            policy = Some(word);
            break;
        }
    }
    let word = policy.unwrap_or_else(|| "harness-native".to_string());
    VALID.contains(&word.as_str()).then_some(word)
}

/// Emit the supported same-thread Desktop handoff receipt and stop (exit 75).
fn request_codex_native_handoff(repo_root: &Path, node: &str, base: &str, _deadline: Instant) -> ! {
    println!(
        "native-handoff=required project={} canonical={} base={} node={node}\n\
         Use `/worktree` or **Hand off -> Worktree** in Codex Desktop, select the \
         remote main branch, then rerun:\n  fno do target start {node}\nNo worktree, \
         branch, manifest, or claim was created by Footnote.",
        repo_root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default(),
        repo_root.display(),
        truthful_base(repo_root, base, true),
    );
    std::process::exit(CODEX_NATIVE_HANDOFF_EXIT);
}

/// Finish target bootstrap inside a worktree Codex Desktop already owns.
fn start_codex_native(
    canonical: &Path,
    cwd: &Path,
    node: &str,
    args: &Args,
    plan_path: Option<&str>,
    deadline: Instant,
) -> Result<i32, Fail> {
    let base = prepare_codex_native_branch(cwd, node)?;
    let (rc, tail) = run_setup_worktree_hook(canonical, cwd);
    if rc != 0 && rc != -1 {
        return Err(fail_code(
            format!(
                "fno do target start: setup-worktree.sh exited {rc}: {tail}; refusing \
                 to initialize against unverified shared state."
            ),
            if rc > 0 { rc } else { 1 },
        ));
    }
    if let Some(manifest) = worktree_manifest(cwd) {
        let manifest_node = manifest_node_id(&manifest);
        let requested_graph_node = find_node(node, None);
        if requested_graph_node.is_none() {
            let text = std::fs::read_to_string(&manifest).unwrap_or_default();
            let explicitly_unclaimed = Regex::new(r#"(?m)^graph_node_id\s*:\s*(?:null|''|"")\s*$"#)
                .map(|re| re.is_match(&text))
                .unwrap_or(false);
            if manifest_node.is_some() || !explicitly_unclaimed {
                return Err(refuse(format!(
                    "fno do target start: {} does not contain a valid unclaimed \
                     free-text target manifest; refusing native resume.",
                    manifest.display()
                )));
            }
            println!(
                "worktree={}  app-owned=codex  .fno=ok  base={}  node=unclaimed",
                cwd.display(),
                truthful_base(cwd, &base, true)
            );
            if args.beastmode {
                warn_if_authority_not_granted(cwd);
            }
            return Ok(0);
        }
        if manifest_node.as_deref() != Some(node) {
            return Err(refuse(format!(
                "fno do target start: {} does not record the requested node {node} \
                 (found {}); refusing native resume.",
                manifest.display(),
                manifest_node.unwrap_or_else(|| "null".to_string())
            )));
        }
        let (verdict, _state_word, info) = classify_node_claim(node);
        if verdict == "foreign_live" {
            print_foreign_holder_park(
                node,
                info.as_ref().expect("foreign_live carries its record"),
                cwd,
            );
            return Err(Fail {
                message: String::new(),
                code: 1,
            });
        }
        if let Some(mnode) = &manifest_node {
            if find_node(mnode, None).is_none() {
                return Err(refuse(format!(
                    "fno do target start: node {mnode} is not in the backlog graph; \
                     refusing to restore a ghost claim."
                )));
            }
        }
        if verdict == "ours" {
            let info = if adopt_launch_claim(node, info.as_ref()) {
                classify_node_claim(node).2
            } else {
                info
            };
            rebind_manifest_for_successor(&manifest, node);
            let holder = info
                .as_ref()
                .map(|r| r.holder.clone())
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| "?".to_string());
            println!(
                "worktree={}  app-owned=codex  .fno=ok  base={}  node=already-claimed \
                 holder={holder} state={}  {}",
                cwd.display(),
                truthful_base(cwd, &base, true),
                codex_resume_state_word(node),
                manifest_identity(&manifest),
            );
            if args.beastmode {
                warn_if_authority_not_granted(cwd);
            }
            return Ok(0);
        }
        reacquire_node_claim(node, cwd)?;
        rebind_manifest_for_successor(&manifest, node);
        println!(
            "worktree={}  app-owned=codex  .fno=ok  base={}  node=reacquired",
            cwd.display(),
            truthful_base(cwd, &base, true)
        );
        return Ok(0);
    }

    // include_difficulty mirrors the pinned-harness rule at the worktree
    // start site: an operator --harness pin reaches the worker's spawn argv
    // and stands the capacity grid down, so the band resolves here.
    let (resolved_model, source) = resolve_node_model(
        node,
        args.model.as_deref(),
        args.harness.as_deref(),
        args.harness.is_some(),
    );
    let init_args = init_args(node, args, plan_path, resolved_model.as_deref());
    let code = run_bounded_init(&init_args, cwd, deadline, node)?;
    if code != 0 {
        return Err(fail_code(
            format!(
                "fno do target start: target init failed in app-owned worktree \
                 (exit {code}); no replacement worktree was allocated."
            ),
            code,
        ));
    }
    let Some(manifest) = worktree_manifest(cwd) else {
        return Err(refuse(
            "fno do target start: target init exited successfully but no target \
             manifest exists; refusing success receipt.",
        ));
    };
    let created_node = manifest_node_id(&manifest);
    let claim_state = match created_node {
        None => {
            let text = std::fs::read_to_string(&manifest).unwrap_or_default();
            let explicitly_unclaimed = Regex::new(r#"(?m)^graph_node_id\s*:\s*(?:null|''|"")\s*$"#)
                .map(|re| re.is_match(&text))
                .unwrap_or(false);
            if !explicitly_unclaimed {
                return Err(refuse(format!(
                    "fno do target start: target init exited successfully but {} \
                     does not contain valid claim provenance; refusing success receipt.",
                    manifest.display()
                )));
            }
            "unclaimed".to_string()
        }
        Some(created) => {
            if created != node {
                return Err(refuse(format!(
                    "fno do target start: target init recorded node {created}, not \
                     {node}; refusing success receipt."
                )));
            }
            let (verdict, _word, _info) = classify_node_claim(&created);
            if verdict != "ours" {
                return Err(refuse(format!(
                    "fno do target start: target init did not leave this thread \
                     owning node:{created} (claim={verdict}); refusing success receipt."
                )));
            }
            "claimed".to_string()
        }
    };
    let model_note = resolved_model
        .map(|m| format!("  model={m} ({source})"))
        .unwrap_or_default();
    println!(
        "worktree={}  app-owned=codex  .fno=ok  base={}  node={claim_state}{model_note}",
        cwd.display(),
        truthful_base(cwd, &base, true)
    );
    Ok(0)
}

/// The `state=` half of the codex resume receipt, re-read at print time.
fn codex_resume_state_word(node_id: &str) -> String {
    classify_node_claim(node_id).1
}

/// Attach an app-created detached worktree to this target's node branch.
fn prepare_codex_native_branch(cwd: &Path, node: &str) -> Result<String, Fail> {
    let branch = codex_node_branch(node);
    let Some(base) = remote_base_ref(cwd, true) else {
        return Err(Fail {
            message: String::new(),
            code: 1,
        });
    };
    let current = git_out(cwd, &["branch", "--show-current"]).unwrap_or_default();
    if current == branch {
        if worktree_manifest(cwd).is_none() {
            let head_sha = git_out(cwd, &["rev-parse", "HEAD"]);
            let base_sha = git_out(cwd, &["rev-parse", &base]);
            match (head_sha, base_sha) {
                (Some(h), Some(b)) if h == b => {}
                _ => {
                    return Err(refuse(format!(
                        "fno do target start: {branch} has no target manifest and \
                         HEAD does not equal refreshed {base}; refusing an unproven \
                         resume."
                    )))
                }
            }
        }
        return base_receipt(cwd, &base);
    }
    if !current.is_empty() {
        return Err(refuse(format!(
            "fno do target start: Codex worktree is already on branch {current}; \
             expected detached HEAD or {branch}."
        )));
    }
    let dirty = fno_proto::git::git_at(cwd)
        .args(["status", "--porcelain"])
        .output_bounded(LOCAL_SECS);
    match dirty {
        Ok(o) if o.status.success() && o.stdout.is_empty() => {}
        _ => {
            return Err(refuse(
                "fno do target start: refusing to attach a dirty detached Codex \
                 worktree; stash or discard its changes first.",
            ))
        }
    }
    let show_ref = format!("refs/heads/{branch}");
    if git_out(cwd, &["show-ref", "--verify", &show_ref]).is_some() {
        return Err(refuse(format!(
            "fno do target start: branch {branch} already exists but this detached \
             Codex worktree has no target manifest proving it is a resume; refusing \
             to claim an arbitrary branch."
        )));
    }
    let switched = fno_proto::git::git_at(cwd)
        // --quiet: the list of local changes would read the new tree under
        // settings that were made for the old one.
        .args(["switch", "--quiet", "-c", &branch, &base])
        .output_bounded(LOCAL_SECS);
    match switched {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            return Err(refuse(format!(
                "fno do target start: could not attach Codex worktree to {branch}: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            )))
        }
        Err(e) => {
            return Err(refuse(format!(
                "fno do target start: could not attach Codex worktree to {branch}: {e}"
            )))
        }
    }
    base_receipt(cwd, &base)
}

/// The node's branch, minted by the one Rust resolver (`backlog get <name>
/// --field _branch`'s owner). A non-node name degrades to `feature/<name>`.
fn codex_node_branch(name: &str) -> String {
    let entries = {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        crate::target_init::graph_rows(&cwd)
    };
    let Some(rows) = entries else {
        return format!("feature/{name}");
    };
    let Some(row) = crate::backlog::node_ref::resolve_tiers(&rows, name) else {
        return format!("feature/{name}");
    };
    crate::node_branch::resolve(row)
        .or_else(|| crate::node_branch::mint(row))
        .unwrap_or_else(|| format!("feature/{name}"))
}

// ---------------------------------------------------------------------------
// The init leg
// ---------------------------------------------------------------------------

/// `(model, decision_source)` for a node's model pin: explicit wins, the
/// node's pin next, then the route door (degrading to provider-default when
/// the door answers nothing). Strictly non-fatal: a dispatch never fails on
/// the routing layer.
fn resolve_node_model(
    node_id: &str,
    explicit: Option<&str>,
    provider: Option<&str>,
    include_difficulty: bool,
) -> (Option<String>, String) {
    if let Some(e) = explicit.filter(|e| !e.trim().is_empty()) {
        return (Some(e.to_string()), "explicit".to_string());
    }
    let node = find_node(node_id, None);
    let task_model = node
        .as_ref()
        .and_then(|n| n.get("model"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|m| !m.is_empty());
    if let Some(m) = task_model {
        return (Some(m), "task-pin".to_string());
    }
    let task_difficulty = if include_difficulty {
        node.as_ref()
            .and_then(|n| n.get("difficulty"))
            .and_then(Value::as_str)
            .map(str::to_string)
    } else {
        None
    };
    let payload = json!({
        "mode": "dispatch_model",
        "explicit": explicit,
        "task_model": task_model,
        "task_difficulty": task_difficulty,
        "plan_model": Value::Null,
        "plan_difficulty": Value::Null,
        "provider": provider.unwrap_or("claude"),
    });
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let out = crate::route_gather::run_mode(&payload, &cwd);
    let model = out
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|m| !m.is_empty());
    match model {
        Some(m) => {
            let source = out
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            (Some(m), source)
        }
        None => (None, "provider-default(no-difficulty)".to_string()),
    }
}

/// Run the native init door FROM the worktree: bounds the stage, propagates
/// the exit. The init output streams (the Python twin inherited stdio too),
/// so the orienter lands on start's own streams byte-for-byte.
fn run_bounded_init(
    init_args: &[String],
    wt_path: &Path,
    deadline: Instant,
    node: &str,
) -> Result<i32, Fail> {
    let self_exe = crate::agent_binary::resolve();
    // The progress file names the init step in flight for the timeout
    // receipt: the door and the bash helper append markers when the variable
    // is set, and this parent reads the last line after the kill. Temp +
    // pid keeps concurrent starts apart; this process removes it.
    let progress =
        std::env::temp_dir().join(format!("fno-init-progress-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&progress);
    let mut cmd = Command::new(self_exe);
    use std::os::unix::process::CommandExt;
    cmd.arg("target-init")
        .args(init_args)
        .current_dir(wt_path)
        .env("FNO_INIT_PROGRESS_FILE", &progress)
        .process_group(0)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Err(refuse(format!(
                "fno do target start: could not run the init door: {e}"
            )))
        }
    };
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Ok(None) => {
                // The child is its own group leader, so the kill reaches the
                // grandchildren a forking init left behind.
                timed_out = true;
                Pid::kill_child_group(&child);
                break child
                    .wait()
                    .map_err(|e| refuse(format!("fno do target start: init wait failed: {e}")))?;
            }
            Err(e) => {
                return Err(refuse(format!(
                    "fno do target start: init wait failed: {e}"
                )))
            }
        }
    };
    if timed_out {
        let note = match last_progress_line(&progress) {
            Some(line) => format!(
                "Last init step: {line}. Claim state is unknown: check fno agent \
                 claim status node:{node}. A rerun of fno do target start {node} \
                 resumes idempotently (the half-made worktree is reused, not \
                 recreated)."
            ),
            None => format!(
                "No init step marker was recorded. Claim state is unknown: check \
                 fno agent claim status node:{node}. A rerun of fno do target \
                 start {node} resumes idempotently."
            ),
        };
        let _ = std::fs::remove_file(&progress);
        stage_timeout_exit("init", &note);
    }
    let _ = std::fs::remove_file(&progress);
    let code = match status.code() {
        Some(c) => c,
        None => status.signal().map(|s| 128 + s).unwrap_or(1),
    };
    Ok(code)
}

/// The last non-empty marker line in the init progress file, bounded, so the
/// receipt names the step instead of dumping the log. None when the file is
/// absent, unreadable, or empty.
fn last_progress_line(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
    let mut bounded: String = line.chars().take(120).collect();
    if bounded.len() < line.len() {
        bounded.push_str("...");
    }
    Some(bounded)
}

/// Init the session FROM an existing worktree: binds owner_cwd and claims the
/// node exactly once (the helper's one-call claim).
#[allow(clippy::too_many_arguments)]
fn init_from_worktree(
    node: &str,
    wt_path: &Path,
    base_label: &str,
    in_place: bool,
    created_this_run: bool,
    from_note: &str,
    args: &Args,
    plan_path: Option<&str>,
    deadline: Instant,
) -> Result<i32, Fail> {
    // Project the node's model pin into init's dispatch pin. An explicit -m
    // wins; when the operator pinned --harness the worker's spawn argv carries
    // it, which stands the capacity grid down, so the difficulty band resolves
    // statically here; unpinned, the band defers to that grid. Never blocks.
    let (model, source) = resolve_node_model(
        node,
        args.model.as_deref(),
        args.harness.as_deref(),
        args.harness.is_some(),
    );
    let init_args = init_args(node, args, plan_path, model.as_deref());
    let code = run_bounded_init(&init_args, wt_path, deadline, node)?;
    if code != 0 {
        if created_this_run && !in_place {
            // One receipt line the run currently lacks: a refused init leaves
            // a fresh tree a later reader cannot always tell from a live
            // session. The tree is NOT deleted - deletion is the more
            // dangerous mistake. The receipt leads with the resume path and
            // keeps archive as the explicit discard.
            eprintln!(
                "fno do target start: target init failed (step: init, exit {code}); \
                 worktree at {} is created. A rerun of fno do target start {node} \
                 resumes in this tree (idempotent, nothing is recreated); to \
                 discard it instead: fno agent workspace worktree archive {}",
                wt_path.display(),
                wt_path.display()
            );
        } else {
            eprintln!(
                "fno do target start: target init failed (step: init, exit {code}); \
                 worktree at {} predates this run and was left untouched.",
                wt_path.display()
            );
        }
        return Err(Fail {
            message: String::new(),
            code,
        });
    }
    // Receipt - one parse-friendly line a memory-less agent acts on. When a
    // model was resolved, record it + its decision_source so the dispatch is
    // auditable; absent -> the bare line, byte-identical.
    let model_note = model
        .map(|m| format!("  model={m} ({source})"))
        .unwrap_or_default();
    println!(
        "worktree={}  base={}  node=claimed{from_note}{model_note}",
        wt_path.display(),
        truthful_base(wt_path, base_label, true)
    );
    eprintln!("cd {} to continue the pipeline.", wt_path.display());
    Ok(0)
}

#[cfg(test)]
#[path = "start_progress_tests.rs"]
mod start_progress_tests;

#[cfg(test)]
#[path = "adopt_rung_tests.rs"]
mod adopt_rung_tests;
