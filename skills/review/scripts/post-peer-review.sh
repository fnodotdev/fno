#!/usr/bin/env bash
# post-peer-review.sh - Post a harness peer's review to a PR under a DISTINCT
# machine identity so it satisfies the login-based loop-check gate.
#
# The trust invariant this preserves: a peer verdict is (1) a different model
# than the author, (2) an immutable posted PR review, (3) able to BLOCK. On a
# private repo this script posts the provider's output VERBATIM as the review
# body. On any other repo, a failed visibility read included, it posts only the
# lines about code this PR changed, and a count of the places in older code.
# The rest stays in --body-file and prints on stderr. It posts each P1 as
# an inline comment carrying the exact blocking-badge markup loop-check's
# `blocking_severity` recognizes - so the loop can never silently flip a
# request-changes into an approve.
#
# It FAILS LOUD (non-zero + gh stderr) on any posting failure: the gate then
# stays UNMET with a stated reason rather than silently wedging (AC6-FR). It is
# idempotent per PR-head-per-identity: a marker comment guards against a second
# loop-check fire double-posting the same review (Concurrency invariant).
#
# Usage:
#   post-peer-review.sh --pr N --provider codex --token-env GH_PEER_TOKEN \
#       --body-file /path/to/review.txt [--p1 "path:line:message"]...
#   post-peer-review.sh --selfcheck   # offline invariants, no gh calls
#
# The identity is whichever account $token-env's PAT authenticates as; its
# login must be in config.review.peer_identity (the gate's expected login).
set -euo pipefail

# The exact P1 blocking-badge markup loop-check matches (loopcheck.rs
# blocking_severity: `body.contains("![P1 Badge]") || body.contains("badge/P1-")`).
# Keep this byte-identical to that matcher or a posted P1 is advisory, not
# blocking.
readonly P1_BADGE='![P1 Badge](https://img.shields.io/badge/P1-orange?style=flat)'

die() { echo "post-peer-review: $*" >&2; exit 1; }

selfcheck() {
  # Offline invariants (the runnable check): the badge string must contain the
  # substrings loop-check keys on, and the marker format must be stable.
  [[ "$P1_BADGE" == *"![P1 Badge]"* ]] || die "selfcheck: badge missing '![P1 Badge]' marker"
  [[ "$P1_BADGE" == *"badge/P1-"* ]]   || die "selfcheck: badge missing 'badge/P1-' url form"
  local m; m="$(head_marker codex deadbeef)"
  [[ "$m" == "<!-- fno-peer:codex:deadbeef -->" ]] || die "selfcheck: marker format drift ($m)"
  echo "selfcheck ok"
}

# A hidden marker embedded in the review body so a re-fire can detect an
# already-posted review for this exact (provider, head_sha) and skip it.
head_marker() { printf '<!-- fno-peer:%s:%s -->' "$1" "$2"; }

# True only when GitHub names the repo private. A failed read is not private.
repo_is_private() {
  [[ "$(GH_TOKEN="$1" gh api "repos/{owner}/{repo}" --jq .private 2>/dev/null)" == "true" ]]
}

# split_by_age <body-file> <base> <work-dir> [p1...]: tag every `path:line` the
# review cites through classify-provenance.sh, the same tag the review lane
# uses. Writes shown.txt (body lines whose every cited place is new),
# held.txt (body lines that cite older code or no place at all), p1s.txt (the
# new P1s) and older (how many places in older code the review cites).
split_by_age() {
  local body="$1" base="$2" work="$3"; shift 3
  local here p1 path rest
  here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  : > "$work/p1_in.txt"
  for p1 in "$@"; do
    [[ -n "$p1" ]] || continue
    path="${p1%%:*}"; rest="${p1#*:}"
    # An abbreviated path is in no diff, so it reads as older and a blocking
    # P1 is lost. Refuse it.
    [[ "${rest%%:*}" =~ ^[0-9]+$ ]] && git cat-file -e "HEAD:$path" 2>/dev/null \
      || die "--p1 '$path' names no line of a file at the PR head; pass the full path (gate stays unmet)"
    printf '%s\n' "${p1//$'\n'/ }" >> "$work/p1_in.txt"
  done
  # One {src, n, file, line} per cited place; src says which input it came from.
  {
    grep -noE '[[:alnum:]_./@+-]+:[0-9]+' "$body" | sed 's/^/body:/' || true
    grep -noE '^[^:]+:[0-9]+' "$work/p1_in.txt" | sed 's/^/p1:/' || true
  } | jq -Rn '[inputs | capture("^(?<src>body|p1):(?<n>[0-9]+):(?<file>.+):(?<line>[0-9]+)$")
        | .n |= tonumber | .line |= tonumber | .file |= ltrimstr("./")]' > "$work/refs.json"
  bash "$here/classify-provenance.sh" "$work/refs.json" "$work/tagged.json" "$base" >/dev/null \
    || die "cannot tell new findings from older ones (gate stays unmet)"
  local src
  for src in body p1; do
    jq -r --arg src "$src" '[.[] | select(.src == $src)] | group_by(.n)[]
        | select(all(.[]; .pre_existing == false)) | .[0].n' "$work/tagged.json" > "$work/$src.keep"
  done
  # FILENAME, not NR == FNR: an empty keep file must not make awk read the
  # body as the list, or a review with nothing to show prints nothing held.
  awk 'FILENAME == ARGV[1] { keep[$1] = 1; next } (FNR in keep)' "$work/body.keep" "$body" > "$work/shown.txt"
  awk 'FILENAME == ARGV[1] { keep[$1] = 1; next } !(FNR in keep)' "$work/body.keep" "$body" > "$work/held.txt"
  awk 'FILENAME == ARGV[1] { keep[$1] = 1; next } (FNR in keep)' "$work/p1.keep" "$work/p1_in.txt" > "$work/p1s.txt"
  jq -r '.[] | select(.pre_existing != false) | "\(.file)\t\(.line)"' "$work/tagged.json" | sort -u \
    | while IFS=$'\t' read -r path rest; do
        git cat-file -e "HEAD:$path" 2>/dev/null && echo "$path:$rest"
      done | grep -c . > "$work/older" || true
}

main() {
  local pr="" provider="" token_env="" body_file="" ; local -a p1s=()
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --selfcheck) selfcheck; exit 0 ;;
      --pr) pr="$2"; shift 2 ;;
      --provider) provider="$2"; shift 2 ;;
      --token-env) token_env="$2"; shift 2 ;;
      --body-file) body_file="$2"; shift 2 ;;
      --p1) p1s+=("$2"); shift 2 ;;
      *) die "unknown arg: $1" ;;
    esac
  done

  [[ -n "$pr" ]]        || die "missing --pr"
  [[ -n "$provider" ]]  || die "missing --provider"
  [[ -n "$token_env" ]] || die "missing --token-env"
  [[ -n "$body_file" && -s "$body_file" ]] || die "missing/empty --body-file (peer produced no review - gate stays unmet)"

  local tok="${!token_env:-}"
  [[ -n "$tok" ]] || die "\$$token_env is empty - no PAT for the peer identity; set it and re-run (gate stays unmet)"

  # Resolve the current head sha so the marker + inline commit_id pin to HEAD.
  local info head_sha
  info="$(GH_TOKEN="$tok" fno "do" pr info "$pr")" && head_sha="$(jq -er .head_sha <<<"$info")" \
    || die "fno do pr info failed for PR #$pr (gate stays unmet)"
  local marker; marker="$(head_marker "$provider" "$head_sha")"

  # Anti-gaming (codex P1 on #205): the peer MUST post under an account distinct
  # from the PR author, or a misconfigured peer_identity == author would self-
  # certify the gate. Verify the token's own login is not the PR author. Fail
  # CLOSED if either read fails (never post under an unverifiable identity).
  local my_login pr_author
  my_login="$(GH_TOKEN="$tok" gh api user -q .login 2>/dev/null)" \
    || die "cannot resolve the peer identity from \$$token_env (gh api user failed); a peer must post under a verifiable distinct account"
  pr_author="$(GH_TOKEN="$tok" gh api "repos/{owner}/{repo}/pulls/$pr" -q .user.login 2>/dev/null)" \
    || die "REST PR-author read failed for PR #$pr (gate stays unmet)"
  # GitHub logins are case-insensitive: normalize both before comparing so a
  # cased alias (Fno-Peer-Bot vs fno-peer-bot) can't sneak a self-review past
  # the anti-gaming check (codex P2 on #205). tr for Bash 3.2 (no ${v,,}).
  local my_lc author_lc
  my_lc="$(printf '%s' "$my_login" | tr '[:upper:]' '[:lower:]')"
  author_lc="$(printf '%s' "$pr_author" | tr '[:upper:]' '[:lower:]')"
  [[ -n "$my_login" && "$my_lc" != "$author_lc" ]] \
    || die "peer identity '$my_login' IS the PR author - a peer must post under a DISTINCT machine account (a self-review cannot gate)"

  # Idempotency: skip if a review with this exact marker already exists. The
  # marker is written LAST (after every required post below), so its presence
  # means the whole post succeeded - a partial failure leaves no marker and the
  # next run re-posts everything (codex P1 on #205).
  if GH_TOKEN="$tok" gh api "repos/{owner}/{repo}/pulls/$pr/reviews" --paginate \
        -q '.[].body' 2>/dev/null | grep -qF "$marker"; then
    echo "post-peer-review: $provider review already posted for $head_sha (skip)"
    return 0
  fi

  # What the post says. A private repo gets the review verbatim.
  # The trap runs after main returns, so its path is not a local.
  WORK="$(mktemp -d)"; trap 'rm -rf "$WORK"' EXIT
  local work="$WORK"
  if repo_is_private "$tok"; then
    cp "$body_file" "$work/body.txt"
  else
    local base older
    base="origin/$(jq -r '.base_ref // empty' <<<"$info")"
    [[ "$(git rev-parse HEAD 2>/dev/null)" == "$head_sha" ]] \
      || die "this checkout is not at the PR head $head_sha, so the age of a finding has no proof (gate stays unmet)"
    git rev-parse -q --verify "$base^{commit}" >/dev/null 2>&1 \
      || die "base $base does not resolve, so the age of a finding has no proof (gate stays unmet)"
    split_by_age "$body_file" "$base" "$work" ${p1s[@]+"${p1s[@]}"}
    p1s=()
    local kept
    while IFS= read -r kept; do p1s+=("$kept"); done < "$work/p1s.txt"
    older="$(cat "$work/older")"
    {
      echo "Peer review by $provider at ${head_sha:0:8}. Only the lines about code this PR changed are shown."
      [[ ! -s "$work/shown.txt" ]] || { echo; cat "$work/shown.txt"; }
      case "$older" in
        0) ;;
        1) printf '\n1 older finding is held privately.\n' ;;
        *) printf '\n%s older findings are held privately.\n' "$older" ;;
      esac
    } > "$work/body.txt"
    if [[ -s "$work/held.txt" ]]; then
      echo "post-peer-review: these lines stay off the PR. File each older finding as a backlog node:" >&2
      cat "$work/held.txt" >&2
    fi
  fi

  # Post each P1 as an inline blocking comment carrying the badge markup FIRST,
  # BEFORE the marker-bearing body, so a failed P1 post can never be masked by a
  # marker (which would clear the gate with no blocking finding). Guard the
  # empty case explicitly: `"${p1s[@]:-}"` trips set -u on an empty array in
  # Bash 3.2 (macOS ships it) - gemini MEDIUM on #205.
  local f
  if [[ ${#p1s[@]} -gt 0 ]]; then
   for f in "${p1s[@]}"; do
    [[ -n "$f" ]] || continue
    local path line msg
    path="${f%%:*}"; local rest="${f#*:}"; line="${rest%%:*}"; msg="${rest#*:}"
    [[ -n "$path" && "$line" =~ ^[0-9]+$ ]] || die "malformed --p1 '$f' (want path:line:message)"
    GH_TOKEN="$tok" gh api "repos/{owner}/{repo}/pulls/$pr/comments" \
      -f body="$P1_BADGE"$'\n\n'"$msg" \
      -f commit_id="$head_sha" \
      -f path="$path" \
      -F line="$line" \
      -f side=RIGHT >/dev/null \
      || die "gh api inline comment failed ($path:$line) for PR #$pr (gate stays unmet)"
   done
  fi

  # Post the body as a COMMENTED review under the peer identity LAST,
  # carrying the idempotency marker - only reached once all P1s above succeeded.
  printf '\n\n%s\n' "$marker" >> "$work/body.txt"
  GH_TOKEN="$tok" gh pr review "$pr" --comment --body-file "$work/body.txt" \
    || die "gh pr review (body) failed for PR #$pr (gate stays unmet)"

  echo "post-peer-review: posted $provider review as gate identity ($my_login, ${#p1s[@]} P1 inline)"
}

main "$@"
