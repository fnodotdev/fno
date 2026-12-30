//! Which review inputs apply? Settings, harness and events resolved into one ReviewInputs.

use super::*;

/// The manifest-independent inputs every coverage/review evaluation needs:
/// event-log paths, repo identity, the merged settings, and the reviewer sets
/// derived from them. Extracted from `decide()` so the standalone
/// `review-coverage` command resolves EXACTLY what the stop hook resolves - one
/// resolver, no second precedence implementation (the N-implementations trap).
pub(crate) struct ReviewInputs {
    pub(crate) project_events: PathBuf,
    pub(crate) global_events: PathBuf,
    /// Full `host/owner/repo` from the git remote; empty when unresolvable.
    pub(crate) repo_slug: String,
    pub(crate) settings: Settings,
    /// The ambient author harness (env markers, or the explicit override).
    pub(crate) author_harness: Option<String>,
    /// Whether the caller explicitly pinned `--author-harness none` (the
    /// hermetic opt-out). Distinct from an UNRESOLVED harness, which floors.
    pub(crate) author_harness_pinned_none: bool,
    pub(crate) required_bots: Vec<String>,
    pub(crate) required_reviewers: Vec<String>,
    pub(crate) optional_bots: Vec<String>,
    /// Lane CONFIGURATION is explicit config only (a non-empty
    /// `review.optional_apps`), never the built-in default that fills unset
    /// configs: the default logins are honored-if-present where a lane
    /// exists, but must not light the login gate, the publisher's lane
    /// predicate, or the self-review floor on a stock install.
    pub(crate) optional_lane_configured: bool,
    pub(crate) nudge_configs: Vec<NudgeConfig>,
    /// The reviewer names that mark a review author as optional (the
    /// `DEFAULT_OPTIONAL_APPS` set): resolved optional
    /// logins plus every peer posting identity.
    pub(crate) optional_reviewer_names: Vec<String>,
    /// The config half of the merge gate's lane predicate
    /// (the lane predicate, before the payload floor): any configured
    /// login/reviewer lane, or identity-free peers. `peer_identity` alone
    /// answers False (a shared identity posts under an existing login, not a
    /// distinct local lane).
    pub(crate) lane_configured: bool,
    /// `config.review.reviewers` names the local `code-review` reviewer.
    pub(crate) code_review_configured: bool,
    /// `config.review.self_review_required`, resolved (absent = true).
    pub(crate) self_review_floor_on: bool,
    /// `config.review.github_approval_satisfies`, resolved (absent = true).
    pub(crate) approval_satisfies: bool,
    /// `config.review.human`, resolved: true only on `always`, the one value
    /// that owes a person's GitHub approval. `never` and `ui` (and an absent
    /// key) read false, which is today's behavior everywhere the flag gates.
    pub(crate) human_required: bool,
}

/// Resolve [`ReviewInputs`]: event paths, repo slug, the GLOBAL-then-local
/// settings overlay, and the bot/reviewer sets derived from it. This is the
/// block `decide()` ran inline; it moves here unchanged (including the
/// fail-closed unparseable-settings branch, which is why this cannot be a
/// naive copy) so `decide()` and `run_review_coverage` share one resolver.
pub(crate) fn resolve_review_inputs(
    cwd: &Path,
    events_path: Option<&Path>,
    global_events_path: Option<&Path>,
    settings_path: Option<&Path>,
    global_settings_path: Option<&Path>,
    author_harness_override: Option<&str>,
) -> ReviewInputs {
    let project_events = events_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| crate::paths::events_path(cwd));

    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    let global_events = global_events_path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_global_events_path);

    // Scopes the review_coverage event written into the cross-project global
    // log. The git remote is the one identifier canonical and every one of its
    // worktrees agree on, which is exactly the agreement the coverage reader
    // needs. It is the FULL `host/owner/repo`, not the last path
    // segment: this key gates auto-merge, so `org-a/widget` aliasing
    // `org-b/widget` would let one repo's coverage clear the other's guard.
    // Empty when there is no remote; the payload then omits `repo` and no
    // reader will claim the event.
    let repo_slug = crate::finalize::repo_identity_from_git_remote(cwd).unwrap_or_default();

    // Parse settings: GLOBAL first, then overlay the project-local file's
    // populated fields (codex P1 on #447: budgets normally live in the
    // global file; a project-local settings.yaml with unrelated content
    // must not silently uncap the session). An explicit --settings path
    // replaces the merge entirely (tests rely on full isolation).
    //
    // (c): a genuinely unparseable settings.yaml fails CLOSED (the login
    // gate is pinned unsatisfiable) and emits loop_check_settings_unparseable,
    // rather than silently zeroing the required bots and shipping unreviewed.
    let parse_or_emit = |content: &str, path: &Path| -> Settings {
        match parse_settings_result(content) {
            Ok(s) => s,
            Err(e) => {
                eprintln!(
                    "loop-check: config.toml unparseable ({}): {e} - failing the login gate closed",
                    path.display()
                );
                emit_to_both(
                    &project_events,
                    &global_events,
                    "loop_check_settings_unparseable",
                    serde_json::json!({"path": path.display().to_string(), "error": e}),
                );
                fail_closed_settings()
            }
        }
    };
    let settings = if let Some(explicit) = settings_path {
        if let Ok(sc) = std::fs::read_to_string(explicit) {
            parse_or_emit(&sc, explicit)
        } else {
            Settings::default()
        }
    } else {
        let global_path = global_settings_path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(&home).join(".fno/config.toml"));
        let mut merged = std::fs::read_to_string(&global_path)
            .map(|sc| parse_or_emit(&sc, &global_path))
            .unwrap_or_default();
        // A linked worktree usually carries no `.fno/config.toml` of its
        // own: the project's policy leaves (posture, required_bots,
        // reviewers, ...) live at the main checkout, so a fresh worktree
        // made by `claude --worktree` or EnterWorktree would otherwise fall
        // back to the weaker global-only inference. Prefer cwd's own file
        // when one genuinely exists there (a setup-worktree.sh symlink, or a
        // deliberate per-worktree override), climbing to the canonical root
        // only when cwd carries none - the same precedence
        // `spawn::agents_config::config_candidates` already uses for this
        // exact gap, so the two readers cannot silently disagree.
        let cwd_local_path = cwd.join(".fno/config.toml");
        let local_path = if cwd_local_path.is_file() {
            cwd_local_path.clone()
        } else {
            crate::paths::canonical_repo_root(cwd)
                .map(|root| root.join(".fno/config.toml"))
                .unwrap_or_else(|| cwd_local_path.clone())
        };
        // Tier B: budget caps and the bot-nudge overrides stay worktree-first,
        // unchanged - a deliberate local value here still works. Everything
        // else a worktree file might set is a merge-deciding leaf, resolved
        // below from the main checkout only.
        if let Ok(sc) = std::fs::read_to_string(&local_path) {
            let local = parse_or_emit(&sc, &local_path);
            if local.attended_wall_cap_minutes.is_some() {
                merged.attended_wall_cap_minutes = local.attended_wall_cap_minutes;
            }
            if local.attended_cost_cap_usd.is_some() {
                merged.attended_cost_cap_usd = local.attended_cost_cap_usd;
            }
            if local.unattended_wall_cap_minutes.is_some() {
                merged.unattended_wall_cap_minutes = local.unattended_wall_cap_minutes;
            }
            if local.unattended_cost_cap_usd.is_some() {
                merged.unattended_cost_cap_usd = local.unattended_cost_cap_usd;
            }
            if local.team_cost_cap_usd.is_some() {
                merged.team_cost_cap_usd = local.team_cost_cap_usd;
            }
            if local.flat_budget_cap.is_some() {
                merged.flat_budget_cap = local.flat_budget_cap;
            }
            if !local.nudge_overrides.is_empty() {
                // Without this line a project-local `[review.nudge]` (including
                // `enabled = false`) is read from the GLOBAL file only and the
                // repo's own overrides vanish - loop-check would post a nudge a
                // repo explicitly opted out of.
                merged.nudge_overrides = local.nudge_overrides;
            }
            if local.peer_identity.is_some() {
                let key = crate::trusted_config::TrustedKey::ReviewPeerIdentity;
                crate::agents_config::print_notes_once(&[key.ignored_note(&local_path)]);
            }
            // `local_path == cwd_local_path` means cwd carries a REAL file of
            // its own (the climb above only fires when it does not). Name
            // every merge-deciding leaf it sets but the main-checkout read
            // below will not use, instead of applying it silently.
            if local_path == cwd_local_path {
                let scope_path = crate::paths::main_checkout_config_path(cwd);
                // `resolve_loose`, not `!=`: `canonical_repo_root` always
                // returns a canonicalized root, while `cwd_local_path` keeps
                // cwd's own, possibly-unresolved form (macOS `/var` ->
                // `/private/var`). A raw comparison reads the main checkout
                // as "a distinct scope" on exactly that symlink gap and
                // prints a false "ignored" line for a setup this PR
                // promises stays unchanged.
                if crate::paths::resolve_loose(&scope_path)
                    != crate::paths::resolve_loose(&cwd_local_path)
                {
                    let ignored: &[(&str, bool)] = &[
                        ("review.posture", local.posture.is_some()),
                        ("review.human", local.human.is_some()),
                        ("review.required_bots", local.required_bots.is_some()),
                        ("review.github_apps", local.github_apps.is_some()),
                        ("review.optional_apps", local.optional_apps.is_some()),
                        ("review.reviewers", !local.reviewers.is_empty()),
                        (
                            "review.self_review_required",
                            local.self_review_required.is_some(),
                        ),
                        ("ci.declared_none", local.ci_declared_none),
                        ("done_probes", local.done_probes.is_some()),
                        ("review.peers", !local.peers.is_empty()),
                        ("external_reviewers", !local.external_reviewers.is_empty()),
                        ("review.max_rounds", local.max_rounds.is_some()),
                        (
                            "review.carry_interdiff_lines",
                            local.carry_interdiff_lines.is_some(),
                        ),
                        (
                            "review.github_approval_satisfies",
                            local.github_approval_satisfies.is_some(),
                        ),
                    ];
                    for (key, set) in ignored {
                        if *set {
                            crate::paths::warn_main_checkout_only_once(
                                key,
                                &cwd_local_path,
                                &scope_path,
                            );
                        }
                    }
                }
            }
        }
        // Tier A: the leaves that decide a merge come from the main checkout
        // only, never a worktree's file - stricter or not. Falls back to
        // `cwd` itself when no main checkout can be found (today's one-file
        // behavior for a folder outside any worktree), and to GLOBAL for a
        // leaf the main checkout does not set, same as every other leaf here.
        let scope_path = crate::paths::main_checkout_config_path(cwd);
        if let Ok(sc) = std::fs::read_to_string(&scope_path) {
            let scope = parse_or_emit(&sc, &scope_path);
            if scope.ci_declared_none {
                merged.ci_declared_none = true;
            }
            if !scope.external_reviewers.is_empty() {
                merged.external_reviewers = scope.external_reviewers;
            }
            if scope.required_bots.is_some() {
                // Some([]) is a meaningful project override (declared
                // no-review-gate), so presence - not non-emptiness - wins.
                merged.required_bots = scope.required_bots;
            }
            if scope.github_apps.is_some() {
                merged.github_apps = scope.github_apps;
            }
            if scope.optional_apps.is_some() {
                merged.optional_apps = scope.optional_apps;
            }
            if !scope.reviewers.is_empty() {
                merged.reviewers = scope.reviewers;
            }
            if scope.self_review_required.is_some() {
                // Presence, not value: `self_review_required = false` is the
                // documented repo opt-out, so a project Some(false) must
                // override a global Some(true). Same overlay rule as
                // required_bots.
                merged.self_review_required = scope.self_review_required;
            }
            if scope.posture.is_some() {
                // Same presence rule: the rung is a project policy leaf, so
                // an explicit posture must override the global file and the
                // inference must not silently read the global-only view.
                merged.posture = scope.posture;
            }
            if scope.human.is_some() {
                // Same presence rule: the person gate is a project policy
                // leaf, so a project review.human must override the global
                // file's value.
                merged.human = scope.human;
            }
            if !scope.peers.is_empty() {
                merged.peers = scope.peers;
            }
            if scope.peer_identity.is_some() {
                // The identity a peer review counts under comes from the
                // machine config alone.
                let key = crate::trusted_config::TrustedKey::ReviewPeerIdentity;
                crate::agents_config::print_notes_once(&[key.ignored_note(&scope_path)]);
            }
            if scope.done_probes.is_some() {
                // Presence, not non-emptiness: a project `done_probes = []`
                // is a deliberate "this repo declares none", same rule as
                // required_bots. Omitting this line entirely is the silent
                // guardrail bypass this list keeps re-inviting - the field
                // would be read from the GLOBAL file only and the project's
                // own gate would never run.
                merged.done_probes = scope.done_probes;
            }
            if scope.max_rounds.is_some() {
                merged.max_rounds = scope.max_rounds;
            }
            if scope.carry_interdiff_lines.is_some() {
                merged.carry_interdiff_lines = scope.carry_interdiff_lines;
            }
            if scope.github_approval_satisfies.is_some() {
                merged.github_approval_satisfies = scope.github_approval_satisfies;
            }
        }
        merged
    };

    // Resolve the must-have-reviewed list once (code default when unset). The
    // author harness (from the ambient env markers, shared with claims.rs) drives
    // the same-model peer guard; None leaves the set unchanged.
    // `--author-harness none` pins the no-harness case, which an absent flag
    // cannot express, and an absent flag keeps reading the ambient markers.
    // The pin is recorded separately: a PINNED none is the hermetic opt-out,
    // while an UNRESOLVED None (absent or ambiguous markers) floors the
    // self-review reviewer instead of dropping it.
    let author_harness_pinned_none = matches!(author_harness_override, Some("none") | Some(""));
    let author_harness = match author_harness_override {
        Some("none") | Some("") => None,
        Some(h) => Some(h.to_string()),
        None => crate::claims::resolve_harness(),
    };
    let required_bots = resolved_required_bots_for_author(&settings, author_harness.as_deref());
    let mut required_reviewers = settings.reviewers.clone();
    for reviewer in resolved_local_peer_reviewers_for_author(&settings, author_harness.as_deref()) {
        if !required_reviewers.contains(&reviewer) {
            required_reviewers.push(reviewer);
        }
    }
    let optional_bots = resolved_optional_bots(&settings);
    let optional_lane_configured = settings
        .optional_apps
        .as_ref()
        .is_some_and(|v| !v.is_empty());
    let nudge_configs = resolved_nudge_configs(&settings);

    // The derived sets the status composer reads. The optional-name set is
    // the resolved logins plus every peer posting identity (the shared one
    // first, matching the Python order); the lane half is the merge gate's
    // own config reading, spelled here so pr_status never touches the
    // pub(super) fields directly.
    let mut optional_reviewer_names = optional_bots.clone();
    if let Some(shared) = settings.peer_identity.as_deref().filter(|s| !s.is_empty()) {
        optional_reviewer_names.push(shared.to_string());
    }
    for peer in &settings.peers {
        if let Some(id) = peer.identity.as_deref().filter(|s| !s.is_empty()) {
            optional_reviewer_names.push(id.to_string());
        }
    }
    let lane_configured = settings
        .required_bots
        .as_ref()
        .is_some_and(|v| !v.is_empty())
        || settings
            .optional_apps
            .as_ref()
            .is_some_and(|v| !v.is_empty())
        || !settings.reviewers.is_empty()
        || settings.peer_identity.is_none() && settings.peers.iter().any(|p| p.identity.is_none());
    let code_review_configured = settings
        .reviewers
        .iter()
        .any(|r| normalize_reviewer(r) == "code-review");
    let self_review_floor_on = settings.self_review_required.unwrap_or(true);
    let approval_satisfies = settings.github_approval_satisfies.unwrap_or(true);
    // The person gate reads off the same settings leaf. `lane_configured`
    // stays keyed to the login/local lanes (the self-review floor's
    // stock-install predicate reads it), so the human flag rides beside it
    // and only the lane predicate folds it in. Explicit ui gates like
    // always; an absent key stays not-owed (ReviewHuman::owed).
    let human_required = ReviewHuman::owed(settings.human);

    ReviewInputs {
        project_events,
        global_events,
        repo_slug,
        settings,
        author_harness,
        author_harness_pinned_none,
        required_bots,
        required_reviewers,
        optional_bots,
        // Lane CONFIGURATION is explicit config, never the built-in default:
        // the default logins are honored-if-present where a lane exists, but
        // they must not light up the login gate, the coverage publisher's
        // lane predicate, or the self-review floor on a stock install.
        optional_lane_configured,
        nudge_configs,
        optional_reviewer_names,
        lane_configured,
        code_review_configured,
        self_review_floor_on,
        approval_satisfies,
        human_required,
    }
}

#[cfg(test)]
#[path = "review_inputs_tests.rs"]
mod tests;
