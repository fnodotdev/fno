#!/usr/bin/env bash
# Emit a head-pinned review_attestation event (Phase 2).
#
# WHAT THIS CERTIFIES: a CLEAN review at the current head. It is a hand-run of
# a producer that missed, never a way past an open finding. Running it over
# unresolved findings makes the gate the whole board trusts tell a lie, and
# nothing downstream can tell that apart from a real pass.
#
# This is the single producer surface for the config.review.reviewers gate: a
# local reviewer that leaves NO GitHub review object emits this event so
# `fno-agent loop-check` can read it as gate evidence. The reviewer name is
# NOT an allowlist here - a project-registered reviewer
# (config.review.reviewer_registry) attests through this same helper,
# which is why the registry needed no new producer machinery.
#
# STILL RUN THIS AFTER THE REVIEWED COMMIT IS THE TIP. The old rule here was
# "a pass on a prior commit stops counting the moment a new commit lands",
# and that is no longer true (/): loop-check now decides
# freshness from the PR's own code-diff identity, so an attestation carries
# across a rebase or a documentation-only advance. It still dies on any real
# code change, and it still dies on every failure path, so emitting before
# committing pins a commit your findings are not about and buys nothing.
#
# WHAT THIS EVENT PROVES: that a commit was pinned. NOT that a review
# happened. The review command emits nothing itself, and this script records the
# reviewer name and verdict it is PASSED. Nothing here can tell a real review
# from a caller that typed the arguments.
#
# Usage: emit-attestation.sh <reviewer> [verdict] [reviewer_context] [execution_context] [output_contract] [--findings-file <path>]
#   <reviewer>  a built-in (sigma | peer | code-review | declare) or any name declared
#               in config.review.reviewer_registry (a leading '/' is stripped)
#   [verdict]   pass (default) | fail; IGNORED when --findings-file is given -
#               the verdict is the one the classifier measured from the
#               record: pass only on zero blocking findings and a readable
#               contract (prose_unparseable always rides a fail)
#   [reviewer_context]  fresh | shared | unknown (default unknown); positive
#                       context evidence only, never inferred from the sender
#   [execution_context] inline (default) | fork; where the review ran; carried
#                       on the row beside output_contract
#   [output_contract]   json_block (default) | report_findings | prose_unparseable;
#                       the contract the review's result surfaced under.
#                       prose_unparseable means the review ANSWERED and its
#                       answer was not machine-readable; it always rides a
#                       fail verdict, because an unreadable answer must leave
#                       a row without clearing coverage.
#   [--stamp-provenance typed|derived]  how the reviewer_context stamp was
#               made (D2344 ruling 3). typed (default) is the calling lane's
#               claim; derived is a producer that read harness records itself
#               and stamped from them (the native code-review hook passes it).
#   [--findings-file <path>]  a JSON findings payload; classified by `fno do
#               review classify` and carried on the event as the finding record.
#               A malformed or unreadable file is a refusal, never an empty record.
#   [--refuse <reason>]  journal a terminal refused review_invocation row for an
#               attempt that produced no verdict without failing a measurement
#               (the fresh runner's silent reviewer). Emits NO attestation and
#               exits 1: the exit is the refusal, the row is the record.
#   [--repo-root <path>]  record a review of a PAIRED PR in another repo (the
#               cross-repo docs pair). Every git read runs against that
#               checkout and the journal, repo slug and mirror resolve to it
#               through the standard FNO_REPO_ROOT accessor - no second writer.
#               The arm is gated on dispatch evidence: a live review hold held
#               by THIS session on the target branch at the target head. A
#               session that did not dispatch the review cannot record it.
#               A session with no caller manifest has no session id to join
#               with and is refused the same way; that close runs the
#               ordinary form from the paired worktree instead (an UNJOINED
#               origin still counts for coverage).
set -euo pipefail

usage() {
  # Anchored on the `# Usage:` marker, never on line numbers. A `sed -n
  # '13,16p'` prints whatever happens to sit at those lines, so it silently
  # printed the wrong paragraph the moment the header above it grew - which is
  # exactly what happened here, and the only reason it was caught is that a
  # test asserted the literal "Usage:". Print from the marker to the end of
  # that comment block instead, so the block can move freely.
  sed -n '/^# Usage:/,/^[^#]/p' "$0" | sed '/^[^#]/d; s/^# \{0,1\}//'
}

# A flag-shaped first argument is NEVER a reviewer name. Without this, `--help`
# was accepted as one and emitted a real `verdict=pass` attestation against the
# current HEAD: asking this script how to run it wrote evidence onto the merge
# gate. Any typo'd or stray flag did the same. There is no reviewer name in any
# registry that begins with `-`, so refusing the whole shape costs nothing and
# closes the class rather than the one spelling.
# reviewer starts empty so the lstrip loop below is a no-op in refusal mode:
# under set -u the loop runs before the refusal exit and $reviewer is
# otherwise never assigned there.
refuse_reason=""
reviewer=""
case "${1:-}" in
  -h | --help)
    usage
    exit 0
    ;;
  --refuse)
    refuse_reason="${2:-}"
    if [[ -z "$refuse_reason" ]]; then
      echo "emit-attestation: --refuse needs a reason; no event emitted" >&2
      exit 2
    fi
    ;;
  -*)
    echo "emit-attestation: '$1' is a flag, not a reviewer name; no event emitted" >&2
    echo >&2
    usage >&2
    exit 2
    ;;
esac

# --findings-file <path> (positionals first, flag after): the classified
# finding record rides onto the event. The classification itself is `fno do
# review classify --emit-record`, the one shell entry point, so the blocking
# rule is never reimplemented in bash. A malformed or unreadable findings
# file is a refusal, not an empty record: an unmeasurable finding set must
# not attest as though it classified zero.
# --repo-root <path> rides the same shape: positionals first, flag after.
findings_file=""
repo_root_target=""
stamp_provenance="typed"
prev_arg=""
positional=()
for arg in "$@"; do
  if [[ "$prev_arg" == "--findings-file" ]]; then
    findings_file="$arg"
    prev_arg=""
    continue
  fi
  if [[ "$arg" == "--findings-file" ]]; then
    prev_arg="$arg"
    continue
  fi
  if [[ "$prev_arg" == "--repo-root" ]]; then
    repo_root_target="$arg"
    prev_arg=""
    continue
  fi
  if [[ "$arg" == "--repo-root" ]]; then
    prev_arg="$arg"
    continue
  fi
  if [[ "$prev_arg" == "--stamp-provenance" ]]; then
    stamp_provenance="$arg"
    prev_arg=""
    continue
  fi
  if [[ "$arg" == "--stamp-provenance" ]]; then
    prev_arg="$arg"
    continue
  fi
  positional+=("$arg")
done
[[ -z "$prev_arg" ]] || {
  echo "emit-attestation: ${prev_arg} needs a value; no event emitted" >&2
  exit 2
}

# The refusal mode names no reviewer and takes no verdict: it rides the shared
# resolution below (head, branch, invocation id, command) and journals one refused
# row. Everything reviewer-shaped here is skipped when refusing.
if [[ -z "$refuse_reason" ]]; then
  reviewer="${positional[0]:?reviewer name required: a built-in (sigma|code-review|declare) or a config.review.reviewer_registry name}"
  verdict="${positional[1]:-pass}"
  reviewer_context="${positional[2]:-unknown}"
  execution_context="${positional[3]:-inline}"
  output_contract="${positional[4]:-json_block}"
  case "$reviewer_context" in
    fresh|shared|unknown) ;;
    *)
      echo "emit-attestation: reviewer_context must be fresh, shared, or unknown (got '$reviewer_context')" >&2
      exit 2
      ;;
  esac
  case "$execution_context" in
    inline|fork) ;;
    *) echo "emit-attestation: execution_context must be inline or fork (got '$execution_context')" >&2; exit 2 ;;
  esac
  case "$stamp_provenance" in
    typed|derived) ;;
    *) echo "emit-attestation: stamp_provenance must be typed or derived (got '$stamp_provenance')" >&2; exit 2 ;;
  esac
  case "$output_contract" in
    report_findings|json_block|prose_unparseable) ;;
    *) echo "emit-attestation: output_contract must be report_findings, json_block or prose_unparseable (got '$output_contract')" >&2; exit 2 ;;
  esac
fi
while [[ "$reviewer" == /* ]]; do reviewer="${reviewer#/}"; done # strip ALL leading slashes (parity with both parsers' lstrip / trim_start_matches)

# Cross-repo target (the paired docs PR): validate the checkout, then pin the
# fno calls at it. FNO_REPO_ROOT routes journal, repo slug and mirror through
# the SAME accessors every reader uses (config_cli resolve_repo_root), so no
# second writer appears. run_git scopes every derivation read to the target;
# ambient reads (the caller's own toplevel, manifest, identity) stay bare.
# The caller must be able to say WHICH checkout: an empty or non-git target
# is a refusal, never a silent fallback to the ambient repo.
run_git() {
  if [[ -n "$repo_root_target" ]]; then
    git -C "$repo_root_target" "$@"
  else
    git "$@"
  fi
}
if [[ -n "$repo_root_target" ]]; then
  [[ -d "$repo_root_target" ]] || {
    echo "emit-attestation: --repo-root is not a directory: $repo_root_target; no event emitted" >&2
    exit 2
  }
  if ! ambient_root="$(git rev-parse --show-toplevel 2>/dev/null)"; then
    echo "emit-attestation: caller is not in a git repo; no event emitted" >&2
    exit 1
  fi
  target_physical="$(cd "$repo_root_target" 2>/dev/null && pwd -P)" || {
    echo "emit-attestation: --repo-root is unreadable: $repo_root_target; no event emitted" >&2
    exit 2
  }
  if [[ "$target_physical" == "$(cd "$ambient_root" && pwd -P)" ]]; then
    echo "emit-attestation: --repo-root names the caller's own repo; drop the flag and run the ordinary form; no event emitted" >&2
    exit 2
  fi
  if ! git -C "$target_physical" rev-parse --git-dir >/dev/null 2>&1; then
    echo "emit-attestation: --repo-root is not a git checkout: $repo_root_target; no event emitted" >&2
    exit 2
  fi
  repo_root_target="$target_physical"
  export FNO_REPO_ROOT="$repo_root_target"
fi

head_sha="$(run_git rev-parse HEAD 2>/dev/null)" || {
  echo "emit-attestation: not a git repo (cannot head-pin); no event emitted" >&2
  exit 1
}

# The journal is SHARED across worktrees by design (one repo-space journal
# every worktree resolves), so head_sha alone cannot
# say which PR an attestation is about: two branches can carry the same code
# delta and a global head-sha match then counts a foreign review. The branch
# is what scopes the event to the PR that was reviewed.
#
# The branch name follows one rule, owned by `fno do review read
# --print-branch`: a reviewer worktree that sits at its upstream's tip records
# the upstream short name (the PR's headRefName), and every other checkout
# records its local name. The receipt keys on the same rule, so the receipt
# and this event always name one branch.
#
# The base is the branch `fno do review read` measured
# from (a literal `main` comparison recorded `branch=develop` on every
# develop-based repo, scoping the author's feature-branch attestation to a
# branch no PR would ever carry). It is never `refs/remotes/origin/HEAD`: a
# clone made from another checkout points that ref at whatever branch the
# checkout sat on, so a 2-file review was recorded as 216 files. The remote's
# own default, then `main`, answer only when the reader does not: the script
# can be newer than the installed fno. A detached HEAD names no branch at all:
# refuse rather than record "" - the empty string is byte-identical to the
# pre-branch-field backlog, so a live emit would mint a fresh legacy member
# no later carry can scope. A receipt for this head answers with no network
# read. An unanswered base read never refuses the base below: the remote's
# default, then `main`, answer. The branch read below refuses only for a
# checkout at the tip of an upstream with another name, when no receipt and
# no PR base answer.
base="$(cd "${repo_root_target:-.}" && "${FNO:-fno}" do review read --base 2>/dev/null || true)"
if [[ "$base" != origin/* || "$base" == *$'\n'* ]]; then
  base="$(run_git ls-remote --symref origin HEAD 2>/dev/null | sed -n 's|^ref: refs/heads/\(.*\)[[:space:]]HEAD$|origin/\1|p' || true)"
fi
base="${base#origin/}"
base="${base:-main}"
# The branch comes from the one rule `fno do review read` keys its receipt on,
# so the receipt and this event cannot name two branches. An fno older than
# this script does not know the flag: refuse rather than guess a branch.
branch_err="$(mktemp)"
branch_rc=0
branch="$(cd "${repo_root_target:-.}" && "${FNO:-fno}" do review read --print-branch 2>"$branch_err")" || branch_rc=$?
if [[ "$branch_rc" == "2" ]] || grep -q 'takes only --base' "$branch_err" 2>/dev/null; then
  rm -f "$branch_err"
  echo "emit-attestation: the installed fno does not know \`fno do review read --print-branch\`; run \`fno update\`, then emit again. No event emitted" >&2
  exit 1
fi
if [[ "$branch_rc" != "0" || -z "$branch" || "$branch" == *$'\n'* ]]; then
  echo "emit-attestation: \`fno do review read --print-branch\` named no PR branch ($(head -1 "$branch_err" 2>/dev/null)); a detached HEAD names none. No event emitted" >&2
  rm -f "$branch_err"
  exit 1
fi
rm -f "$branch_err"

# Shared resolution for BOTH exits below (the refusal and the emit): the actor
# reads and the invocation id. Hoisted above the diff measurement so the
# empty-diff refusal can journal its own terminal row - a refusal that writes
# nothing leaves the daemon's `sent` review_invocation row orphaned, which
# reads downstream as "never attempted" rather than "attempted, nothing to
# read" (the 2026-08-30 shape: open PRs sat uncovered while their reviews
# reported clean over empty diffs).
repo_root="$(git rev-parse --show-toplevel 2>/dev/null || echo "$PWD")"
# The emits below pass NO --events: the writer's default resolution keys on
# the cwd's repo and routes through the same space accessors (and the same
# pins) as every reader. Naming a path here would fork this emitter from
# whichever algorithm computed it - a binary with an older slug shape would
# file the attestation in a directory no reader of this source resolves.
session_id=""; harness_session_id=""
# The manifest greps run once per readable path via the door-resolved list:
# the checkout copy first, then the space-resolved one. An fno-managed
# worktree keeps its manifest ONLY at the space path (the state-root
# inventory), so without the second read the sidecar fallback below finds no
# session and the row attests UNJOINED - the invocation join then dies even
# though the hold and the pending sidecar are both intact.
read_manifest_fields() {
  session_id=$(grep '^session_id:' "$1" \
    | head -1 | sed 's/^session_id:[[:space:]]*//' | tr -d '[:space:]' || true)
  harness_session_id=$(grep '^harness_session_id:' "$1" \
    | head -1 | sed 's/^harness_session_id:[[:space:]]*//' | tr -d '[:space:]' || true)
}
if [[ -f "$repo_root/.fno/target-state.md" ]]; then
  read_manifest_fields "$repo_root/.fno/target-state.md"
fi
if [[ -z "$harness_session_id" || -z "$session_id" ]]; then
  space_manifest="$("${FNO_AGENT_BIN:-fno-agent}" state path target-state --root "$repo_root" 2>/dev/null || true)"
  if [[ -n "$space_manifest" && "$space_manifest" != "$repo_root/.fno/target-state.md" && -f "$space_manifest" ]]; then
    read_manifest_fields "$space_manifest"
  fi
fi
# The hold registers at dispatch, before any receipt, under the checkout's
# local name; a reviewer worktree's event names the PR branch. Read the
# event's branch first, then the local name.
local_branch="$(run_git rev-parse --abbrev-ref HEAD 2>/dev/null || true)"
hold_json=""
for _hb in "$branch" "$local_branch"; do
  [[ -n "$_hb" && "$_hb" != "HEAD" ]] || continue
  hold_json="$("${FNO:-fno}" do pr review-hold metadata --branch "$_hb" \
    --repo "$repo_root" 2>/dev/null || true)"
  [[ -n "$(printf '%s' "$hold_json" | jq -r '.metadata.invocation_id // empty' 2>/dev/null)" ]] && break
done
invocation_id="$(printf '%s' "$hold_json" \
  | jq -r '.metadata.invocation_id // empty' 2>/dev/null || true)"
if [[ -z "$invocation_id" && -n "$harness_session_id" && "$harness_session_id" != "null" ]]; then
  invocation_sidecar="$("${FNO_AGENT_BIN:-fno-agent}" state path dir review-invocations --file "${harness_session_id}.json" 2>/dev/null || true)"
  [[ -n "$invocation_sidecar" ]] || invocation_sidecar="${FNO_HOME:-$HOME/.fno}/review-invocations/${harness_session_id}.json" # state-root: legacy fallback
  invocation_id="$(jq -r '.invocation_id // empty' "$invocation_sidecar" \
    2>/dev/null || true)"
fi
if [[ -z "$invocation_id" ]]; then
  invocation_id="UNJOINED"
fi
if [[ -n "$repo_root_target" ]]; then
  # The cross-repo arm's permission is the dispatch hold. The cwd proves
  # nothing about a foreign repo, so the only accepted evidence is a live
  # hold on review:branch:<target branch> at the target head, held by THIS
  # harness session - the row the review-hold hook takes when the review was
  # dispatched here. Without it a session that never reviewed the paired PR
  # could mint its coverage evidence from any checkout.
  if [[ -z "$harness_session_id" || "$harness_session_id" == "null" ]]; then
    echo "emit-attestation: cross-repo emit cannot resolve this session's id (no harness_session_id in the caller manifest); the hold join is unprovable, so no event emitted. Remedy: run the ordinary form from the paired worktree instead, one plain command, no --repo-root (an UNJOINED origin still counts for coverage)" >&2
    exit 1
  fi
  # The hold may register in EITHER repo's space: the sanctioned dispatch
  # rides this session's own checkout (the hook's process cwd), while a
  # chain-shaped dispatch or a docs-fork session registers from the TARGET
  # checkout, whose space the caller-scoped list never scans: the claim list
  # resolves to the cwd's repo space. Read both and let the filter below pick
  # the live row this session holds.
  claims_json="$("${FNO:-fno}" agent claim list --prefix review:branch: --json 2>/dev/null || true)"
  target_claims_json="$(cd "$repo_root_target" && "${FNO:-fno}" agent claim list --prefix review:branch: --json 2>/dev/null || true)"
  claims_json="$(printf '%s\n%s\n' "$claims_json" "$target_claims_json" \
    | jq -c -s 'add // []' 2>/dev/null || true)"
  held_claim="$(printf '%s' "$claims_json" | jq -c --arg holder "review-session:$harness_session_id" --arg key "review:branch:$branch" --arg local_key "review:branch:$local_branch" --arg head "$head_sha" '
    [ .[] | select(type == "object" and .holder == $holder and (.key == $key or .key == $local_key)
        and ((.expired // false) | not)
        and ((.metadata.head_sha // "") == $head)) ]
    | sort_by(.acquired_at // 0) | (.[-1] // empty)' 2>/dev/null || true)"
  if [[ -z "$held_claim" ]]; then
    echo "emit-attestation: no live review hold held by this session on branch ${branch} at head ${head_sha:0:8} of the target repo; a session that did not dispatch the review cannot record it. Dispatch the review aimed at the paired PR so the hold registers, then re-run this emit." >&2
    exit 1
  fi
  joined_id="$(printf '%s' "$held_claim" | jq -r '.metadata.invocation_id // empty' 2>/dev/null || true)"
  [[ -n "$joined_id" ]] && invocation_id="$joined_id"
fi
review_command="$(printf '%s' "$hold_json" | jq -r '.metadata.verb // "/code-review"' 2>/dev/null || echo /code-review)"  # verb-wording: allow (hold metadata key)
# jq reads EMPTY stdin as zero inputs: no output, exit 0, so the || default
# above never fires and an empty hold reads as an empty command. The explicit
# defaults below are what cover that (same for the metadata fields that
# follow, whose fallbacks ride the same empty-input shape).
[[ -n "$review_command" ]] || review_command="/code-review"

# The refusal mode terminal: same row shape as the unresolvable-base refusal
# below, emitted here because the hoisted block above already resolved the
# invocation id, the command, the head and the branch, and the refusal names no
# diff measurement. It closes the invocation's sent row, so an attempt that
# produced no verdict reads as attempted-and-refused, never as
# never-attempted. The exit stays 1: a refusal is a refusal even when it
# journaled, and the caller reports the row note, never a pass.
if [[ -n "$refuse_reason" ]]; then
  refusal_row_note="the refused review_invocation row could NOT be journaled (the event writer failed); the attempt is unrecorded"
  if "${FNO:-fno}" doctor event emit -t review_invocation -s daemon \
    -d "$(jq -cn \
      --arg invocation_id "$invocation_id" \
      --arg stage refused \
      --arg cmd "$review_command" \
      --arg reason "$refuse_reason" \
      --arg head_sha "$head_sha" \
      --arg branch "$branch" \
      '{invocation_id:$invocation_id,stage:$stage,verb:$cmd, # verb-wording: allow (review_invocation wire key)
         reason:$reason,head_sha:$head_sha,branch:$branch}')" \
    >/dev/null 2>&1; then
    refusal_row_note="a refused review_invocation row was emitted for invocation ${invocation_id} (reason ${refuse_reason})"
  fi
  echo "emit-attestation: refusal journaled: $refuse_reason; no attestation emitted (${refusal_row_note})" >&2
  exit 1
fi

# The diff under review, recorded with the event: its merge-base, its head, and
# the added+deleted line count across it. Without these a clean review and a
# review of NOTHING are byte-identical downstream: a session resolving its
# target from a checkout sitting on the base branch reads a zero-line diff,
# reports clean, and mints a pass no reader can distinguish from a real one.
# The base is the resolved base BRANCH above, not the upstream - a reviewer
# worktree tracks the PR branch itself, and diffing against that would read
# zero lines for every legitimate reviewer at the PR tip.
# Prefer the exact range Phase 0's own receipt recorded over re-deriving a
# merge-base here: on an incremental (second-round) scope the two can
# diverge - review_read.rs's scope() can start a later round at a prior
# attested head with a receipt, which this script's plain merge-base never
# knew about, so the row would record a wider range than the one actually
# served and hashed. Scoped to code-review, the one reviewer whose Phase 0
# mandates `fno do review read`: best-effort, and a missing or
# head-mismatched receipt (declare, peer, an older fno, a Phase 0 that
# never ran) falls through to the same merge-base computation as always.
reviewed_base_sha=""
if [[ "$reviewer" == "code-review" ]]; then
  receipt_out="$(cd "${repo_root_target:-.}" && "${FNO:-fno}" do review read --receipt 2>/dev/null || true)"
  receipt_head="$(printf '%s\n' "$receipt_out" | sed -n 's/^head_sha //p')"
  if [[ -n "$receipt_head" && "$receipt_head" == "$head_sha" ]]; then
    reviewed_base_sha="$(printf '%s\n' "$receipt_out" | sed -n 's/^base_sha //p')"
  fi
fi
if [[ -z "$reviewed_base_sha" ]]; then
  reviewed_base_sha="$(run_git merge-base HEAD "origin/${base}" 2>/dev/null || run_git merge-base HEAD "${base}" 2>/dev/null || true)"
fi
if [[ -z "$reviewed_base_sha" ]]; then
  # The other DIFF-MEASUREMENT refusal gets the same durable terminal as the
  # empty-diff one below: an attempt that cannot say what it read journals
  # stage=refused, so the sent row does not orphan. Pre-attempt refusals
  # (detached HEAD, usage errors) journal nothing by design - no review
  # attempt exists for them to terminate.
  # The receipt claims a journaled row only on the writer's own success: a
  # suppressed emit failure with an unconditional "row was emitted" tells the
  # operator a terminal exists while the attempt stays indistinguishable from
  # an unrecorded one. A failed journal is reported AS a failure, never hidden.
  refusal_row_note="the refused review_invocation row could NOT be journaled (the event writer failed); the attempt is unrecorded"
  if "${FNO:-fno}" doctor event emit -t review_invocation -s daemon \
    -d "$(jq -cn \
      --arg invocation_id "$invocation_id" \
      --arg stage refused \
      --arg cmd "$review_command" \
      --arg reason unresolvable_base \
      --arg head_sha "$head_sha" \
      --arg branch "$branch" \
      '{invocation_id:$invocation_id,stage:$stage,verb:$cmd, # verb-wording: allow (review_invocation wire key)
         reason:$reason,head_sha:$head_sha,branch:$branch}')" \
    >/dev/null 2>&1; then
    refusal_row_note="a refused review_invocation row was emitted for invocation ${invocation_id}"
  fi
  echo "emit-attestation: cannot resolve the base branch '${base}' to a merge-base; the diff under review is unmeasurable, so no attestation emitted (${refusal_row_note})" >&2
  exit 1
fi
reviewed_head_sha="$head_sha"
# Files, not lines, decide whether there is anything to read: numstat prints
# "-" for binary files and 0 for pure renames and empty files, so a LINES-only
# count reads a real binary-only diff as empty and refuses the one review that
# exists. The line count stays in the record (0 is an honest measurement of a
# binary diff); the refusal fires only when the diff changed no file at all.
reviewed_file_count="$(run_git diff --name-only "${reviewed_base_sha}..HEAD" 2>/dev/null | command grep -c . || true)"
reviewed_line_count="$(run_git diff --numstat "${reviewed_base_sha}..HEAD" 2>/dev/null | awk '{ add += $1; del += $2 } END { print add + del + 0 }')"
# The invocation's flags resolve BEFORE the empty-diff refusal, because the
# fix-verification carve-out below reads them: a refusal that fires first
# never learns the run was scoped (the shape: a worker that fixes a
# finding before its first classify leaves the raise row and the fix commit
# on one head, so the scoped verify has an empty diff and, without this read,
# nothing to attest).
review_flags="$(printf '%s' "$hold_json" | jq -c '.metadata.flags // []' 2>/dev/null || echo '[]')"
if ! jq -e 'type == "array" and all(.[]; type == "string")' <<<"$review_flags" >/dev/null 2>&1; then
  review_flags='[]'
fi
if (( reviewed_file_count == 0 )); then
  # The fix-verification carve-out: base == head with a raise AT this head and
  # a scoped --verify-fixes invocation is an in-place verification, not a
  # review of nothing. The finding was raised at this exact head and the fix
  # landed before any attested head (fix delta empty, no later head can ever
  # witness it), so the scoped verify re-read the finding's site here and its
  # disposition rides the classified pass - exactly the terminal form the
  # merge gate reads (disposition_gate: a fixed disposition carried by a
  # --verify-fixes invocation is terminal at the disposing round's own head).
  # The witness door answers the word `raised` (exit 0) only when the chain's
  # newest in-scope row raises at this head, so a contentless verify with
  # nothing to verify still refuses below. The word, not the exit code, is
  # the gate: a pre-raise-at-head binary ignores the flag, prints a round
  # number, and exits 0 - an exit-code check would fail open on staleness.
  # The door is called only for a scoped run: an unscoped empty diff refuses
  # on the flags alone and pays no witness read.
  if jq -e 'index("--verify-fixes")' <<<"$review_flags" >/dev/null 2>&1; then
    raise_witness="$("${FNO:-fno}" do pr review-hold round --branch "$branch" --head "$head_sha" \
      --repo "${repo_root_target:-$repo_root}" --raise-at-head 2>/dev/null || true)"
    if [[ "$raise_witness" == "raised" ]]; then
      echo "emit-attestation: empty diff accepted as an in-place fix-verification (a raise at head ${head_sha:0:8} on branch ${branch}); the disposition rides the classified verdict" >&2
    else
      refuse_empty_diff=1
    fi
  else
    refuse_empty_diff=1
  fi
  if [[ "${refuse_empty_diff:-}" == "1" ]]; then
  # The refusal is durable, not just stderr: one review_invocation row with
  # stage=refused closes the `sent` row this attempt opened, carrying the same
  # invocation_id and the measured zero. The script still exits 1 whatever
  # happens to the emit, and it attests nothing - a refusal never clears the
  # coverage gate; it names why the attempt produced no verdict. The receipt
  # claims the row only on the writer's success (same rule as the
  # unresolvable-base refusal above).
  refusal_row_note="the refused review_invocation row could NOT be journaled (the event writer failed); the attempt is unrecorded"
  if "${FNO:-fno}" doctor event emit -t review_invocation -s daemon \
    -d "$(jq -cn \
      --arg invocation_id "$invocation_id" \
      --arg stage refused \
      --arg cmd "$review_command" \
      --arg reason empty_diff \
      --arg head_sha "$head_sha" \
      --arg branch "$branch" \
      --arg reviewed_base_sha "$reviewed_base_sha" \
      --arg reviewed_head_sha "$reviewed_head_sha" \
      --argjson reviewed_file_count "$reviewed_file_count" \
      '{invocation_id:$invocation_id,stage:$stage,verb:$cmd, # verb-wording: allow (review_invocation wire key)
         reason:$reason,head_sha:$head_sha,branch:$branch,reviewed_base_sha:$reviewed_base_sha,reviewed_head_sha:$reviewed_head_sha,reviewed_file_count:$reviewed_file_count}')" \
    >/dev/null 2>&1; then
    refusal_row_note="a refused review_invocation row was emitted for invocation ${invocation_id}"
  fi
  echo "emit-attestation: the diff under review is empty (no changed files, base ${reviewed_base_sha} .. HEAD ${reviewed_head_sha} on branch ${branch})." >&2
  echo "A review with nothing to read is not a pass; ${refusal_row_note}." >&2
  if [[ "$branch" == "$base" ]]; then
    # The rewrite cannot produce the base name, so branch == base with an empty
    # diff is the canonical checkout sitting on the repo default: exactly the
    # shape, where the attestation would be lost for the real PR and in
    # scope for any PR whose headRefName is literally the base. Name it rather
    # than refusing here - work committed directly ON the default branch attests
    # honestly (the actor producer runs on main-based sessions), so only the
    # nothing-to-read case carries the default-branch warning.
    echo "You are on the repo default branch '${base}': an attestation recorded here" >&2
    echo "is lost for the real PR and in scope for any PR whose head is '${base}'. Run" >&2
    echo "from the PR's worktree." >&2
  fi
  echo "If you are reviewing a worktree from the canonical checkout, hand the review its" >&2
  echo "target explicitly: run from the worktree path, or pass the PR number to the review command." >&2
  exit 1
  fi
fi

# The actor reads (repo_root, session_id, harness), the hold, and the
# invocation id resolve ONCE in the hoisted shared block above, so the
# empty-diff refusal exit and the started row quote the same join id; see the
# comments there for why each read is what it is (the authorship-join and
# actorless-refusal rationale lives with the chokepoint that enforces it).
# What follows reads the metadata only the started row needs.
review_args_raw="$(printf '%s' "$hold_json" | jq -r '.metadata.args_raw // empty' 2>/dev/null || true)"
review_level="$(printf '%s' "$hold_json" | jq -r '.metadata.level // "unset"' 2>/dev/null || echo unset)"
review_level_source="$(printf '%s' "$hold_json" | jq -r '.metadata.level_source // "fallback"' 2>/dev/null || echo fallback)"
[[ -n "$review_command" ]] || review_command="/code-review"
[[ -n "$review_level" ]] || review_level="unset"
[[ -n "$review_level_source" ]] || review_level_source="fallback"
# A declared scope stamps the round it verifies: when the invocation carried
# --verify-fixes, the pass declares review_round so the counter reads the
# round it verified, not a fresh one (law: a scoped fix-verification is not a
# round). Fail closed: an unresolvable round stamps nothing and the pass
# counts as a fresh round, exactly as an undeclared pass always has.
review_round=""
if jq -e 'index("--verify-fixes")' <<<"$review_flags" >/dev/null 2>&1; then
  review_round="$("${FNO:-fno}" do pr review-hold round --branch "$branch" --head "$head_sha" \
    --repo "${repo_root_target:-$repo_root}" 2>/dev/null || true)"
else
  # An ordinary pass spends the next round; record it so the posted summary
  # names a round instead of "unscoped".
  review_round="$("${FNO:-fno}" do pr review-hold round --fresh --branch "$branch" --head "$head_sha" \
    --repo "${repo_root_target:-$repo_root}" 2>/dev/null || true)"
fi
[[ "$review_round" =~ ^[0-9]+$ ]] || review_round=""
# A bare or diff-sized run leaves the hold without a level; resolve the one the
# lane sized from the diff so the attestation never says "unset".
if [[ "$review_level" == "unset" ]]; then
  sized_level="$("${FNO:-fno}" do review resolve-level 2>/dev/null | jq -r '.level // empty' 2>/dev/null || true)"
  [[ -n "$sized_level" ]] && review_level="$sized_level"
fi
review_model_family=""
if [[ -n "$session_id" ]]; then
  attest_sidecar="$("${FNO_AGENT_BIN:-fno-agent}" state path dir attest --file "${session_id}.json" 2>/dev/null || true)"
  [[ -n "$attest_sidecar" ]] || attest_sidecar="${FNO_HOME:-$HOME/.fno}/attest/${session_id}.json" # state-root: legacy fallback
  review_model_family="$(jq -r '.model_family // .model // empty' \
    "$attest_sidecar" 2>/dev/null || true)"
fi
if [[ "$review_model_family" == "unobserved" ]]; then
  review_model_family=""
fi
# Both reads answer from the state layout table via the `dir` door; on a
# door refusal (no binary, or an fno-agent predating the door) the legacy
# spelling answers, the path every pre-door binary wrote and read.
count_dir="$("${FNO_AGENT_BIN:-fno-agent}" state path dir review-invocations --file "${invocation_id}.subagents" 2>/dev/null || true)"
[[ -n "$count_dir" ]] || count_dir="${FNO_HOME:-$HOME/.fno}/review-invocations/${invocation_id}.subagents" # state-root: legacy fallback
subagent_count=0
if [[ -d "$count_dir" ]]; then
  for marker in "$count_dir"/*; do
    [[ -f "$marker" ]] || continue
    subagent_count=$((subagent_count + 1))
  done
fi
[[ "$subagent_count" =~ ^[0-9]+$ ]] || subagent_count=0
review_event_data="$(jq -cn \
  --arg invocation_id "$invocation_id" \
  --arg stage started \
  --arg cmd "$review_command" \
  --arg args_raw "$review_args_raw" \
  --arg level "$review_level" \
  --arg level_source "$review_level_source" \
  --argjson flags "$review_flags" \
  --arg transport skill_tool \
  --arg initiator self \
  --arg target_session_id "$session_id" \
  --arg head_sha "$head_sha" \
  --arg branch "$branch" \
  --arg model_family "$review_model_family" \
  --arg execution_context "$execution_context" \
  --arg output_contract "$output_contract" \
  --argjson subagent_count "$subagent_count" \
  '{invocation_id:$invocation_id,stage:$stage,verb:$cmd, # verb-wording: allow (review_invocation wire key)
     args_raw:$args_raw,level:$level,level_source:$level_source,flags:$flags,transport:$transport,initiator:$initiator,target_session_id:$target_session_id,head_sha:$head_sha,branch:$branch,execution_context:$execution_context,output_contract:$output_contract,subagent_count:$subagent_count} | if $model_family == "" then . else .model_family=$model_family end' \
  2>/dev/null || true)"
# The started row emits ONLY past every refusal point (the findings-file
# checks below are the last of them): a refused run writes zero events, and
# a started row with no attestation row is the lost-review marker, so a
# refusal must not manufacture one. The emit itself sits after those checks.

# The emitter does NOT claim a model. The routed-model env names the model the
# session ASKED for, which can differ from the one that answered; the emit
# chokepoint (fno doctor event emit) stamps data.model from the session's own
# transcript instead. provider stays an honest environment fact here: the
# endpoint host the session was pointed at.
provider=""
if [[ -n "${ANTHROPIC_BASE_URL:-}" ]]; then
  provider="${ANTHROPIC_BASE_URL#*://}"   # strip scheme
  provider="${provider%%/*}"              # host only, no path
  provider="${provider##*@}"              # drop userinfo: a key in the URL must not land in the log
fi

# The harness session of the EMITTING PROCESS (attester_session_id) is NOT read
# here. A script-side read of its own env is one `VAR=<other-session>` assignment
# away from writing the attestation under any session id, refreshing that
# session's stale verdict onto a head it never saw. `fno doctor event emit`
# stamps the attester itself from resolve_attester_identity(), which corroborates
# the env value against the process ancestry and refuses the override shape, and
# it stamps attester_witness (process | env_only) saying whether the ancestry
# corroborated. This script therefore passes no attester of its own; a supplied
# one that disagrees with the resolved identity is refused by the emit
# chokepoint, never silently dropped.

# Build the data object with jq so a reviewer/verdict value can never break the
# JSON (codex peer review P2). fno doctor event emit then validates envelope + required
# fields + the verdict enum before writing.
# A findings file, when given, contributes its record through the SAME jq
# build: only the six event-schema keys project across, nulls dropped, so a
# classify output can never smuggle an unregistered field onto a trust-core
# event and the no-file path stays byte-identical to today.
findings_json="null"
if [[ -n "$findings_file" ]]; then
  if [[ ! -f "$findings_file" ]]; then
    echo "emit-attestation: findings file not found: $findings_file; no event emitted" >&2
    exit 2
  fi
  # A fresh round skips the lane's own carry-forward read (fresh.md's own
  # design, to stay uncontaminated: the reviewer sees no history). The
  # builder marks a repeat AFTER the fact instead: this session's one
  # finding-key history read, best-effort - a failing or unrecognized call
  # leaves an empty file, which classifies with zero repeats, same as
  # before this existed. Scoped to --fresh: the regular lane's own
  # carry-forward intentionally keeps counting an unresolved finding every
  # round until it is fixed or declined, and this must not exempt it.
  classify_args=(--findings-file "$findings_file" --emit-record)
  repeat_keys_file=""
  if [[ "$reviewer_context" == "fresh" ]]; then
    repeat_keys_file="$(mktemp)"
    "${FNO:-fno}" do review prior-findings --branch "$branch" --head "$head_sha" \
      >"$repeat_keys_file" 2>/dev/null || true
    classify_args+=(--repeat-keys-file "$repeat_keys_file")
  fi
  if ! classify_out="$("${FNO:-fno}" do review classify "${classify_args[@]}")"; then
    [[ -n "$repeat_keys_file" ]] && rm -f "$repeat_keys_file"
    echo "emit-attestation: classify refused the findings file $findings_file; no event emitted" >&2
    exit 2
  fi
  [[ -n "$repeat_keys_file" ]] && rm -f "$repeat_keys_file"
  if ! findings_json="$(jq -c '
    {findings_blocking, findings_nonblocking, findings, findings_truncated, review_round, dispositions}
    | with_entries(select(.value != null))
  ' <<<"$classify_out" 2>/dev/null)"; then
    echo "emit-attestation: classify produced no parsable record for $findings_file; no event emitted" >&2
    exit 2
  fi
  # ONE WRITER: the verdict is the one the classifier measured from the
  # record this script already built; the verdict typed on argv is ignored
  # on this path, so a row can never read milder than the classified
  # findings. The rule is the hook's (hooks/code-review-attest.sh):
  # prose_unparseable is fail whatever the count classifies to, and an
  # unreadable count is not zero findings.
  blocking="$(printf '%s' "$classify_out" | jq -r '.findings_blocking // ""' 2>/dev/null || true)"
  if [[ "$output_contract" == "prose_unparseable" || "$blocking" != "0" ]]; then
    verdict="fail"
  else
    verdict="pass"
  fi
fi
if [[ -n "$review_event_data" ]]; then
  "${FNO:-fno}" doctor event emit -t review_invocation -s daemon -d "$review_event_data" >/dev/null 2>&1 || true
fi
# One emit for both paths: the typed-verdict run (declare, hand runs) and
# the classified run read the same jq object, so rows of one shape come
# from one writer through the one chokepoint.
data="$(jq -cn --arg reviewer "$reviewer" --arg head_sha "$head_sha" --arg verdict "$verdict" \
  --arg session_id "$session_id" \
  --arg provider "$provider" \
  --arg reviewer_context "$reviewer_context" \
  --arg stamp_provenance "$stamp_provenance" \
  --arg execution_context "$execution_context" \
  --arg output_contract "$output_contract" \
  --arg invocation_id "$invocation_id" \
  --arg branch "$branch" \
  --arg reviewed_base_sha "$reviewed_base_sha" \
  --arg reviewed_head_sha "$reviewed_head_sha" \
  --argjson reviewed_line_count "$reviewed_line_count" \
  --argjson reviewed_file_count "$reviewed_file_count" \
  --argjson findings "$findings_json" \
  --arg review_round "$review_round" \
  --arg level "$review_level" \
  --argjson review_flags "$review_flags" \
  '{reviewer:$reviewer,head_sha:$head_sha,verdict:$verdict,session_id:$session_id,provider:$provider,reviewer_context:$reviewer_context,stamp_provenance:$stamp_provenance,execution_context:$execution_context,output_contract:$output_contract,invocation_id:$invocation_id,branch:$branch,reviewed_base_sha:$reviewed_base_sha,reviewed_head_sha:$reviewed_head_sha,reviewed_line_count:$reviewed_line_count,reviewed_file_count:$reviewed_file_count} + $findings + (if $review_round == "" then {} else {review_round: ($review_round | tonumber)} end) + (if $level == "" or $level == "unset" then {} else {level: $level} end) + (if ($review_flags | index("--verify-fixes")) then {verify_fixes: true} else {} end)')"
# FNO overrides the binary (defaults to the native front); tests point it at a built front,
# which is on PATH in the uv test env where the mux is not installed.
"${FNO:-fno}" doctor event emit -t review_attestation -s target -d "$data"

# The per-round disposition comment (the law's human-visible half): when the
# findings file carried dispositions, the writer posts ONE machine-parseable
# `fno-review-round` comment indexing each finding's outcome - fixed at sha,
# declined with a reason, or no disposition. Best-effort and quiet: the
# attestation is the gate evidence, the comment is its index, and a failed
# post must never fail an emit. The subcommand is idempotent at (pr, head)
# and posts nothing on a findings-free round, so this call site adds no
# second copy of either rule.
if [[ -n "$findings_file" ]] && jq -e '((.dispositions // []) | length) > 0' \
    <<<"$findings_json" >/dev/null 2>&1; then
  # The subcommand resolves the repo and PR from its cwd, so a --repo-root
  # emit for a paired PR runs it from that checkout; the findings path is
  # made absolute first because the cd changes what a relative one means.
  post_findings="$findings_file"
  [[ "$post_findings" == /* ]] || post_findings="$PWD/$post_findings"
  (
    [[ -z "$repo_root_target" ]] || cd "$repo_root_target" || exit 0
    FNO_REVIEW_ROUND="$review_round" \
    "${FNO:-fno}" do review post-dispositions --findings-file "$post_findings" \
      --head "$head_sha" --reviewer "$reviewer" >/dev/null 2>&1
  ) || true
fi

# The review has landed a verdict for this head, so the hold that said one was
# RUNNING has nothing left to protect. Released HERE, at the positive completion
# marker, so the release and the proof of completion are one event and cannot
# drift: a release wired to a separate "the tool returned" signal fires while
# the review is still writing fixes, which is the whole defect.
#
# NO --holder. The hold is a lane lock, not an ownership assertion, and this
# script cannot reconstruct the acquiring holder: the hook names the HARNESS
# session, while `session_id` here is grepped out of target-state.md and falls
# back to "unknown". `release_claim` no-ops SILENTLY on a mismatch, so passing
# one wedged the branch's merge lane for the full TTL under a receipt that said
# "released".
#
# Both branch spellings, because they can differ. `branch` above is the PR
# branch `--print-branch` names for a reviewer worktree, while the hook keys on
# the local `rev-parse --abbrev-ref HEAD`. Releasing one name leaves the other held.
# The ambient spelling joins only on a same-repo emit: a cross-repo emit must
# not release a live hold on the caller's own branch from an unrelated review.
#
# Best-effort. A release failure leaves a hold that ages out on its TTL with a
# receipt, and an attestation must never fail because a lockfile survived.
release_branches=("${branch:-}")
if [[ -z "$repo_root_target" ]]; then
  release_branches+=("$(git rev-parse --abbrev-ref HEAD 2>/dev/null || true)")
fi
for _b in "${release_branches[@]}"; do
  [[ -n "$_b" && "$_b" != "HEAD" ]] || continue
  # Releasing the same name twice costs one no-op and says "no hold" the second
  # time, which is cheaper than a dedup nobody reads. The target-scoped second
  # attempt mirrors the join read: a hold registered from the TARGET checkout
  # lives in the target repo's space, which the caller-cwd release never
  # reaches, and a hold left live reads as "review in flight" until its TTL.
  "${FNO:-fno}" do pr review-hold release --branch "$_b" >/dev/null 2>&1 || true
  if [[ -n "$repo_root_target" ]]; then
    (cd "$repo_root_target" && "${FNO:-fno}" do pr review-hold release --branch "$_b" >/dev/null 2>&1) || true
  fi
done

# The one receipt: the verdict shown is the measured one on the classified
# path, the typed one when no findings file was given. The review level is
# composed from fields the row already carries, so the receipt names the
# round's independence in one word without a new payload field: peer for a
# cross-model peer verdict, fresh for a fresh-context reviewer round, self
# for everything else (the inline lane and declare self-cert both included).
# The variable is review_level_word, NOT review_level: that name carries the
# invocation's effort level (:333) and feeds the event payload above.
review_level_word="self"
if [[ "$reviewer" == "peer" ]]; then
  review_level_word="peer"
elif [[ "$reviewer_context" == "fresh" ]]; then
  review_level_word="fresh"
fi
echo "review_attestation emitted: reviewer=$reviewer head_sha=${head_sha:0:8} branch=${branch:-detached} verdict=$verdict run=${session_id:-none} harness=<stamped-at-emit> attester=<stamped-at-emit> model=<stamped-at-emit> provider=${provider:-unset} reviewer_context=$reviewer_context stamp_provenance=$stamp_provenance review_level=$review_level_word lines=$reviewed_line_count files=$reviewed_file_count target_repo_root=${repo_root_target:-inline}" >&2
