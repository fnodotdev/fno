#!/usr/bin/env bash
# workflow-ready.sh - print `ready` (exit 0) when Claude Code settings already
# grant the Workflow tool for fno:panel; otherwise print the inline reason
# (exit 1). Reads settings files only, never writes one.
set -u

repo="${CLAUDE_PROJECT_DIR:-$(git rev-parse --show-toplevel 2>/dev/null || pwd)}"
files=(
  "${CLAUDE_CONFIG_DIR:-$HOME/.claude}/settings.json"
  "$repo/.claude/settings.json"
  "$repo/.claude/settings.local.json"
)

granted() {
  [ -r "$1" ] || return 1
  command -v jq >/dev/null 2>&1 || return 1
  jq -e '[.permissions.allow[]?] | any(. == "Workflow" or . == "Workflow(fno:panel)")' "$1" >/dev/null 2>&1
}

for f in "${files[@]}"; do
  if granted "$f"; then
    echo ready
    exit 0
  fi
done

echo "inline: workflow not pre-approved - add Workflow(fno:panel) to permissions.allow, or approve /fno:panel once in an attended session"
exit 1
