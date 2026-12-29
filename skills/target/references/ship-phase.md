# Ship Phase: Merge + Conflict Resolution

Reference for the target ship phase. If GitHub reports a conflict, merge origin/main.

## Preconditions (before entering the ship phase)

The ship phase creates the PR. Whatever is on the feature branch at ship
time is what ships. Therefore, before the ship phase fires:

1. The validate command has run locally green (tests / typecheck / build); CI
   green on the PR is verified by the loop-check command at promise time.
2. Docs (architecture + how-to) are committed to the feature branch (unless
   `no_docs` is set) so they ride in the same PR, get reviewed alongside the
   code, and cannot be stranded by an auto-merge firing on external review.
3. Browser testing has run for `has_ui` surfaces (unless `no_browser` is set).
   Browser testing is advisory run-and-log: it never blocks the PR and is not
   a loop-check input, but running it before ship lets any findings ride in the
   same PR.

If the docs phase has not run and `no_docs` is not set, target should loop
back and run it before creating the PR. The ship phase itself should NOT
create missing docs - that would couple concerns and hide bugs in the phase
resolver.

## The fno-web doc node (user-facing features)

The fno repo only. Another project documents a feature in its own docs, in this PR.

A user-facing feature ships its fno-web doc with it. User-facing means CLI help, config schema, a skill, a hook users see, or mux paint. At ship time the PR body names its doc, or carries `Docs: none, <reason>`.

When the body names a doc, file the doc node:

```bash
fno backlog idea "docs: <the surface> user journey" \
  --audience <who it serves> --why "<the goal>" --done-means "<what done reads as>" --parent <epic-id> \
  --project fno-web --blocked-by <this-node-id> --source-node <this-node-id> \
  --size S --difficulty low
```

Append the details the docs worker needs. Name the changed surface. Name the doc path under `fno-sh-docs/`. Name the two skills the doc is written and checked with: fno-doc-writing, asd-ste100. Say the docs subagent runs on a non-GLM model.

The blocked_by link routes the node. It stays unblocked until the code PR merges. `fno backlog advance` then dispatches it to the fno-web lead. A blocked node never quarantines, so the link also exempts it from stale-ready auto-defer.

The doc PR holds at merge for the user's look. The user sees real screenshots on the Footnote Visual Log before the doc merges. This is the same hold a UI PR takes.

That merge goes through the door too: `fno do pr merge <n>` run in the fno-web checkout. Never `gh pr merge` and never a hand-rolled check read. A failed commit status carries its result in `state` and has no `conclusion` key, so a jq read of `conclusion` reports it green.

## Before a paint PR asks for the look

A PR that touches a paint path holds for the user's look. Run the design critic first, so the user judges taste, not defects. Do these steps in this order:

1. Shoot main and the PR head under the dark and the light theme. Save the shots in the vault `mux` folder as `<node>-*.png`. Link the shots in the PR body by their absolute path, or deliver the file. A path that resolves only inside the checkout answers nothing.
2. Run `fno agent internal target visual critique-prep <node>`. It pairs the shots and writes `<node>-critique.json` at the PR head.
3. Reach for `fno:design-critic` on the node, as [toolbag.md](toolbag.md) shows. On Claude, the `fno:design-critic` agent loads it. Codex and opencode load the skill directly, because they cannot run a plugin agent type. It fills the findings against [mux-design-system.md](https://github.com/fnodotdev/fno/blob/main/docs/architecture/mux-design-system.md).
4. Fix every `high` finding. Push, then shoot again, run prep again and run the critic again at the new head.
5. When no `high` finding stays open, stop. The `visual_approval` gate files the look page itself and lists what the critic checked and left.

When the paint diff changes only comments or code names, skip all five steps. The gate clears that diff without shots.

## Preflight before a push (opt-in rehearsal, decided by policy)

Distinct from the environment preflight in Step 3g (working-tree / deps / auth
checks): this is the deterministic **test-parity** runner that reproduces CI's
smoke + rust legs locally so a green here means a green PR, killing the
push-wait-red-fix loop where each ~10-minute CI round surfaces one new failure.

It is an OPT-IN rehearsal, never the authority. CI on the PR head is the merge gate. `fno do pr evidence-required` is the single decision point: it reads `config.preflight.required` (default false) and the `FNO_SKIP_PREFLIGHT=1` escape. This bash path and the Python lanes cannot disagree. A project that wants the mandatory rehearsal back sets `preflight.required = true`.

```bash
# Before the first PR push, and again before the push you expect to settle
# green - only when the POLICY asks for it. evidence-required folds in every
# skip rule (FNO_SKIP_PREFLIGHT, docs-only, runner existence), so this file
# adds no second decider on top of it. A failed or unparsable fno call yields
# an empty string, which is not "true", so this fails open in the same
# direction as the Python policy (CI still verifies the PR head).
pf_required="$(fno do pr evidence-required --base "${BASE:-origin/main}" 2>/dev/null | jq -r '.required // false')"
if [[ "$pf_required" == "true" && -x scripts/ci/preflight.sh ]]; then
  scripts/ci/preflight.sh; pf_rc=$?
  # Branch on the code. Collapsing every non-zero into "RED" is what sends a
  # loop hunting a test failure that does not exist: 5 means the run lost the
  # shared worktree and earned no verdict at all, 3 means it queued for the
  # lock and gave up at --wait-timeout, and 6 means the base is stale.
  case "$pf_rc" in
    0) : ;;
    5) scripts/ci/preflight.sh; retry_rc=$?
       # Classify the RETRY too. Reporting contention for a retry that came back
       # RED would repeat the very mislabelling this branching exists to fix.
       case "$retry_rc" in
         0) : ;;
         3) echo "preflight gave up waiting again - do NOT loop; re-run once with a longer --wait-timeout or set FNO_SKIP_PREFLIGHT=1 and let CI verify"; exit 1 ;;
         5) echo "preflight VOID twice - shared worktree contention, retry later"; exit 1 ;;
         6) echo "preflight refused a stale base - report the stale-base refusal to the lead, then re-run after it is resolved"; exit 1 ;;
         *) echo "preflight RED - fix before pushing"; exit 1 ;;
       esac ;;
    3) echo "preflight gave up waiting for the lock - do NOT write a retry loop (loops are the contention); re-run once with a longer --wait-timeout or set FNO_SKIP_PREFLIGHT=1 and let CI verify"; exit 1 ;;
    6) echo "preflight refused a stale base - report the stale-base refusal to the lead, then re-run after it is resolved"; exit 1 ;;
    *) echo "preflight RED - fix before pushing"; exit 1 ;;
  esac
fi
```

- Stock config: no local preflight runs before a push. In a project other than the fno repo, run that project's own checks and tests. In the fno repo the focused checks are fmt for Rust changes, `bash scripts/ci/check-file-budget.sh` where the repo ships it, and the blast-radius tests. Run the budget check after each commit that grows code. The number then arrives while a cut is still cheap. `fno doctor lint style` remains a voluntary hand-run command. CI is the gate. Six concurrent full preflights at load 415 with zero completions set this default.
- **A project that set `preflight.required = true`:** run `scripts/ci/preflight.sh` (full) before the first push and the settle-green push. Between fix-loop commits (external-review fixes, iteration pushes) run `scripts/ci/preflight.sh --retry-failed`. It re-checks only the legs that failed last time. The legs are smoke, fmt, cargo test, and the leak guard, recorded per leg in `.fno/preflight-last-failed-legs.txt`. Then run one **full** pass before the push you expect to go green. A subset green is not a full green. The runner labels it, and a retry with no usable record runs every leg and earns FULL.
- The receipt preflight mints is **review-entry evidence, not merge eligibility**. `fno do pr evidence-check` needs it to open the PR only on a project that opted in. Hosted CI on the PR head plus the configured reviewers decide the merge. Nothing local gates the merge. It survives a rebase (`fno do pr evidence-check --allow-rebase-equivalent`, matching verbatim patch ids) but not a code change. It never rescues a failed or pending receipt for HEAD itself.
- The guard is `-x scripts/ci/preflight.sh`, a relative existence check. It no-ops in any repo that does not ship the script. The self-containment lint forbids repo-root-anchored script refs, and the relative form is portable.
- Escape hatches stay explicit and auditable. `fno do pr evidence-required` is the ONE decision source: it reads `FNO_SKIP_PREFLIGHT=1` and the docs-only rule itself. A docs-only diff (only `docs/`, `internal/`, and the root `README.md`) skips by policy inside that call. The script itself never self-skips, and this file never second-guesses the policy.

See the repo-root `docs/preflight.md` for the full convention.

## Link PR→node (right after /fno:ship pr create, before any merge)

The moment `/fno:ship pr create` returns the new PR number/URL - for EVERY ship run,
including `no-merge` - link it to the backlog node so the selection guard
(`_has_unmerged_open_pr`, `cli/src/fno/graph/cli.py:68`) sees the node is in
flight. Without this, a `no-merge` worker opens the PR, exits, its PID-based
`node:<id>` claim goes stale, and the node reads as fresh `ready` work again -
a duplicate dispatch then rebuilds the already-shipped work into a conflicting PR.

This link lets `pr-watch`, `fno backlog reconcile`, and merge-triggered auto-continue find the PR via `node.pr_number`. Write it, read it back, and retry once. If the link still does not stick, refuse to promise. Do this before the optional merge step below:

```bash
# graph_node_id lives in the target-state.md manifest BODY (below the closing
# frontmatter fence) - the same field finalize.rs reads (finalize.rs:125-161).
# Scope to the body so a frontmatter line (e.g. an `input:` value that happens
# to contain `graph_node_id:`) can never be grabbed first; strip quotes/CR and
# skip a `null` placeholder.
NODE_ID=$(awk '
  /^---[[:space:]]*$/ { fence++; next }            # frontmatter fences
  fence < 2 { next }                               # ignore everything above the body
  /^graph_node_id:[[:space:]]/ {
    sub(/^graph_node_id:[[:space:]]*/, ""); gsub(/[[:space:]"\047\r]/, "")
    if ($0 != "" && $0 != "null") { print; exit }
  }
' .fno/target-state.md 2>/dev/null)

if [[ -n "$NODE_ID" && "$NODE_ID" != "-" && -n "${PR_NUMBER:-}" ]]; then
  existing=$(fno backlog get "$NODE_ID" --field pr_number 2>/dev/null | tr -d '[:space:]' || true)
  if [[ -n "$existing" && "$existing" != "null" && "$existing" != "$PR_NUMBER" ]]; then
    # AC1-EDGE: an out-of-band authority (reconcile's merge ground truth) already
    # linked a DIFFERENT PR. Surface, do NOT overwrite - the node is linked and
    # the window is owned; reconcile stays the merge-time authority.
    echo "ship: node $NODE_ID already linked to PR #$existing (out-of-band authority); leaving as-is, not writing #$PR_NUMBER" >&2
  else
    link_ok=""
    for attempt in 1 2; do
      # Idempotent: re-writing the same PR_NUMBER converges (AC2-FR crash re-run).
      # The verify+retry below reports a real failure as a promise blocker, so
      # this swallow is bounded and visible.
      # lint-ok: fno-mutation-swallowed
      fno backlog update "$NODE_ID" "pr_number=$PR_NUMBER" "pr_url=$PR_URL" 2>/dev/null || true
      # `|| true`: a failing get (lock contention) must fall through to the retry
      # and ultimately the promise blocker, never abort the shell under set -e.
      got=$(fno backlog get "$NODE_ID" --field pr_number 2>/dev/null | tr -d '[:space:]' || true)
      [[ "$got" == "$PR_NUMBER" ]] && { link_ok=1; break; }
    done
    if [[ -z "$link_ok" ]]; then
      # AC2-ERR: the write did not stick after one retry. REFUSE TO PROMISE - an
      # unlinked node re-dispatches as duplicate work; blocking is cheaper than
      # the cleanup. Emit help and STOP; do NOT emit <promise>.
      echo "<help reason=\"pr-node-link-failed\" evidence=\"node $NODE_ID pr_number=${got:-<none>} expected=$PR_NUMBER\">PR #$PR_NUMBER did not link to backlog node $NODE_ID after one retry; refusing to promise. Fix then re-ship: fno backlog update $NODE_ID pr_number=$PR_NUMBER pr_url=$PR_URL</help>"
      exit 1
    fi
  fi
fi
```

The read-back is the gate: a `fno backlog update` that reports success but does
not persist (graph-lock contention, a partial write) is caught by re-reading
`pr_number` and comparing. `_reconcile.py` remains the merge-time authority on
`pr_number` - the verified retry never fights it (the different-value branch
above defers to it), and the same-value race converges benignly.

## Resolve conflicts before merge

A PR GitHub reports as mergeable needs no branch update before merging. Being behind main alone is not a reason to update it. If GitHub reports a conflict, check which files main changed before you merge. Record existing untracked files to protect them during cleanup.

```bash
cd "$(git rev-parse --show-toplevel)" &&
git status --short --untracked-files=all &&
git fetch origin main &&
blocked="$(for d in .codex .agents; do
  if [ -e "$d" ] && [ ! -w "$d" ]; then
    git diff --name-only HEAD...origin/main -- "$d" || exit 1
  fi
done)" &&
if [ -n "$blocked" ]; then
  printf 'merge not started, read-only here:\n%s\n' "$blocked"
else
  git merge origin/main
fi
```

On `merge not started`, do not merge or write those files another way. Commit only your own work, check `git status --short`, mail your lead and stop. Report any remaining changes in place of the clean status.

```bash
fno mail send "<lead>" --body "Merge of origin/main into <branch> (PR <n>) not started. Main changed <files>, which my sandbox cannot write. My worktree is clean at <sha>. You or the user decide how main gets in."
```

If a merge already stopped with `Operation not permitted`, do not fetch again. The cleanup compares files with the same `origin/main` the merge used. Never use `git clean`, `git reset --hard` or `git stash` here. Each can take your own work. If you can confirm the failed merge created the untracked copies, run this from the repo root. If unsure, leave them and mail your lead.

```bash
git diff -z --name-only --diff-filter=A HEAD...origin/main | while IFS= read -r -d '' f; do
  [ -f "$f" ] && [ ! -L "$f" ] || continue
  git --literal-pathspecs ls-files --others --exclude-standard -z -- "$f" | IFS= read -r -d '' || continue
  blob=$(git hash-object -- "$f") || continue
  # A clean filter can hide local edits from the path-based hash.
  [ "$blob" = "$(git hash-object --stdin < "$f")" ] || continue
  [ "$blob" = "$(git rev-parse "origin/main:$f")" ] && rm -- "$f"
done
git status --short
```

Mail your lead the refusal and the remaining status, including any tracked changes you did not make. Stop there.

If the merge conflicts, inspect the conflicting files and dispatch the `conflict-resolver` agent to resolve and stage them. The caller completes the merge commit. After the merge succeeds, push once with a plain `git push`. If Git resolves the merge without conflicts, push once as well. Review and CI must cover the resulting head before merge.

Do not delegate automatic resolution of these paths. Report them to the lead.

- Migrations: `**/migrations/**`, `schema.prisma`, `supabase/migrations/**`
- Secrets: `.env`, `*.env.*`, `**/secrets/**`
- Lock files: `package-lock.json`, `yarn.lock`, `Cargo.lock`, `Gemfile.lock`, `uv.lock`, `poetry.lock`
- Git configuration: `.gitattributes`, `.gitignore`
- Any file with more than three conflict markers

## Moved from SKILL.md: validate

**Preflight is opt-in, CI is the gate.** A stock config never runs `scripts/ci/preflight.sh` before a push. Every ship path asks `fno do pr evidence-required`, which reads `config.preflight.required` (default false) plus the `FNO_SKIP_PREFLIGHT=1` escape. The Python lanes and the bash ship path cannot disagree. Direct `fno do pr push` also skips the runner by default. Pass `--preflight` to opt in. `--no-preflight` remains an accepted no-op for compatibility. The pre-push obligation is this project's own checks and tests. What follows is the fno repo's set. They are `cargo fmt --check` for rust changes. Where the repo ships `scripts/ci/check-file-budget.sh`, run `bash scripts/ci/check-file-budget.sh` after each commit that grows code. It is the CI gate itself. It prints net lines against the allowance. You learn the number while a cut is cheap, not from a red check after the push. It counts commits only, and it names any uncommitted change it did not count. For markdown changes run `fno doctor lint style --surface markdown --files <changed .md> --diff-base origin/main`. Commit first, and not for hygiene. The line numbers come from `git diff <base>...HEAD`, so they describe the COMMITTED file. The content is read from the working tree. On a dirty tree those are two different files. The gate then reads a violation against a line nobody touched, while the added line goes unread. The `inspected N added line(s)` count it prints is how you tell a clean scan from an empty one. The run reads every added line, even in a file that carries a `style-exception` marker. This very file carries one, and the gate still checks any line you add to it. In the fno repo no local build or test joins the set. CI builds and tests the PR head. A worker builds locally only to reproduce a bug or take mux shots. A project that wants the full 22-to-47-minute local rehearsal back sets `preflight.required = true`. Full contract: [references/ship-phase.md](ship-phase.md) and the repo-root `docs/preflight.md`.
