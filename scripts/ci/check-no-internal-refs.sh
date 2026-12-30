#!/usr/bin/env bash
# check-no-internal-refs.sh - CI gate that blocks four leak classes from
# landing in this repo:
#   internal-path    "internal/" vault-path literals (file-allowlisted below)
#   node-id          internal backlog node IDs (x-XXXX / ab-XXXXXXXX) - the
#                    standing "no internal node IDs in public docs" rule;
#                    exempt by TOKEN (documented format examples), never by file
#   competitor-name  a rival product's name anywhere in the tree (repo-wide,
#                    code included). The term list is base64-encoded below so
#                    this gate does not itself publish the names it guards.
# Both prose classes share the same scanned scope and the same fail-loud
# file-list capture. The competitor-name class scans every tracked file
# instead; see its block below. This script covers checked-in content.
#
# "internal/" is the symlink to the maintainers' Obsidian vault. It exists
# only when Obsidian is enabled (config.obsidian.enabled); for an OSS install
# the path does not resolve. So a bare "internal/..." reference in user-facing
# content is either a dead pointer to a non-shipped vault file, or a path
# presented as universal that is actually vault-gated. Neither belongs in
# shipped content an OSS reader consumes.
#
# Run: bash scripts/ci/check-no-internal-refs.sh
# Exits 0 when clean; exits 1 with a report when violations are detected.
#
# Scope (what is scanned)
# -----------------------
#   Two scopes, because the four classes do not share one:
#
#   prose scope: docs/, mintlify/, agents/, commands/, and the top-level AGENTS.md /
#   README.md / CLAUDE.md / GEMINI.md - the user-facing prose surfaces.
#   Both prose classes (internal-path, node-id) scan here.
#
#   code scope: cli/src/, crates/, hooks/, scripts/, skills/ - the node-id
#   class ALSO scans here (AGENTS.md principle 6 bars
#   ticket/PR/node IDs from code comments too, and the prose scope alone
#   never saw one). The internal-path class stays prose-only: the code tree
#   legitimately references "internal/" (the Obsidian-gated resolver in
#   cli/src/fno/paths.py, the worktree symlink infra in scripts/setup/,
#   design-doc breadcrumbs in docstrings).
#
# Out of scope (NOT scanned)
# --------------------------
#   Within the code scope, TEST paths are exempt from the node-id
#   scan: a node id inside a test fixture string is data, not a
#   shipped breadcrumb (the same convention cli/tests/ and tests/ already
#   had by omission). A test path is one containing /tests/ or /test/, or a
#   basename starting test_, named exactly tests.rs (the Rust `mod tests`
#   submodule-file convention), or ending _tests.rs or _test.py.
#   Also never scanned: tests/, cli/tests/, .claude/.
#
# Allowlist (scanned-but-exempt)
# ------------------------------
#   A handful of docs legitimately DOCUMENT the Obsidian-gated vault layout -
#   the "internal/" token is the documented subject (post-merge inbox_path,
#   cross-project inbox layout, triage default, reading-shipped-plans, the
#   _VAULT_TOPLEVEL_DIRS snippet), not a
#   leak. Add a doc here only when "internal/" is genuinely what it documents.

set -euo pipefail

REPO_ROOT=""
if git_root=$(git rev-parse --show-toplevel 2>/dev/null); then
    REPO_ROOT="$git_root"
fi
if [[ -z "$REPO_ROOT" ]]; then
    SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
fi
cd "$REPO_ROOT"

# Docs that legitimately document the Obsidian-gated vault layout.
ALLOWLIST=(
    "docs/architecture/auto-post-merge-ritual.md"
    "docs/guides/reading-shipped-plans.md"
    "docs/path-config.md"
    "docs/state-root-inventory.md"
    "docs/system-architecture.md"
    "docs/triage.md"
)

is_allowlisted() {
    local f="$1" a
    for a in "${ALLOWLIST[@]}"; do
        [[ "$f" == "$a" ]] && return 0
    done
    return 1
}

# node-id leak pattern (applied to ALL in-scope files).
NODE_ID_RE='\b(x-[0-9a-f]{4}|ab-[0-9a-f]{8})\b'
# A repo that mints sequential ids leaks x-<digits> too. CI has no user
# config, so it keeps the hex pattern.
if [[ "$(fno config get backlog.id_mode 2>/dev/null </dev/null)" == "sequential" ]]; then
    NODE_ID_RE='\b(x-[0-9a-f]{4}|x-[0-9]{1,7}|ab-[0-9a-f]{8})\b'
fi

# Synthetic example tokens that legitimately appear in format / command
# examples. Literal tokens only, all obviously non-real; exempt by TOKEN so a
# doc that shows an example ID never gains a blanket pass for a real leak
# (per the node-id scan's by-token, not by-file, contract).
NODE_ID_ALLOWLIST=(
    "ab-1a2b3c4d"   # slug-derivation example (ab-1a2b3c4d -> dashless-spawn)
    "ab-1234abcd"   # generic command / argument placeholder
    # Repeated-letter placeholders for examples needing several distinct nodes
    # (a symmetric edge takes two, a precedence chain three). Non-real by
    # construction: a minted id is random hex, never one letter repeated.
    "x-aaaa"
    "x-bbbb"
    "x-cccc"
    # The rest of the repeated-hex pool, plus its ab- twins. Same contract: a
    # minted id is random hex, never one hex digit repeated, so these are
    # provably synthetic. They back the format examples and fixture literals
    # that live in non-test paths (worker-name grammar examples, plan-file
    # name shapes, team-scope examples). Add one only if it is obviously
    # non-real by the same argument.
    "x-dddd"
    "x-eeee"
    "x-ffff"
    # The dash-less twins of the repeated-letter pool, for examples of the
    # compact shape the grammar accepts. Same contract: provably synthetic.
    "xbbbb"
    "xaaaa"
    "x-0000"
    "x-1111"
    "x-2222"
    "x-3333"
    "x-4444"
    "x-5555"
    "x-6666"
    "x-7777"
    "x-8888"
    "x-9999"
    "ab-aaaaaaaa"
    "ab-bbbbbbbb"
    "ab-cccccccc"
    "ab-dddddddd"
    "ab-eeeeeeee"
    "ab-ffffffff"
    "ab-00000000"
    "ab-11111111"
    "ab-22222222"
    "ab-33333333"
    "ab-44444444"
    "ab-55555555"
    "ab-66666666"
    "ab-77777777"
    "ab-88888888"
    "ab-99999999"
    # The question-id twin, same contract: a minted id is random hex, never
    # one hex digit repeated. Backs the question-page name examples.
    "q-aaaaaaaa"
)

# Echo the line with every allowlisted token removed. A line carrying ONLY
# example tokens then no longer matches NODE_ID_RE (not a violation); a real ID
# on the same line still trips.
strip_node_allowlist() {
    local line="$1" tok
    for tok in "${NODE_ID_ALLOWLIST[@]}"; do
        line="${line//$tok/}"
    done
    printf '%s' "$line"
}

VIOLATIONS=0
REPORT=""

# Capture the file lists first so a git failure (not a repo, git unavailable)
# is a loud error, not a vacuous "no violations" pass: the `done < <(git ...)`
# process-substitution form hides git's exit status from `set -e`. (review #503, gemini)
if ! git ls-files -- 'docs/' 'mintlify/' 'agents/' 'commands/' 'AGENTS.md' 'README.md' 'CLAUDE.md' 'GEMINI.md' >/dev/null; then
    echo "check-no-internal-refs: 'git ls-files' failed (not a git repo or git unavailable)" >&2
    exit 1
fi
if ! git ls-files -- 'cli/src/' 'crates/' 'hooks/' 'scripts/' 'skills/' >/dev/null; then
    echo "check-no-internal-refs: 'git ls-files' failed (not a git repo or git unavailable)" >&2
    exit 1
fi

# Test paths inside the code scope are exempt from the node-id
# scan: a node id inside a test fixture string is data, not a breadcrumb (the
# same convention cli/tests/ and tests/ already had by omission).
is_test_path() {
    local f="$1" base="${1##*/}"
    case "$f" in
        */tests/*|*/test/*) return 0 ;;
    esac
    case "$base" in
        test_*|tests.rs|*_tests.rs|*_test.py) return 0 ;;
    esac
    return 1
}

# PCRE supplies portable word boundaries for Git's search on macOS.
NODE_PATTERN='(x-[0-9a-f]{4}|ab-[0-9a-f]{8})'
if [[ "$NODE_ID_RE" == *'x-[0-9]{1,7}'* ]]; then
    NODE_PATTERN='(x-[0-9a-f]{4}|x-[0-9]{1,7}|ab-[0-9a-f]{8})'
fi
NODE_BOUNDARY_RE="(^|[^0-9A-Za-z_])${NODE_PATTERN}([^0-9A-Za-z_]|$)"
NODE_PCRE="\\b(?:${NODE_PATTERN})\\b"
if ! git -C "$(dirname "${BASH_SOURCE[0]}")" grep --no-index -nIP "$NODE_PCRE" -- "$(basename "${BASH_SOURCE[0]}")" >/dev/null; then
    echo "check-no-internal-refs: node-id scan control failed" >&2
    exit 1
fi
scan_hits() {
    local rc=0
    git grep --no-color -nI "$@" || rc=$?
    [[ $rc -le 1 ]]
}
prose_paths=('docs/' 'mintlify/' 'agents/' 'commands/' 'AGENTS.md' 'README.md' 'CLAUDE.md' 'GEMINI.md')
internal_hits=$(scan_hits -F 'internal/' -- "${prose_paths[@]}")
prose_hits=$(scan_hits -P "$NODE_PCRE" -- "${prose_paths[@]}")
code_hits=$(scan_hits -P "$NODE_PCRE" -- 'cli/src/' 'crates/' 'hooks/' 'scripts/' 'skills/')
while IFS= read -r hit; do
    [[ -z "$hit" ]] && continue
    f="${hit%%:*}"
    is_allowlisted "$f" && continue
    REPORT+="[internal-path] $hit"$'\n'
    VIOLATIONS=$((VIOLATIONS + 1))
done <<< "$internal_hits"
while IFS= read -r hit; do
    [[ -z "$hit" ]] && continue
    f="${hit%%:*}"
    case "$f" in cli/src/*|crates/*|hooks/*|scripts/*|skills/*) is_test_path "$f" && continue ;; esac
    line="${hit#*:}"
    stripped="$line"
    for tok in "${NODE_ID_ALLOWLIST[@]}"; do
        stripped="${stripped//$tok/}"
    done
    if [[ "$stripped" =~ $NODE_BOUNDARY_RE ]]; then
        REPORT+="[node-id] $hit"$'\n'
        VIOLATIONS=$((VIOLATIONS + 1))
    fi
done <<< "$(printf '%s\n%s' "$prose_hits" "$code_hits")"

# competitor-name scan: a rival product's name must not ship anywhere in this
# repo, code included, so this class walks every tracked file rather than the
# prose scope above. The term list is one base64 blob, one term per line when
# decoded, because a guard that named its terms would itself be the leak it
# exists to prevent. To maintain the list: write the terms one per line, then
#   <terms one per line> | base64 | tr -d '\n'
# and paste the single-line result below. Matching is case-insensitive and
# whole-word (PCRE boundaries), so a Capitalized
# reintroduction fails and ordinary words that merely contain a term as a
# substring do not.
COMPETITOR_TERMS_B64='aGVyZHIKY211eApvcmNhCnN1cGVycG93ZXJzCmdldC1zaGl0LWRvbmUKZXZlcnl0aGluZy1jbGF1ZGUtY29kZQplY2MKY2N1c2FnZQphaWRlcgpyZXBvZ3JhbQphdXRvcmVzZWFyY2gKOXJvdXRlcgpjbGF1ZGUtbWVtCmNjLXN3aXRjaAphZ2VudHdvcmtmb3JjZQpjb2RleGJhcgpsaW5lYXJpcwptb3RpYQpjbGF1ZGUtY29kZS1yb3V0ZXIKcmFscGgKY2l0YWRlbAphbnRpZ3Jhdml0eS1mb3ItY2xhdWRlLWNvZGUK'

# Files exempt from the competitor-name scan. Each entry carries a WHY, so the
# next reader can audit the exemption instead of trusting it. Empty at
# landing; add a file only when the name in it is load-bearing and cannot be
# rewritten (a vendored license notice, for example).
NAME_ALLOWLIST=(
    # WHY: one row per tracked docs/*.md path, and one existing path carries a
    # barred term in its file name. The row proposes retiring that page.
    docs/docs-map.tsv
    # WHY: the rule-9 glue wordlists are English dictionaries (google-10000-english
    # plus a supplement, and a dwyl protection tier); they carry common words and
    # given names that merely collide with barred terms. The lists are data, not
    # a reference.
    crates/fno-agent/src/backlog/style_words.txt
    crates/fno-agent/src/backlog/style_protect_split.txt
    crates/fno-agent/tests/fixtures/style_protect.txt
)

competitor_terms=$(printf '%s' "$COMPETITOR_TERMS_B64" | base64 -d 2>/dev/null)
if [[ -z "$competitor_terms" ]]; then
    echo "check-no-internal-refs: failed to decode the competitor term list" >&2
    exit 1
fi

# The competitor scan goes through assert-absent.sh: a zero with no live
# control is a refusal, never a clean pass. `footnote` is the control token
# It runs in
# the same argv as the probe, so it validates the tool that produces the
# answer. rc=2 lands here as a gate failure, not a swallowed continue.
ASSERT_ABSENT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)/scripts/lib/assert-absent.sh"

competitor_pattern=$(printf '%s\n' "$competitor_terms" | paste -sd '|' -)
helper_rc=0
helper_out=$(bash "$ASSERT_ABSENT" --control '(?i)\bfootnote\b' --probe "(?i)\\b(?:${competitor_pattern})\\b" -- git grep -InP -e {}) || helper_rc=$?
case $helper_rc in
    0) competitor_hits="" ;;
    1) competitor_hits=$helper_out ;;
    *) echo "check-no-internal-refs: assert-absent refused the competitor scan" >&2; exit 1 ;;
esac
while IFS= read -r hit; do
    [[ -z "$hit" ]] && continue
    hit_file="${hit%%:*}"
    skip=0
    for exempt in ${NAME_ALLOWLIST[@]+"${NAME_ALLOWLIST[@]}"}; do
        [[ "$hit_file" == "$exempt" ]] && skip=1 && break
    done
    [[ $skip -eq 1 ]] && continue
    REPORT+="[competitor-name] $hit"$'\n'
    VIOLATIONS=$((VIOLATIONS + 1))
done <<< "$competitor_hits"

if [[ $VIOLATIONS -eq 0 ]]; then
    echo "check-no-internal-refs: no violations found"
    exit 0
fi

{
    echo "check-no-internal-refs: $VIOLATIONS violation(s) found"
    echo "(each line is prefixed with the leak class that matched)"
    echo
    printf '%s' "$REPORT"
    echo
    echo "[internal-path] internal/ is the maintainers' Obsidian-vault symlink"
    echo "  and does not exist in an OSS install:"
    echo "  - dead design-doc / plan pointers: delete the pointer"
    echo "  - genuine vault-feature docs: reframe to drop the literal, or add the"
    echo "    file to ALLOWLIST in scripts/ci/check-no-internal-refs.sh"
    echo
    echo "[node-id] internal backlog node IDs (x-XXXX / ab-XXXXXXXX) must not"
    echo "  appear in shipped prose (standing rule). Reword to describe the"
    echo "  feature or say 'a dedicated node' instead of naming the ID; drop the"
    echo "  parenthetical entirely where it was only a breadcrumb. A genuine"
    echo "  format/command EXAMPLE uses a synthetic token from NODE_ID_ALLOWLIST"
    echo "  (add one there only if it is obviously non-real)."
    echo
    echo "[competitor-name] a rival product's name must not ship in this repo."
    echo "  Rewrite to describe the behavior, not its source: 'the lowercase"
    echo "  wire label' needs no provenance to be correct. If a hit is fno's"
    echo "  own vocabulary that merely collides with a term, add the file to"
    echo "  NAME_ALLOWLIST in scripts/ci/check-no-internal-refs.sh with a WHY"
    echo "  comment."
    echo
    echo "The internal-path class scans prose surfaces only; the code tree"
    echo "(cli/src/, crates/, hooks/, scripts/, skills/) legitimately"
    echo "references the vault symlink, e.g. the Obsidian-gated resolver in"
    echo "cli/src/fno/paths.py. The node-id class scans the"
    echo "code tree too (test paths exempt)."
} >&2
exit 1
