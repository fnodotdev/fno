#!/usr/bin/env bash
# postcompact-carrier.sh - shared post-compaction delivery for the reinject hooks.
#
# Sourced (never executed) by hooks/target-postcompact-reinject.sh and
# hooks/lead-postcompact-reinject.sh. No side effects at source time.
#
# The carrier rule this lib encodes (learned the hard way in, hardened in
# 502af79f2): on Claude, SessionStart with source=="compact" is the only
# post-compaction event that injects into MODEL context, and it delivers through
# hookSpecificOutput.additionalContext; PostCompact output on Claude reaches
# stderr and the user only. On Codex the PostCompact hook delivers through
# systemMessage. The carrier is chosen from the HARNESS, never from the event
# payload, so a lost or empty stdin cannot silently downgrade Claude to a
# carrier the model never sees.

# postcompact_carrier - echo the payload key this harness delivers through.
# Keyed on the HARNESS, never on the event payload: the observer wrapper writes
# an empty input file when its own `cat` fails, and an empty SOURCE would fall
# through to systemMessage on claude, which reaches the user but never the model.
# FNO_PLATFORM is authoritative when set (codex-hooks.json sets it to "codex"),
# so it is checked before the ambient CLAUDE_PLUGIN_ROOT, which a nested session
# can leak into a codex environment.
postcompact_carrier() {  # $1 = SOURCE field from the event ("" on codex)
    if [[ -n "${FNO_PLATFORM:-}" ]]; then
        [[ "$FNO_PLATFORM" == "claude" ]] && { echo additionalContext; return; }
        echo systemMessage; return
    fi
    if [[ -n "${CLAUDE_PLUGIN_ROOT:-}" || "${1:-}" == "compact" ]]; then
        echo additionalContext; return
    fi
    echo systemMessage
}

# postcompact_emit CARRIER CONTEXT - print the harness's delivery payload.
postcompact_emit() {
    jq -cn --arg carrier "$1" --arg context "$2" '
        if $carrier == "additionalContext"
        then {hookSpecificOutput: {hookEventName: "SessionStart", additionalContext: $context}}
        else {systemMessage: $context} end' 2>/dev/null
}

# postcompact_read_event - read the hook event from stdin (TTY-guarded: a bare
# `cat` on a terminal blocks forever when run by hand) and echo three lines:
# source, session_id, transcript_path ("" each when absent).
postcompact_read_event() {
    local input=""
    [[ -t 0 ]] || input="$(cat 2>/dev/null || true)"
    printf '%s' "$input" | jq -r '
        (.source, .session_id, .transcript_path)
        | if . == null or . == false or . == "" or . == 0 then "" else tostring end' 2>/dev/null
}

# postcompact_log_resolution - append one JSONL line recording the three raw
# identity sources a hook run saw, plus the verdict. Written on EVERY call
# (not only on a detected conflict): a live incident has twice now shown one
# source naming a different, otherwise-healthy session, and there is no way
# to tell which source lied after the fact without a standing record of all
# three side by side. Best-effort: a missing jq, an unwritable dir, or any
# other failure drops the line silently - this is diagnostics, never a gate.
# FNO_POSTCOMPACT_SID_LOG overrides the path (tests point it at a tmp file).
postcompact_log_resolution() {  # $1 event_sid $2 transcript $3 env_sid $4 resolved $5 verdict
    command -v jq >/dev/null 2>&1 || return 0
    local log_file="${FNO_POSTCOMPACT_SID_LOG:-${HOOK_LOGS_DIR:-$HOME/.fno/hook-logs}/postcompact-sid-resolve.jsonl}"
    mkdir -p "$(dirname "$log_file")" 2>/dev/null || return 0
    local caller
    caller="$(basename "${BASH_SOURCE[2]:-unknown}" 2>/dev/null || echo unknown)"
    jq -cn --arg ts "$(date -u +%Y-%m-%dT%H:%M:%SZ)" --arg hook "$caller" \
        --arg event_sid "$1" --arg transcript "$2" --arg env_sid "$3" \
        --arg resolved "$4" --arg verdict "$5" \
        '{ts: $ts, hook: $hook, event_sid: $event_sid, transcript: $transcript,
          env_sid: $env_sid, resolved: $resolved, verdict: $verdict}' \
        >> "$log_file" 2>/dev/null || true
}

# postcompact_env_sid - echo the harness-marker session id, independent of
# any event field (split out of postcompact_resolve_sid so the event-derived
# id can be checked AGAINST it rather than only used when the event is silent).
postcompact_env_sid() {
    local sid=""
    if [[ "${FNO_PLATFORM:-}" == "codex" ]]; then
        # Same-family rule the resolvers enforce: two DIFFERENT codex ids
        # are a disagreement, so attach nothing rather than guess.
        if [[ -n "${CODEX_THREAD_ID:-}" && -n "${CODEX_SESSION_ID:-}" \
              && "${CODEX_THREAD_ID}" != "${CODEX_SESSION_ID}" ]]; then
            sid=""
        else
            sid="${CODEX_THREAD_ID:-${CODEX_SESSION_ID:-}}"
        fi
    elif [[ "${FNO_PLATFORM:-}" == "claude" || -n "${CLAUDE_PLUGIN_ROOT:-}" ]]; then
        sid="${CLAUDE_CODE_SESSION_ID:-}"
    else
        local candidate
        for candidate in "${CODEX_THREAD_ID:-}" "${CLAUDE_CODE_SESSION_ID:-}" "${CODEX_SESSION_ID:-}"; do
            [[ -n "$candidate" ]] || continue
            if [[ -z "$sid" ]]; then
                sid="$candidate"
            elif [[ "$sid" != "$candidate" ]]; then
                sid=""
                break
            fi
        done
    fi
    printf '%s' "$sid"
}

# postcompact_resolve_sid EVENT_SID TRANSCRIPT - echo this session's id.
# $1: session_id from the event (claude carries it; codex PostCompact does not).
# $2: transcript_path from the event (its basename is the claude session id).
# Env fallbacks are harness-specific. Cross-harness sessions can inherit the
# other harness's marker, so selecting the first non-empty marker can attach a
# hook to the wrong session. One home for the chain means the next marker
# change lands once instead of per hook.
#
# The env marker is now read UNCONDITIONALLY, even when the event already
# names a session, and checked against it: two live incidents (2026-12-24)
# showed the event's own session_id/transcript_path naming a DIFFERENT,
# otherwise-healthy session while CLAUDE_CODE_SESSION_ID named the right one
# the whole time. Trusting the event unconditionally is what let a lead block
# attach to another live session's role and scope. A disagreement now
# resolves to nothing, the same fail-closed answer the marker-vs-marker
# check below it already gives - never a guess between two named sessions.
postcompact_resolve_sid() {
    local sid="${1:-}" transcript="${2:-}"
    local event_sid="$sid"
    if [[ -z "$event_sid" && -n "$transcript" ]]; then
        event_sid="$(basename "$transcript")"
        event_sid="${event_sid%.jsonl}"
    fi
    local env_sid
    env_sid="$(postcompact_env_sid)"
    local resolved="" verdict="agree"
    if [[ -n "$event_sid" && -n "$env_sid" && "$event_sid" != "$env_sid" ]]; then
        resolved=""
        verdict="conflict"
    elif [[ -n "$event_sid" ]]; then
        resolved="$event_sid"
        [[ -n "$env_sid" ]] || verdict="event-only"
    else
        resolved="$env_sid"
        verdict="env-only"
        [[ -n "$env_sid" ]] || verdict="none"
    fi
    postcompact_log_resolution "$event_sid" "${transcript:-}" "$env_sid" "$resolved" "$verdict"
    printf '%s' "$resolved"
}
