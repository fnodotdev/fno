# The one question the write guard and the session-start note ask: does fno
# own this checkout for this session? `fno agent hook guard-scope` decides;
# nothing here repeats its test.
#
# fno_guard_scope PAYLOAD ROOT SECS -> `deny`, `open`, `unreadable<TAB>path`,
# or nothing when no answer arrived (no binary, an older one, a failure, or
# the bound fired). A caller opens on `open` only.
fno_guard_scope() {
    local lib bin out
    lib="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
    # shellcheck source=agents-bin.sh
    source "$lib/agents-bin.sh" 2>/dev/null || return 0
    # shellcheck source=../../scripts/lib/with-timeout.sh
    source "$lib/../../scripts/lib/with-timeout.sh" 2>/dev/null || return 0
    bin="$(fno_agent_bin "$lib/../..")"
    # A session's PATH can predate the install.
    [[ -n "$bin" ]] || bin="${HOME:-}/.local/bin/fno-agent"
    [[ -x "$bin" ]] || return 0
    # A here-string, not a pipe: from a pipeline member the bound cannot kill
    # the child's process group, and a grandchild then holds the capture open.
    out="$(with_timeout "$3" "$bin" hook guard-scope --root "$2" <<<"$1" 2>/dev/null)" || return 0
    printf '%s\n' "$out"
}
