#!/usr/bin/env bash
# run-skill-cases.sh - run the twelve skill cases on a model on our own network.
#
# `fno doctor evals run` with no --lane starts Claude, which costs money, and a
# lane in the user's config is open to normal work too. So this door copies that
# config into a throwaway folder, adds one lane row and points only this run at
# the copy: no other process reads that row. It asks the spawn's own resolver for the address a worker
# gets, and refuses one that is not on our network. It runs one case first and
# reads which model answered. The rest starts only after that answer counts.
#
# Run: bash scripts/ops/run-skill-cases.sh --route <provider>/<model>
#          [--repeat 3] [--workers 4] [--variant v1 --ref <rev>] [--check]
#      bash scripts/ops/run-skill-cases.sh --self-test
#   --check   say whether the route is allowed, and start nothing
# The cases, the skills and the material come from HEAD of this checkout.
# Not seen here: a host on our network that forwards to a paid service.
# Exit: 0 done and every scored answer came from the named model,
#       2 usage or a refused route,
#       3 not run, or the answers do not count,
#       4 a partial run: some attempts got no grade, so it is no baseline.
set -euo pipefail

SELF="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/$(basename "${BASH_SOURCE[0]}")"
REPO="$(cd "$(dirname "$SELF")/../.." && pwd)"
BANK="$REPO/evals/fixtures/metrics/skill-cases/bank"
FIRST=skill-review-2
LANE=skill-cases
WORK=""
trap '[[ -z "$WORK" ]] || rm -rf "$WORK"' EXIT

refuse() { echo "run-skill-cases: refused: $*" >&2; exit 2; }
not_run() { echo "run-skill-cases: not run: $*" >&2; exit 3; }
partial() { echo "run-skill-cases: partial run: $*" >&2; exit 4; }

addresses() {
  perl -MSocket=getaddrinfo,getnameinfo,NI_NUMERICHOST,NI_NUMERICSERV,SOCK_STREAM -e '
    my ($err, @found) = getaddrinfo($ARGV[0], "", {socktype => SOCK_STREAM});
    for (@found) { my ($e, $ip) = getnameinfo($_->{addr}, NI_NUMERICHOST | NI_NUMERICSERV); print "$ip\n" }' "$1"
}

# Loopback, a private range, or the range a private overlay network uses.
is_private() {
  local private='^(127\.|10\.|192\.168\.|172\.(1[6-9]|2[0-9]|3[01])\.|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7])\.|::1$|f[cd][0-9a-f]{2}:|fe80:)'
  [[ "$1" =~ $private ]]
}

# The host must be readable and every address it resolves to must be private.
check_address() {
  local url="$1" host found ip
  local plain='^https?://([A-Za-z0-9.-]+)(:[0-9]+)?(/[^@]*)?$' quad='^(0|[1-9][0-9]{0,2})(\.(0|[1-9][0-9]{0,2})){3}$'
  [[ "$url" =~ $plain ]] || refuse "the worker's address has a form this check does not read"
  host="${BASH_REMATCH[1]}"
  if [[ "$host" =~ ^[0-9.]+$ || "$host" =~ ^0[xX] ]]; then
    [[ "$host" =~ $quad ]] || refuse "the worker's address hides its host in a number"
  fi
  found="$(addresses "$host")"
  [[ -n "$found" ]] || not_run "$host has no address"
  while IFS= read -r ip; do
    is_private "$ip" || refuse "the worker would call $host at $ip, which is not on our network"
  done <<<"$found"
}

# check_route <folder>: what a worker started from that folder would use. The
# key never leaves the pipe: only these names pass the filter.
check_route() {
  local env line value url="" model="${ROUTE#*/}"
  env="$( (cd "$1" && fno config accounts route env "$ROUTE" 2>/dev/null) |
    grep -E '^export (ANTHROPIC_BASE_URL|ANTHROPIC_([A-Z_]+_)?MODEL|CLAUDE_CODE_USE_[A-Z_]+)=' || true)"
  while IFS= read -r line; do
    line="${line#export }"
    value="${line#*=}"; value="${value#\'}"; value="${value%\'}"
    case "$line" in
      ANTHROPIC_BASE_URL=*) url="$value" ;;
      CLAUDE_CODE_USE_*) refuse "the route sets ${line%%=*}, so the address does not decide who answers" ;;
      *_MODEL=*) [[ "${value%%\[*}" == "${model%%\[*}" ]] || refuse "the route sets ${line%%=*} to another model" ;;
    esac
  done <<<"$env"
  [[ -n "$url" ]] || not_run "the route does not resolve; the reason is on stderr of 'fno config accounts route env $ROUTE >/dev/null'"
  check_address "$url"
  ADDRESS="$url"
}

# run_cohort <cohort> <repeat> <cases> [selection...]: run it, then say who
# answered. A baseline needs one grade for each case and repeat.
# A row with no usage has no transcript, so nobody can say which model wrote it.
run_cohort() {
  local cohort="$1" repeat="$2" want=$(($2 * $3)) report model
  shift 3
  fno doctor evals run --bank "$BANK" --lane "$LANE" --cohort "$cohort" --repeat "$repeat" \
    --workers "$WORKERS" ${VARIANT:+--variant "$VARIANT" --ref "$REF"} "$@" --yes ||
    not_run "'fno doctor evals run' refused with exit $?"
  report="$(fno doctor evals report --by-cohort --json | jq -c --arg c "$cohort" '.cohorts[$c] // empty')" ||
    not_run "the report of $cohort could not be read"
  [[ -n "$report" ]] || not_run "no rows for $cohort"
  # A context suffix such as [1m] is part of the request, not of the answer.
  model="$(sed -E 's#^[^/]*/##; s#\[.*##' <<<"$ROUTE")"
  jq -e --arg l "$LANE" --arg m "$model" '
    ((.requested_lanes | keys) - [$l] | length == 0) and
    ((.observed_models | keys | map(sub("\\[.*"; ""))) - ["", $m] | length == 0)' <<<"$report" >/dev/null ||
    not_run "another lane or model answered, so $cohort does not count: $(jq -c '{requested_lanes, observed_models}' <<<"$report")"
  jq -e '.scored > 0' <<<"$report" >/dev/null || not_run "no attempt of $cohort has a grade: $(jq -c .status_counts <<<"$report")"
  jq -e '.excluded.usage_missing == 0' <<<"$report" >/dev/null ||
    not_run "$(jq .excluded.usage_missing <<<"$report") graded answers of $cohort name no model, so it does not count"
  jq -e --argjson want "$want" '.scored >= $want' <<<"$report" >/dev/null ||
    partial "$(jq .scored <<<"$report") of $want attempts of $cohort got a grade: $(jq -c .status_counts <<<"$report")"
  jq -r --arg c "$cohort" '"\($c): \(.accepted) of \(.scored) graded answers passed, \(.attempts) attempts"' <<<"$report"
}

main() {
  local rev seen cohort code own
  [[ "$REPEAT" =~ ^[1-9][0-9]*$ && "$WORKERS" =~ ^[1-9][0-9]*$ ]] || refuse "--repeat and --workers need a number from 1"
  [[ "$ROUTE" =~ ^[A-Za-z0-9._-]+/[][A-Za-z0-9._:-]+$ ]] ||
    refuse "name the model with --route <provider>/<model>; without one the runner starts Claude"
  # No pipe: under pipefail a match in a large environment reads as a miss.
  [[ -z "${!CLAUDE_CODE_USE_*}" ]] || refuse "this shell sets ${!CLAUDE_CODE_USE_*}, and a worker inherits it"
  [[ -z "$(git -C "$REPO" status --porcelain -- evals/fixtures skills)" ]] ||
    refuse "evals/fixtures or skills has changes that are not in HEAD; commit them first"

  WORK="$(mktemp -d)"
  mkdir -p "$WORK/own" "$WORK/tree"
  own="$HOME/.fno/config.toml"
  [[ -z "${FNO_GLOBAL_SETTINGS_PATH:-}" ]] || own="$(dirname "$FNO_GLOBAL_SETTINGS_PATH")/config.toml"
  [[ ! -f "$own" ]] || { cat "$own"; echo; } >"$WORK/own/config.toml"
  printf '[[routing.models]]\nname = "%s"\nharness = "claude"\nroute = "%s"\nmodel = "%s"\n' \
    "$LANE" "$ROUTE" "${ROUTE#*/}" >>"$WORK/own/config.toml"
  export FNO_GLOBAL_SETTINGS_PATH="$WORK/own/settings.yaml"
  cd "$WORK"
  export FNO_REPO_ROOT="$REPO"
  seen="$(fno config accounts route inventory --json 2>/dev/null |
    jq -r --arg n "$LANE" '[.models[] | select(.name == $n) | .route] | join(" ")')" || seen=""
  [[ "$seen" == "$ROUTE" ]] || refuse "the private lane reads '$seen', not '$ROUTE'"

  # The spawn starts here, and its worker in a tree of the tested revision, so
  # the route is read from both places.
  check_route "$WORK"
  for rev in HEAD ${REF:+"$REF"}; do
    if [[ -n "$(git -C "$REPO" ls-tree "$rev" .fno)" ]]; then
      git -C "$REPO" archive "$rev" .fno | tar -xf - -C "$WORK/tree"
    fi
    check_route "$WORK/tree"
  done
  code="$(curl -s -m 5 -o /dev/null -w '%{http_code}' "$ADDRESS")" || not_run "the host does not answer"
  [[ "$code" != 3* ]] || refuse "the host answers with a redirect"
  echo "route $ROUTE is on our network"
  if (( CHECK )); then return 0; fi

  cohort="skill-cases-$(date -u +%Y%m%dT%H%M%S)${VARIANT:+-$VARIANT}"
  run_cohort "$cohort-first" 1 1 --task "$FIRST"
  run_cohort "$cohort" "$REPEAT" "$(find "$BANK" -name 'skill-*.yaml' | wc -l)"
}

self_test() {
  local out rc fails=0
  WORK="$(mktemp -d)"
  cat >"$WORK/fno" <<'STUB'
#!/usr/bin/env bash
case "$*" in
  *"route inventory"*) route="$(sed -n 's/^route = "\(.*\)"/\1/p' "$(dirname "$FNO_GLOBAL_SETTINGS_PATH")/config.toml" | tail -1)"
    echo "{\"models\":[{\"name\":\"claude-sonnet\",\"route\":\"\"},{\"name\":\"skill-cases\",\"route\":\"${STUB_ROUTE:-$route}\"}]}" ;;
  *"route env"*) model=nemo url=http://mac:6464
    case "$*" in
      *" lan/"*) url=http://192.168.1.9:6464/v1 ;;
      *" cloud/"*) url=https://api.example.com/x ;;
      *" login/"*) url=http://mac:x@api.example.com/v1 ;;
      *" quadlogin/"*) url=http://10.1.2.3:pw@api.example.com ;;
      *" number/"*) url=http://134744072/ ;;
      *" hex/"*) url=http://0x08.8.8.8/ ;;
      *" short/"*) url=http://10.1/ ;;
      *" word/"*) url=http://ai/ ;;
      *" mixed/"*) url=http://both/ ;;
      *" lost/"*) url=http://gone/ ;;
      *" moved/"*) [[ "$PWD" != */tree ]] || url=https://api.example.com ;;
      *" bedrock/"*) echo "export CLAUDE_CODE_USE_BEDROCK=1" ;;
      *" vertex/"*) echo "export CLAUDE_CODE_USE_VERTEX='1'" ;;
      *" tiers/"*) echo "export ANTHROPIC_DEFAULT_HAIKU_MODEL=other" ;;
      *" keyless/"*) echo "no API key" >&2; exit 1 ;;
    esac
    echo "export ANTHROPIC_AUTH_TOKEN=do-not-print"
    printf "export ANTHROPIC_BASE_URL='%s'\nexport ANTHROPIC_MODEL=%s\n" "$url" "$model" ;;
  *"evals run"*) echo "$PWD $*" >"$STUB_DIR/ran"; echo run >>"$STUB_DIR/count"; exit "${STUB_RUN:-0}" ;;
  *--by-cohort*) [[ -z "${STUB_NO_REPORT:-}" ]] || exit 2; printf '{"cohorts":{"%s":%s}}' "$(sed -E 's/.*--cohort ([^ ]+).*/\1/' "$STUB_DIR/ran")" "$STUB_REPORT" ;;
esac
STUB
  # shellcheck disable=SC2016
  printf '#!/usr/bin/env bash\nprintf "%%s" "${STUB_HTTP:-200}"\nexit "${STUB_DOWN:-0}"\n' >"$WORK/curl"
  cat >"$WORK/perl" <<'STUB'
#!/usr/bin/env bash
for host in "$@"; do :; done
case "$host" in
  mac) echo 100.64.1.2 ;; ai) echo 93.184.216.34 ;; both) printf '10.0.0.1\n93.184.216.34\n' ;; gone) ;;
  api.example.com) echo 93.184.216.35 ;; *) echo "$host" ;;
esac
STUB
  # shellcheck disable=SC2016
  printf '#!/usr/bin/env bash\ncase "$*" in *status*) printf "%%s" "$STUB_DIRTY" ;; esac\n' >"$WORK/git"
  chmod +x "$WORK"/{fno,curl,perl,git}
  want() { # label, exit, text, how many runs started, args...
    local label="$1" code="$2" text="$3" runs="$4"; shift 4
    : >"$WORK/count"; rc=0
    out="$(STUB_DIR="$WORK" PATH="$WORK:$PATH" bash "$SELF" "$@" 2>&1)" || rc=$?
    if [[ $rc -ne $code || "$out" != *"$text"* || "$out" == *do-not-print* || "$(grep -c run "$WORK/count")" != "$runs" ]]; then
      printf 'self-test: FAIL: %s (exit %s, wanted %s, "%s" and %s runs)\n%s\n' "$label" "$rc" "$code" "$text" "$runs" "$out"; fails=1
    fi
  }
  local good='{"attempts":37,"accepted":9,"scored":36,"requested_lanes":{"skill-cases":37},"observed_models":{"":1,"nemo":36},"status_counts":{"graded":36,"unavailable":1},"excluded":{"usage_missing":0}}'
  export STUB_REPORT="$good" STUB_ROUTE="" STUB_DOWN=0 STUB_HTTP=200 STUB_DIRTY=""
  want "no route" 2 "starts Claude" 0
  local away="not on our network" name
  want "a cloud address" 2 "$away" 0 --route cloud/nemo
  want "a bare word that is a public host" 2 "$away" 0 --route word/nemo
  want "a name with one public address" 2 "$away" 0 --route mixed/nemo
  want "a config in the worker's tree moves the route" 2 "$away" 0 --route moved/nemo
  for name in login quadlogin; do want "a login that looks like a host: $name" 2 "does not read" 0 --route $name/nemo; done
  for name in number hex short; do want "a host as a number: $name" 2 "in a number" 0 --route $name/nemo; done
  for name in bedrock vertex; do want "a service flag: $name" 2 "sets CLAUDE_CODE_USE_" 0 --route $name/nemo; done
  want "a tier with another model" 2 "to another model" 0 --route tiers/nemo
  CLAUDE_CODE_USE_VERTEX=1 want "a service flag in this shell" 2 "a worker inherits it" 0 --route mac/nemo
  CLAUDE_CODE_USE_BEDROCK=1 BIG="$(printf '%0100000d' 0)" want "the flag in a large environment" 2 "a worker inherits it" 0 --route mac/nemo
  want "a repeat of zero" 2 "a number from 1" 0 --route mac/nemo --repeat 0
  STUB_ROUTE=cloud/other want "another row wins the lane name" 2 "the private lane reads" 0 --route mac/nemo
  STUB_DIRTY=" M skills/x" want "a change that is not in HEAD" 2 "commit them first" 0 --route mac/nemo
  STUB_HTTP=302 want "a redirect" 2 "a redirect" 0 --route mac/nemo
  want "a route with no key" 3 "not run: the route does not resolve" 0 --route keyless/nemo
  want "a host with no address" 3 "not run: gone has no address" 0 --route lost/nemo
  STUB_DOWN=7 want "the host is down" 3 "not run: the host does not answer" 0 --route mac/nemo
  want "check starts nothing" 0 "is on our network" 0 --route mac/nemo --check
  want "a private address and a context suffix" 0 "9 of 36 graded" 2 --route 'lan/nemo[1m]'
  want "one case first, then all" 0 "9 of 36 graded answers passed, 37 attempts" 2 --route mac/nemo
  if ! grep -q -- "--lane skill-cases .*--repeat 3 --workers 4 --yes" "$WORK/ran"; then echo "self-test: FAIL: run arguments: $(cat "$WORK/ran")"; fails=1; fi
  if [[ -d "$(cut -d' ' -f1 "$WORK/ran")" ]]; then echo "self-test: FAIL: the private lane folder is still there"; fails=1; fi
  STUB_REPORT='{"attempts":72,"accepted":0,"scored":0,"requested_lanes":{"skill-cases":72},"observed_models":{"":72},"status_counts":{"unavailable":72},"excluded":{"usage_missing":0}}' \
    want "nothing ran" 3 "not run: no attempt" 1 --route mac/nemo
  STUB_REPORT="${good/\"usage_missing\":0/\"usage_missing\":1}" want "a graded answer with no model" 3 "name no model" 1 --route mac/nemo
  STUB_REPORT="${good/\"nemo\":36/\"nemo\":35,\"sonnet\":1}" want "another model answered" 3 "not run: another lane or model" 1 --route mac/nemo
  STUB_REPORT="${good/\"skill-cases\":37/\"sonnet\":37}" want "another lane answered" 3 "not run: another lane or model" 1 --route mac/nemo
  STUB_REPORT="${good/\"scored\":36/\"scored\":35}" want "one attempt short" 4 "partial run: 35 of 36" 2 --route mac/nemo
  STUB_RUN=1 want "the eval run refuses" 3 "refused with exit 1" 1 --route mac/nemo
  STUB_NO_REPORT=1 want "the report fails" 3 "could not be read" 1 --route mac/nemo
  if (( fails )); then echo "self-test: FAILED"; return 1; fi
  echo "self-test: ok"
}

ROUTE="" REPEAT=3 WORKERS=4 VARIANT="" REF="" CHECK=0 MODE=main ADDRESS=""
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
    -h|--help) sed -n '2,/^set -euo/p' "$SELF" | sed '$d'; exit 0 ;;
    *) refuse "unknown argument $1" ;;
  esac
done
[[ -z "$VARIANT$REF" || ( -n "$VARIANT" && -n "$REF" ) ]] || refuse "--variant and --ref go together"
"$MODE"
