# Shared by the mux test proofs: reap this run's own pane keepers.
# A pane keeper outlives a server kill by design, so test teardown must
# kill every keeper naming the run's temp directory before it is removed:
# the legacy fno-agent-worker --pane argv, or the fno image's nested
# agent internal runtime worker --pane argv. Source this file, then call
# reap_tmp_keepers <dir> from the EXIT cleanup.

keeper_pids_for_tmp() {
  ps -axo pid=,command= 2>/dev/null | awk -v tmp="$1" '
    index($0, tmp) && (($2 ~ /fno-agent-worker$/ && $3 == "--pane") || ($2 ~ /fno$/ && $3 == "agent" && $6 == "worker" && $7 == "--pane")) { print $1 }
  '
}

reap_tmp_keepers() {
  local tmp_dir="$1"
  local pids pid kids kid
  pids="$(keeper_pids_for_tmp "$tmp_dir")"
  for pid in $pids; do
    # Kill the hosted child before its keeper: a child that ignores SIGHUP
    # would survive the keeper as an untracked orphan.
    kids=$(pgrep -P "$pid" 2>/dev/null || true)
    for kid in $kids; do
      kill -9 "$kid" 2>/dev/null || true
    done
    kill -9 "$pid" 2>/dev/null || true
  done
  for _ in {1..100}; do
    pids="$(keeper_pids_for_tmp "$tmp_dir")"
    [ -z "$pids" ] && return 0
    sleep 0.05
  done
  echo "FAIL: pane keepers still name $tmp_dir: $pids" >&2
  return 1
}
