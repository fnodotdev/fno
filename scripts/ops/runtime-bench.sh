#!/usr/bin/env bash
# runtime-bench.sh - what one fno build costs at run time, as JSON.
#
# Measures daemon cold start, idle memory and CPU, the mux with zero and with
# eight panes, and the time a new client needs to reach a running mux. It lists
# the binary sizes and the plugin content of the full and the pack profile.
#
# A throwaway home is not enough isolation. The daemon sweeps the whole process
# table for orphans, and an empty registry vouches for nobody. So the run sits
# in a macOS sandbox. The kernel refuses a signal to any process outside it,
# launchctl, the network, and every read or write in the real home.
#
# Run: bash scripts/ops/runtime-bench.sh --bin-dir <dir with fno and fno-agent>
#          [--runs 10] [--window 3] [--settle 15] [--out FILE] [--build-flags TEXT]
#      bash scripts/ops/runtime-bench.sh --self-test --bin-dir <dir>
# The fresh state matters: a daemon that ran for days holds more memory.
# Exit: 0 measured, 1 a step failed or a process stayed, 2 usage or a refusal.
set -euo pipefail

SELF="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/$(basename "${BASH_SOURCE[0]}")"
REPO="$(cd "$(dirname "$SELF")/../.." && pwd)"
PANES=8

refuse() { echo "runtime-bench: refused: $*" >&2; exit 2; }
fail() { echo "runtime-bench: failed: $*" >&2; exit 1; }

# ---- inside the sandbox ----------------------------------------------------

# The state of the throwaway install. It is built from the bench root, so no
# start and no delete below can reach the real home.
BENCH_STATE="${BENCH_ROOT:-/nonexistent}/home/.fno"

# Refuses unless every boundary holds. BENCH_VICTIM is a process outside.
check_inside() {
  [[ "$HOME" == "$BENCH_ROOT"/home && "$BENCH_ROOT" == /private/tmp/fno-runtime-bench.* ]] ||
    refuse "HOME '$HOME' is not a throwaway home"
  if kill -0 "$BENCH_VICTIM" 2>/dev/null; then refuse "a process outside the sandbox can be signalled"; fi
  if (: >"$BENCH_REAL_HOME/.runtime-bench-probe") 2>/dev/null; then
    rm -f "$BENCH_REAL_HOME/.runtime-bench-probe"; refuse "the real home can be written"
  fi
  if ls "$BENCH_REAL_HOME" >/dev/null 2>&1; then refuse "the real home can be read"; fi
  if /bin/launchctl list >/dev/null 2>&1; then refuse "launchctl can run"; fi
}

# timed_start <socket> <log> <cmd...>: start it as a child of this shell, wait
# until the socket accepts, set STARTED_MS and STARTED_PID.
timed_start() {
  local sock="$1" log="$2" took="$BENCH_ROOT/took"
  shift 2
  rm -f "$took"
  # shellcheck disable=SC2016
  perl -MTime::HiRes=time,sleep -MIO::Socket::UNIX -e '
    # The timer is a grandchild, so the measured process has no child of ours.
    my ($sock, $took, @cmd) = @ARGV; my $t0 = time;
    my $kid = fork; die "fork: $!" unless defined $kid;
    if ($kid) { waitpid $kid, 0; exec @cmd or die "exec: $!" }
    exit if fork;
    while (time - $t0 < 30) {
      if (IO::Socket::UNIX->new(Peer => $sock)) {
        open my $f, ">", "$took.new"; printf $f "%.1f", (time - $t0) * 1000; close $f;
        rename "$took.new", $took; exit }
      sleep 0.001 }' "$sock" "$took" "$@" >"$log" 2>&1 &
  STARTED_PID=$!
  local i
  for i in $(seq 1 320); do [[ ! -s "$took" ]] || break; sleep 0.1; done
  [[ -s "$took" ]] || fail "no answer on $sock after ${i} polls: $(tail -3 "$log")"
  STARTED_MS="$(cat "$took")"
}

stop_pid() {
  local i
  kill -TERM "$1" 2>/dev/null || return 0
  for i in $(seq 1 100); do kill -0 "$1" 2>/dev/null || break; sleep 0.1; done
  if kill -0 "$1" 2>/dev/null; then fail "process $1 did not stop after ${i} polls"; fi
  wait "$1" 2>/dev/null || true
}

start_daemon() { timed_start "$BENCH_STATE/agents/supervisor.sock" "$BENCH_ROOT/daemon.log" fno agent internal runtime daemon --home "$BENCH_STATE/agents"; }
start_mux() { timed_start "$BENCH_STATE/mux/$1.sock" "$BENCH_ROOT/mux.log" fno mux server --server "$1"; }

# Ends every fno process of this run, also after a failed step. Each one names
# the run's folder or carries its tag, and the kernel refuses any other target.
end_run() {
  local all pids signal
  for signal in TERM TERM KILL; do
    all="$(ps -axo pid=,command=)"
    pids="$(awk -v tag="$TAG" 'index($0, tag) && /fno (agent internal runtime|mux server) /{print $1}' <<<"$all")"
    [[ -n "$pids" ]] || return 0
    # shellcheck disable=SC2086
    kill "-$signal" $pids 2>/dev/null || true
    sleep 3
  done
}

# A keeper outlives its server, so each pane ends before the server does.
stop_mux() {
  local id
  for id in $(fno mux pane ls --server "$1" --json | jq '.[].pane_id'); do
    fno mux pane kill "$id" --server "$1" >/dev/null
  done
  fno mux kill-server "$1" --end-unkept --yes >/dev/null
  wait "$2" 2>/dev/null || true
}

# tree <pid>: one line per process it started and itself, "<pid> <kB> <cpu s>".
tree() {
  ps -axo pid=,ppid=,rss=,time= | awk -v root="$1" '
    { pid[NR] = $1; parent[$1] = $2; rss[$1] = $3; n = split($4, t, ":"); s = 0
      for (i = 1; i <= n; i++) s = s * 60 + t[i]; cpu[$1] = s }
    END { for (i = 1; i <= NR; i++) { p = q = pid[i]
            while (q != root && q > 1 && (q in parent)) q = parent[q]
            if (q == root) { print p, rss[p], cpu[p]; k++ } }
          exit !k }'
}

# CPU is compared process by process. A child that ends inside the window drops
# out, so its work is not counted and the sum never turns negative.
idle_windows() { # name=pid...
  local pair at i
  for i in $(seq 1 "$BENCH_RUNS"); do
    for pair in "$@"; do tree "${pair#*=}" >"$BENCH_ROOT/before-${pair%%=*}" || fail "${pair%%=*} is gone"; done
    sleep "$BENCH_WINDOW"
    for pair in "$@"; do
      at="$BENCH_ROOT/after"; tree "${pair#*=}" >"$at" || fail "${pair%%=*} is gone"
      awk -v w="$BENCH_WINDOW" 'NR == FNR { was[$1] = $3; next } { kb += $2; s += $3 - was[$1]; k++ }
        END { printf "%.1f %.2f %d\n", kb / 1024, s * 100 / w, k }' "$BENCH_ROOT/before-${pair%%=*}" "$at" >>"$BENCH_ROOT/idle-${pair%%=*}"
    done
  done
}

# A client on a real terminal, timed to its first painted byte. The block below
# opens with a new line on purpose: expect reads a one-line block as a pattern.
reconnect_ms() {
  # shellcheck disable=SC2016
  BENCH_SERVER="$1" expect -c '
    log_user 0; set timeout 30; set stty_init "rows 40 cols 120"
    set t0 [clock milliseconds]
    spawn -noecho fno mux attach $env(BENCH_SERVER)
    expect {
      -re "." { puts [expr {[clock milliseconds] - $t0}]; set code 0 }
      timeout { set code 1 }
      eof { set code 1 }
    }
    catch { exec /bin/kill -KILL [exp_pid] 2>/dev/null }
    catch { wait }
    exit $code'
}

numbers() { jq -s '{unit: $u, n: length, median: (sort | if length % 2 == 1 then .[length / 2 | floor] else (.[length / 2 - 1] + .[length / 2]) / 2 end), min: min, max: max, samples: .}' --arg u "$1"; }
idle_json() {
  jq -n --argjson rss "$(awk '{print $1}' "$BENCH_ROOT/idle-$1" | numbers MiB)" \
    --argjson cpu "$(awk '{print $2}' "$BENCH_ROOT/idle-$1" | numbers percent-of-one-core)" \
    --argjson processes "$(awk 'END {print $3}' "$BENCH_ROOT/idle-$1")" '{resident_memory: $rss, cpu: $cpu, processes: $processes}'
}

content() { # content <stage folder>
  local files
  [[ -d "$1" ]] || { echo null; return; }
  files="$(find -L "$1" -type f | wc -l | tr -d ' ')"
  find -L "$1" -type f -exec cat {} + | wc -c | jq --argjson files "$files" '{files: $files, bytes: .}'
}

inside() {
  local i daemon mux0 mux8
  TAG="$(basename "$BENCH_ROOT")"
  check_inside
  if [[ "$BENCH_MODE" == boundary ]]; then echo "boundary holds"; return; fi
  trap end_run EXIT
  mkdir -p "$BENCH_ROOT/samples"
  # macOS checks a new binary once at its first launch. That is no cold start.
  fno --version >/dev/null; fno-agent --version >/dev/null
  for i in $(seq 1 "$BENCH_RUNS"); do
    rm -rf "$BENCH_STATE"
    start_daemon; echo "$STARTED_MS" >>"$BENCH_ROOT/samples/daemon-start"; stop_pid "$STARTED_PID"
    start_mux "$TAG-$i"; echo "$STARTED_MS" >>"$BENCH_ROOT/samples/mux-start"; stop_mux "$TAG-$i" "$STARTED_PID"
  done

  rm -rf "$BENCH_STATE"
  start_daemon; daemon=$STARTED_PID
  start_mux "$TAG-zero"; mux0=$STARTED_PID
  start_mux "$TAG-eight"; mux8=$STARTED_PID
  for i in $(seq 1 "$PANES"); do fno mux pane run --server "$TAG-eight" --json sleep 86400 >/dev/null; done
  if [[ "$BENCH_MODE" == broken ]]; then fail "a step that breaks on purpose"; fi
  [[ "$(fno mux pane ls --server "$TAG-zero" --json | jq length)" == 0 ]] || fail "the empty mux holds a pane"
  [[ "$(fno mux pane ls --server "$TAG-eight" --json | jq length)" == "$PANES" ]] || fail "the full mux does not hold $PANES panes"
  sleep "$BENCH_SETTLE"
  # The three idle side by side, in the same windows.
  idle_windows daemon="$daemon" zero="$mux0" eight="$mux8"
  for i in $(seq 1 "$BENCH_RUNS"); do reconnect_ms "$TAG-eight" >>"$BENCH_ROOT/samples/reconnect" || fail "a client saw no first frame"; done
  stop_mux "$TAG-eight" "$mux8"; stop_mux "$TAG-zero" "$mux0"; stop_pid "$daemon"

  if [[ -d "$BENCH_ROOT/source/skills" ]]; then
    # The tested build makes both stages from its own source.
    export PATH="$BENCH_GIT_DIR:$PATH"
    (cd "$BENCH_ROOT/source" && fno config plugin install footnote) >"$BENCH_ROOT/full.log" 2>&1 || true
    (cd "$BENCH_ROOT/source" && fno config plugin install footnote --pack) >"$BENCH_ROOT/pack.log" 2>&1 || true
  fi
  jq -n \
    --argjson daemon_start "$(numbers ms <"$BENCH_ROOT/samples/daemon-start")" --argjson daemon_idle "$(idle_json daemon)" \
    --argjson mux_start "$(numbers ms <"$BENCH_ROOT/samples/mux-start")" --argjson zero "$(idle_json zero)" --argjson eight "$(idle_json eight)" \
    --argjson reconnect "$(numbers ms <"$BENCH_ROOT/samples/reconnect")" --argjson panes "$PANES" \
    --argjson full "$(content "$BENCH_STATE/install/plugin-stage/fno")" --argjson pack "$(content "$BENCH_STATE/install/plugin-stage/fno-pack")" '
    {daemon: {cold_start: $daemon_start, idle: $daemon_idle},
     mux: {cold_start: $mux_start, zero_panes: $zero, with_panes: ($eight + {panes: $panes}), reconnect: $reconnect},
     plugin_content: {full: $full, pack: $pack}}' >"$BENCH_ROOT/result.json"
}

# ---- outside ---------------------------------------------------------------

ROOT="" VICTIM=""
# The snapshot comes first, so the filter never finds itself. A mux server names
# only the tag of the run, not its folder.
strays() { local all; all="$(ps -axo pid=,command=)"; grep -F "$(basename "$ROOT")" <<<"$all" || true; }
cleanup() {
  [[ -z "$VICTIM" ]] || kill "$VICTIM" 2>/dev/null || true
  [[ -n "$ROOT" ]] || return 0
  local i left=""
  for i in $(seq 1 40); do left="$(strays)"; [[ -n "$left" ]] || break; sleep 0.25; done
  if [[ -n "$left" ]]; then
    # Named, never killed by pattern: that has ended other sessions before.
    echo "runtime-bench: these processes still name $ROOT after $i polls, so it stays:" >&2
    echo "$left" >&2
    exit 1
  fi
  rm -rf "$ROOT"
}

# sandboxed <mode>: builds the root and runs this script inside the sandbox.
sandboxed() {
  ROOT="$(cd "$(mktemp -d /tmp/fno-runtime-bench.XXXXXX)" && pwd -P)"
  mkdir -p "$ROOT/pair" "$ROOT/home" "$ROOT/tmp" "$ROOT/source"
  cp "$SELF" "$ROOT/bench.sh"
  local name
  for name in fno fno-agent; do
    [[ ! -e "$BIN_DIR/$name" ]] || cp -cL "$BIN_DIR/$name" "$ROOT/pair/$name"
  done
  if [[ "$1" == measure ]] && git -C "$REPO" cat-file -e "$REV^{commit}" 2>/dev/null; then
    git -C "$REPO" archive "$REV" | tar -xf - -C "$ROOT/source"
    # The stage build lists files with git. An index is enough.
    git -C "$ROOT/source" init -q --template=
    git -C "$ROOT/source" -c core.excludesFile=/dev/null add -A -f
  fi
  cat >"$ROOT/profile.sb" <<PROFILE
(version 1)
(allow default)
(deny signal)
(allow signal (target same-sandbox))
(deny process-exec (literal "/bin/launchctl"))
(allow process-exec (literal "/bin/ps") (with no-sandbox))
(deny network-outbound (remote ip))
(deny file-write*)
(allow file-write* (subpath "$ROOT") (subpath "/dev"))
(deny file-read* (subpath "$REAL_HOME"))
PROFILE
  # Closed output: an open copy of the caller's pipe would keep it waiting.
  sleep 600 >/dev/null 2>&1 & VICTIM=$!
  local jq_dir; jq_dir="$(dirname "$(command -v jq)")"
  (cd "$ROOT/home" && exec env -i HOME="$ROOT/home" TMPDIR="$ROOT/tmp" PATH="$ROOT/pair:/usr/bin:/bin:/usr/sbin:$jq_dir" \
    TERM=xterm-256color SHELL=/bin/sh LANG=en_US.UTF-8 BENCH_ROOT="$ROOT" BENCH_REAL_HOME="$REAL_HOME" BENCH_VICTIM="$VICTIM" \
    BENCH_GIT_DIR="$(dirname "$(xcrun -f git)")" \
    BENCH_MODE="$1" BENCH_RUNS="$RUNS" BENCH_WINDOW="$WINDOW" BENCH_SETTLE="$SETTLE" \
    sandbox-exec -f "$ROOT/profile.sb" /bin/bash "$ROOT/bench.sh" --inside)
}

measure() {
  local load_before version
  version="$("$BIN_DIR/fno" version --json)"
  REV="$(jq -r .git_rev <<<"$version")"
  load_before="$(sysctl -n vm.loadavg | awk '{print $2}')"
  sandboxed measure
  jq --argjson build "$version" --arg flags "$BUILD_FLAGS" --argjson runs "$RUNS" --argjson window "$WINDOW" --argjson settle "$SETTLE" \
    --arg cpu "$(sysctl -n machdep.cpu.brand_string)" --argjson cores "$(sysctl -n hw.ncpu)" --argjson memory "$(sysctl -n hw.memsize)" \
    --arg os "macOS $(sw_vers -productVersion)" --arg arch "$(uname -m)" --argjson before "$load_before" \
    --argjson after "$(sysctl -n vm.loadavg | awk '{print $2}')" \
    --argjson fno "$(wc -c <"$ROOT/pair/fno")" --argjson agent "$(wc -c <"$ROOT/pair/fno-agent")" '
    {build: ($build + {flags: $flags}),
     host: {cpu: $cpu, cores: $cores, memory_bytes: $memory, os: $os, arch: $arch, load_1m: {before: $before, after: $after}},
     method: {runs: $runs, idle_window_seconds: $window, settle_seconds: $settle,
       state: "empty home, warm file cache, binaries launched once before", memory: "resident set of the process and all its children"},
     binaries: {fno_bytes: $fno, fno_agent_bytes: $agent}} + .' "$ROOT/result.json" >"${OUT:-/dev/stdout}"
}

self_test() {
  local out rc=0
  out="$(BENCH_ROOT="$REAL_HOME" BENCH_REAL_HOME="$REAL_HOME" BENCH_VICTIM=$$ BENCH_MODE=boundary bash "$SELF" --inside 2>&1)" || rc=$?
  [[ $rc -eq 2 && "$out" == *"not a throwaway home"* ]] || fail "self-test: the real home was accepted: $out"
  sleep 600 >/dev/null 2>&1 & VICTIM=$!
  rc=0
  mkdir -p /private/tmp/fno-runtime-bench.self-test/home
  out="$(HOME=/private/tmp/fno-runtime-bench.self-test/home BENCH_ROOT=/private/tmp/fno-runtime-bench.self-test \
    BENCH_REAL_HOME="$REAL_HOME" BENCH_VICTIM="$VICTIM" BENCH_MODE=boundary bash "$SELF" --inside 2>&1)" || rc=$?
  rmdir /private/tmp/fno-runtime-bench.self-test/home /private/tmp/fno-runtime-bench.self-test
  [[ $rc -eq 2 && "$out" == *"can be signalled"* ]] || fail "self-test: a throwaway home with no sandbox was accepted: $out"
  kill "$VICTIM"; VICTIM=""
  rc=0
  sandboxed boundary || rc=$?
  [[ $rc -eq 0 ]] || fail "self-test: the sandbox does not hold"
  kill "$VICTIM"; VICTIM=""; cleanup; ROOT=""
  # A step that fails while a daemon, two servers and eight keepers run.
  rc=0
  RUNS=1 sandboxed broken 2>/dev/null || rc=$?
  [[ $rc -eq 1 ]] || fail "self-test: a broken step ended with exit $rc"
  [[ -z "$(strays)" ]] || fail "self-test: a broken step left processes: $(strays)"
  kill "$VICTIM"; VICTIM=""; cleanup; ROOT=""
  RUNS=1 WINDOW=1 SETTLE=1 OUT=/dev/null
  measure
  jq -e '.daemon.cold_start.n == 1 and .mux.zero_panes.processes == 1 and .mux.with_panes.processes == 17
    and .mux.reconnect.median > 0 and .plugin_content.full.files > .plugin_content.pack.files' "$ROOT/result.json" >/dev/null ||
    fail "self-test: the result is incomplete: $(jq -c . "$ROOT/result.json") $(tail -2 "$ROOT"/full.log "$ROOT"/pack.log)"
  cleanup; ROOT=""
  echo "self-test: ok, and no process stayed"
}

if [[ "${1:-}" == --inside ]]; then inside; exit 0; fi

REAL_HOME="$HOME" BIN_DIR="" RUNS=10 WINDOW=3 SETTLE=15 OUT="" BUILD_FLAGS="not recorded" REV="" MODE=measure
while [[ $# -gt 0 ]]; do
  case "$1" in
    --bin-dir|--runs|--window|--settle|--out|--build-flags)
      [[ $# -ge 2 ]] || refuse "$1 needs a value"
      case "$1" in
        --bin-dir) BIN_DIR="$2" ;; --runs) RUNS="$2" ;; --window) WINDOW="$2" ;;
        --settle) SETTLE="$2" ;; --out) OUT="$2" ;; --build-flags) BUILD_FLAGS="$2" ;;
      esac
      shift 2 ;;
    --self-test) MODE=self_test; shift ;;
    -h|--help) sed -n '2,/^set -euo/p' "$SELF" | sed '$d'; exit 0 ;;
    *) refuse "unknown argument $1" ;;
  esac
done
[[ "$(uname -s)" == Darwin && -x /usr/bin/sandbox-exec ]] || refuse "the isolation needs macOS sandbox-exec"
[[ -x "$BIN_DIR/fno" && -x "$BIN_DIR/fno-agent" ]] || refuse "--bin-dir needs a folder with fno and fno-agent"
command -v jq >/dev/null || refuse "jq is missing"
[[ "$(command -v jq)" != "$REAL_HOME"/* ]] || refuse "jq sits in the real home, which the sandbox cannot read"
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM HUP
"$MODE"
