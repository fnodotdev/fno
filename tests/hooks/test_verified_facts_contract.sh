#!/usr/bin/env bash
# The verified-facts contract (verify-footnotes sections 2 and 3) reaches the
# delivery surfaces: the using-fno SessionStart preamble, the lead skill's
# beat report, and the style doc's machine rule list. The mail lint and the
# stop hook gate carry their own Rust tests.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
GUIDE="$ROOT/skills/using-fno/GUIDE.md"
LEAD_SKILL="$ROOT/skills/lead/SKILL.md"
STYLE_DOC="$ROOT/docs/style-rules.md"
HOOK="$ROOT/hooks/session-start-using-fno.sh"

# skills/using-fno/SKILL.md dropped its own unconditional copy; the one home
# left is GUIDE.md's "## Tracked work" section, read by a tracked session.
grep -Fq '**Verified facts only.**' "$GUIDE"
grep -Fq "name each other route tried" "$GUIDE"
grep -Fq "skills/verify-footnotes/SKILL.md" "$GUIDE"
grep -Fq "State only facts this beat verified" "$LEAD_SKILL"
grep -Fq "name each one tried" "$LEAD_SKILL"
grep -Fq "cannot claim that names no route tried" "$STYLE_DOC"
grep -Fq "12. Mail prose refuses a cannot claim" "$STYLE_DOC"

# The rule block must survive injection, but only into a tracked project: a
# joined, untracked session gets nothing, and a managed project (project.id
# set) gets the tracked-work section carrying the rule, joined or not. HOME
# is pinned so the real checkout's own tracking status never leaks into
# either read.
HOME_DIR="$(mktemp -d)"
trap 'rm -rf "$HOME_DIR"' EXIT
unset FNO_AGENT_BIN FNO_HOOK_HARNESS CODEX_PLUGIN_ROOT FNO_PLATFORM || true
mkdir -p "$HOME_DIR/agents/sessions/claude/verified-facts-contract"
: >"$HOME_DIR/agents/sessions/claude/verified-facts-contract/joined"
out="$(HOME="$HOME_DIR" FNO_AGENT_HOME="$HOME_DIR/agents" FNO_HOME="$HOME_DIR/fno" \
    CLAUDE_CODE_SESSION_ID=verified-facts-contract \
    CLAUDE_PLUGIN_ROOT="$ROOT" bash "$HOOK" </dev/null)"
[[ "$out" != *"Verified facts only"* ]] \
    || { echo "an untracked, unjoined session got the tracked-work rule: $out"; exit 1; }

PROJECT_DIR="$HOME_DIR/project"
mkdir -p "$PROJECT_DIR/.fno"
printf '[project]\nid = "demo"\n' >"$PROJECT_DIR/.fno/config.toml"
# The tracked section requires a joined session (the stub's own rule), so
# this one joins the ordinary way first.
mkdir -p "$HOME_DIR/agents/sessions/claude/verified-facts-contract-tracked"
: >"$HOME_DIR/agents/sessions/claude/verified-facts-contract-tracked/joined"
tracked_out="$(cd "$PROJECT_DIR" && HOME="$HOME_DIR" FNO_AGENT_HOME="$HOME_DIR/agents" FNO_HOME="$HOME_DIR/fno" \
    CLAUDE_CODE_SESSION_ID=verified-facts-contract-tracked \
    CLAUDE_PLUGIN_ROOT="$ROOT" bash "$HOOK" </dev/null)"
grep -Fq "Verified facts only" <<<"$tracked_out"
grep -Fq "name each other route tried" <<<"$tracked_out"

echo "verified-facts contract reaches a tracked SessionStart, lead, and style-doc surfaces"
