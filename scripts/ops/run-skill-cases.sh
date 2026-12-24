#!/usr/bin/env bash
# run-skill-cases.sh - run the twelve skill cases on a model on our own network.
#
# `fno doctor evals run` with no --lane starts Claude, which costs money, and a
# lane in the user's config is open to normal work too. So this door writes one
# lane row into a throwaway folder and starts the run there: no other process
# reads that row. It refuses a route whose endpoint is not on our network. It
# runs one case first and reads which model answered. The rest starts only
# after the named model answered that one.
#
# Run: bash scripts/ops/run-skill-cases.sh --route <provider>/<model>
#          [--repeat 3] [--workers 4] [--variant v1 --ref <rev>] [--check]
#      bash scripts/ops/run-skill-cases.sh --self-test
#   --check   say whether the route is allowed, and start nothing
# The cases, the skills and the material come from HEAD of this checkout.
# Exit: 0 done, 1 another model or lane answered, 2 usage or a refused route,
#       3 not run: the host is down, or nobody could read the first answer.
set -euo pipefail

SELF="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/$(basename "${BASH_SOURCE[0]}")"
REPO="$(cd "$(dirname "$SELF")/../.." && pwd)"
BANK="$REPO/evals/fixtures/metrics/skill-cases/bank"
FIRST=skill-review-head-moved-after-pass
LANE=skill-cases
WORK=""
trap '[[ -z "$WORK" ]] || rm -rf "$WORK"' EXIT

refuse() { echo "run-skill-cases: refused: $*" >&2; exit 2; }

# A bare host name, a .local name, loopback or a private IPv4 address.
on_our_network() {
  [[ "$1" =~ ^[a-zA-Z0-9-]+$ || "$1" =~ ^[a-zA-Z0-9.-]+\.local$ ]] && return 0
  [[ "$1" =~ ^(127|10)(\.[0-9]{1,3}){3}$ || "$1" =~ ^192\.168(\.[0-9]{1,3}){2}$ ]] && return 0
  [[ "$1" =~ ^172\.(1[6-9]|2[0-9]|3[01])(\.[0-9]{1,3}){2}$ ]]
}

# run_cohort <cohort> <repeat> [selection...]: run it, then judge who answered.
# Prints the number of attempts the named model answered.
run_cohort() {
  local cohort="$1" repeat="$2" report model
  shift 2
  fno doctor evals run --bank "$BANK" --lane "$LANE" --cohort "$cohort" --repeat "$repeat" \
    --workers "$WORKERS" ${VARIANT:+--variant "$VARIANT" --ref "$REF"} "$@" --yes >&2
  report="$(fno doctor evals report --by-cohort --json | jq -c --arg c "$cohort" '.cohorts[$c] // empty')"
  if [[ -z "$report" ]]; then echo "run-skill-cases: no rows for $cohort" >&2; return 1; fi
  jq -r --arg c "$cohort" '"\($c): \(.accepted) of \(.scored) passed, \(.observed_models[""] // 0) attempts with no model read"' <<<"$report" >&2
  # A context suffix such as [1m] is part of the request, not of the answer.
  model="$(sed -E 's#^[^/]*/##; s#\[.*##' <<<"$ROUTE")"
  jq -e --arg l "$LANE" --arg m "$model" '
    ((.requested_lanes | keys) - [$l] | length == 0) and
    ((.observed_models | keys | map(sub("\\[.*"; ""))) - ["", $m] | length == 0)' <<<"$report" >/dev/null || {
    echo "run-skill-cases: another lane or model answered: $(jq -c '{requested_lanes, observed_models}' <<<"$report")" >&2
    return 1; }
  jq '[.observed_models | to_entries[] | select(.key != "") | .value] | add // 0' <<<"$report"
}

main() {
  local url host seen cohort answered
  [[ "$ROUTE" =~ ^[A-Za-z0-9._-]+/[][A-Za-z0-9._:-]+$ ]] ||
    refuse "name the model with --route <provider>/<model>; without one the runner starts Claude"
  url="$(fno config get model_routing.providers 2>/dev/null |
    jq -r --arg p "${ROUTE%%/*}" '.[$p].base_url // ""')"
  host="$(sed -E 's#^[a-z]+://([^/:]+).*#\1#' <<<"$url")"
  [[ -n "$host" ]] || refuse "provider '${ROUTE%%/*}' has no base_url in config"
  on_our_network "$host" || refuse "'$ROUTE' answers from $host, which is not on our network"

  WORK="$(mktemp -d)"
  mkdir "$WORK/.fno"
  printf '[[routing.models]]\nname = "%s"\nharness = "claude"\nroute = "%s"\nmodel = "%s"\n' \
    "$LANE" "$ROUTE" "${ROUTE#*/}" >"$WORK/.fno/config.toml"
  cd "$WORK"
  export FNO_REPO_ROOT="$REPO"
  seen="$(fno config accounts route inventory --json 2>/dev/null |
    jq -r --arg n "$LANE" '[.models[] | select(.name == $n) | .route] | join(" ")')"
  [[ "$seen" == "$ROUTE" ]] || refuse "the private lane reads '$seen', not '$ROUTE'"
  # Any HTTP answer means up. This does not say which model is loaded.
  curl -s -m 5 -o /dev/null "$url" || { echo "run-skill-cases: not run: $host does not answer" >&2; return 3; }
  echo "route $ROUTE on $host"
  if (( CHECK )); then return 0; fi

  cohort="skill-cases-$(date -u +%Y%m%dT%H%M%S)${VARIANT:+-$VARIANT}"
  answered="$(run_cohort "$cohort-first" 1 --task "$FIRST")"
  if (( answered == 0 )); then
    echo "run-skill-cases: not run: no model could be read for the first case" >&2; return 3
  fi
  run_cohort "$cohort" "$REPEAT" >/dev/null
}

self_test() {
  local out rc fails=0
  WORK="$(mktemp -d)"
  cat >"$WORK/fno" <<'STUB'
#!/usr/bin/env bash
case "$*" in
  *"route inventory"*) route="$(sed -n 's/^route = "\(.*\)"/\1/p' .fno/config.toml)"
    echo "{\"models\":[{\"name\":\"claude-sonnet\",\"route\":\"\"},{\"name\":\"skill-cases\",\"route\":\"${STUB_ROUTE:-$route}\"}]}" ;;
  *model_routing.providers*) echo '{"mac":{"base_url":"http://mac:6464"},"lan":{"base_url":"http://192.168.1.9:6464/v1"},"cloud":{"base_url":"https://api.example.com/x"},"near":{"base_url":"http://10.example.com"}}' ;;
  *"evals run"*) echo "$PWD $*" >"$STUB_DIR/ran"; echo run >>"$STUB_DIR/count" ;;
  *--by-cohort*) printf '{"cohorts":{"%s":{"accepted":1,"scored":2,"requested_lanes":{"%s":2},"observed_models":{"":1%s}}}}' \
    "$(sed -E 's/.*--cohort ([^ ]+).*/\1/' "$STUB_DIR/ran")" "$STUB_LANE" "${STUB_MODEL:+,\"$STUB_MODEL\":1}" ;;
esac
STUB
  # shellcheck disable=SC2016
  printf '#!/usr/bin/env bash\nexit "${STUB_DOWN:-0}"\n' >"$WORK/curl"
  chmod +x "$WORK/fno" "$WORK/curl"
  want() { # label, exit, text, how many runs started, args...
    local label="$1" code="$2" text="$3" runs="$4"; shift 4
    : >"$WORK/count"; rc=0
    out="$(STUB_DIR="$WORK" PATH="$WORK:$PATH" bash "$SELF" "$@" 2>&1)" || rc=$?
    if [[ $rc -ne $code || "$out" != *"$text"* || "$(grep -c run "$WORK/count")" != "$runs" ]]; then
      printf 'self-test: FAIL: %s (exit %s, wanted %s, "%s" and %s runs)\n%s\n' "$label" "$rc" "$code" "$text" "$runs" "$out"; fails=1
    fi
  }
  export STUB_LANE=skill-cases STUB_MODEL=nemo STUB_ROUTE="" STUB_DOWN=0
  want "no route" 2 "starts Claude" 0
  want "a cloud route" 2 "not on our network" 0 --route cloud/nemo
  want "a public name that starts like a private address" 2 "not on our network" 0 --route near/nemo
  want "a provider with no address" 2 "no base_url" 0 --route zai/glm
  want "check starts nothing" 0 "route mac/nemo on mac" 0 --route mac/nemo --check
  want "a private address and a context suffix" 0 "on 192.168.1.9" 2 --route 'lan/nemo[1m]'
  want "one case first, then all" 0 "1 of 2 passed, 1 attempts with no model read" 2 --route mac/nemo
  if ! grep -q -- "--lane skill-cases .*--repeat 3 --workers 4 --yes" "$WORK/ran"; then echo "self-test: FAIL: run arguments: $(cat "$WORK/ran")"; fails=1; fi
  if [[ -d "$(cut -d' ' -f1 "$WORK/ran")" ]]; then echo "self-test: FAIL: the private lane folder is still there"; fails=1; fi
  STUB_DOWN=7 want "the host is down" 3 "not run: mac does not answer" 0 --route mac/nemo
  STUB_MODEL="" want "nobody could read the first answer" 3 "not run: no model could be read" 1 --route mac/nemo
  STUB_ROUTE=cloud/other want "another row wins the lane name" 2 "the private lane reads" 0 --route mac/nemo
  STUB_MODEL=claude-sonnet-5-5 want "another model answered" 1 "another lane or model answered" 1 --route mac/nemo
  STUB_LANE=claude-sonnet-5-5 want "another lane answered" 1 "another lane or model answered" 1 --route mac/nemo
  if (( fails )); then echo "self-test: FAILED"; return 1; fi
  echo "self-test: ok"
}

ROUTE="" REPEAT=3 WORKERS=4 VARIANT="" REF="" CHECK=0 MODE=main
while [[ $# -gt 0 ]]; do
  case "$1" in
    --route|--repeat|--workers|--variant|--ref)
      [[ $# -ge 2 ]] || refuse "$1 needs a value"
      case "$1" in
        --route) ROUTE="$2" ;; --repeat) REPEAT="$2" ;; --workers) WORKERS="$2" ;;
        --variant) VARIANT="$2" ;; --ref) REF="$2" ;;
      esac
      shift 2 ;;
    --check) CHECK=1; shift ;;
    --self-test) MODE=self_test; shift ;;
    -h|--help) sed -n '2,/^# Exit/p' "$SELF"; exit 0 ;;
    *) refuse "unknown argument $1" ;;
  esac
done
[[ -z "$VARIANT$REF" || ( -n "$VARIANT" && -n "$REF" ) ]] || refuse "--variant and --ref go together"
"$MODE"
