#!/usr/bin/env bash
# tests/ci/test_release_publish_order.sh
#
# The publish-ordering law for stable releases: release.yml's publish job
# ships the GitHub Release and the tap BEFORE the crates.io leg, and a
# registry size refusal (413 Payload Too Large, the crates.io 10 MiB cap)
# warns and names the skipped crate instead of failing the run. A crate
# that pins a skipped sibling skips with its own warning, since cargo
# cannot resolve a version the index does not hold. Every other publish
# error still fails. The crates.io loop (scripts/release/publish-crates.sh)
# runs against fake curl/cargo in a throwaway skeleton; release.yml is
# only read.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)"

root="$(pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

fails=0
check() {
  if [ "$2" = "0" ]; then
    echo "  ok: $1"
  else
    echo "  FAIL: $1"
    fails=$((fails + 1))
  fi
}
check_rc() { # check_rc <desc> <actual> <expected>
  if [ "$2" -eq "$3" ]; then
    echo "  ok: $1"
  else
    echo "  FAIL: $1 (got exit $2, want $3)"
    fails=$((fails + 1))
  fi
}

# ------------------------------------------------------------- AC1: step order
rel_line="$(grep -n 'name: GitHub Release and tag' .github/workflows/release.yml | cut -d: -f1)"
crates_line="$(grep -n 'name: crates.io (stable only)' .github/workflows/release.yml | cut -d: -f1)"
[ -n "$rel_line" ] && [ -n "$crates_line" ]
check "both publish step names appear in release.yml" $?
[ "$rel_line" -lt "$crates_line" ]
check "GitHub Release and tag precedes crates.io (stable only)" $?

# --------------------------------------------------------- sandbox + fake bins
# One skeleton reused by every scenario: the two release scripts the
# publish leg calls are stubbed no-ops (they are tested elsewhere), and
# the fake bins read FAIL_413 / FAIL_500 (space-separated crate names) so
# each scenario reruns the same script unmodified.
sb="$work/sandbox"
mkdir -p "$sb/scripts/release" "$sb/crates/fno-mail" "$sb/crates/fno-proto" \
  "$sb/crates/fno-agent" "$sb/crates/fno" "$sb/fakebin"
cp scripts/release/publish-crates.sh "$sb/scripts/release/"
printf '#!/usr/bin/env bash\nexit 0\n' > "$sb/scripts/release/sync-version.sh"
printf '#!/usr/bin/env bash\nexit 0\n' > "$sb/scripts/release/check-publish-freshness.sh"
printf '[package]\nname = "fno-mail"\nversion = "0.0.1"\n' > "$sb/crates/fno-mail/Cargo.toml"
printf '[package]\nname = "fno-proto"\nversion = "0.0.1"\n' > "$sb/crates/fno-proto/Cargo.toml"
printf '[package]\nname = "fno-agent"\nversion = "0.0.18"\nfno-mail = { path = "../fno-mail", version = "0.0.1" }\n' > "$sb/crates/fno-agent/Cargo.toml"
printf '[package]\nname = "fno"\nversion = "0.0.18"\nfno-mail = { path = "../fno-mail", version = "0.0.1" }\nfno-proto = { path = "../fno-proto", version = "0.0.1" }\nfno-agent = { path = "../fno-agent", version = "0.0.18" }\n' > "$sb/crates/fno/Cargo.toml"

calls="$sb/cargo-calls.log"
cat > "$sb/fakebin/curl" <<EOF
#!/usr/bin/env bash
url="\${*: -1}"
crate_ver="\${url##*/crates/}"
crate="\${crate_ver%%/*}"
case " \${FAIL_413:-} \${FAIL_500:-} " in
  *" \$crate "*) echo 404; exit 0 ;;
esac
case "\$url" in
  */crates/fno-mail/*|*/crates/fno-proto/*) echo 200 ;;
  *) echo 404 ;;
esac
EOF
cat > "$sb/fakebin/cargo" <<EOF
#!/usr/bin/env bash
mp=""
prev=""
for a in "\$@"; do
  [ "\$prev" = "--manifest-path" ] && mp="\$a"
  prev="\$a"
done
crate="\$(basename "\$(dirname "\$mp")")"
echo "\$crate" >> "$calls"
case " \${FAIL_500:-} " in
  *" \$crate "*)
    echo "error: failed to publish \$crate v1 to registry at https://crates.io" >&2
    echo "  the remote server responded with an error (status 500 Internal Server Error)" >&2
    exit 1 ;;
esac
case " \${FAIL_413:-} " in
  *" \$crate "*)
    echo "    Uploading \$crate v1"
    echo "error: failed to publish \$crate v1 to registry at https://crates.io" >&2
    echo "  the remote server responded with an error (status 413 Payload Too Large): max upload size is: 10485760" >&2
    exit 1 ;;
esac
echo "    Uploading \$crate v1"
exit 0
EOF
chmod +x "$sb/fakebin/curl" "$sb/fakebin/cargo"

# run_publish <outfile> <errfile>; the fake-bin dir rides PATH.
run_publish() {
  local out="$1" err="$2"
  env PATH="$sb/fakebin:$PATH" \
    CHANNEL=stable VERSION=0.0.18 TAG=v0.0.18 DRY_RUN=false \
    CARGO_REGISTRY_TOKEN=fake-token CRATES_UA=test-agent \
    bash "$sb/scripts/release/publish-crates.sh" >"$out" 2>"$err"
}

# ------------------------------ AC2: the 413 refusal warns and names the crate
: > "$calls"
FAIL_413="fno-agent" run_publish "$work/o" "$work/e"
rc=$?
check_rc "a 413 on fno-agent does not fail the run" "$rc" "0"
grep -q "fno-agent 0.0.18 skipped" "$work/o" && grep -q "Payload Too Large" "$work/o"
check "the warning names the skipped crate and the cause" $?
grep -q "crates.io publish skipped: fno-agent" "$work/o"
check "the summary names the skipped crate" $?
grep -q "fno-mail 0.0.1 is already on crates.io - skipping" "$work/o"
check "published siblings still probe as already-published skips" $?
grep -q "fno 0.0.18 skipped: its pinned dependency fno-agent" "$work/o"
check "fno skips with the dependency warning (it pins fno-agent)" $?
if grep -q "^fno$" "$calls"; then
  echo "  FAIL: fno must not reach cargo when its fno-agent pin is unpublished"
  fails=$((fails + 1))
else
  echo "  ok: fno never reaches cargo after the fno-agent skip"
fi
[ "$(grep -c '^fno-agent$' "$calls")" = "1" ]
check "fno-agent is attempted exactly once, then skipped" $?

# --------------------- AC3: a crate pinning the skipped sibling skips cleanly
: > "$calls"
FAIL_413="fno-mail" run_publish "$work/o2" "$work/e2"
rc=$?
check_rc "a 413 on fno-mail does not fail the run" "$rc" "0"
grep -q "fno-mail 0.0.1 skipped" "$work/o2"
check "the 413 warning names fno-mail" $?
grep -q "fno-agent 0.0.18 skipped: its pinned dependency fno-mail" "$work/o2"
check "fno-agent skips with the dependency warning" $?
grep -q "fno 0.0.18 skipped: its pinned dependency fno-" "$work/o2"
check "fno skips with the dependency warning (it pins a skipped crate)" $?
if grep -q "^fno-agent$" "$calls"; then
  echo "  FAIL: a dependency-blocked crate must not reach cargo"
  fails=$((fails + 1))
else
  echo "  ok: no cargo upload is attempted for the dependency-blocked crate"
fi
[ "$(grep -c . "$calls")" = "1" ]
check "only the first crate reaches cargo before the dep skips" $?

# ------------------------------------- AC4: every other failure still fails
: > "$calls"
FAIL_500="fno-mail" run_publish "$work/o3" "$work/e3"
rc=$?
check_rc "a non-size publish failure still fails the run" "$rc" "1"
if grep -q "Payload Too Large" "$work/o3"; then
  echo "  FAIL: no size-skip warning may appear on an unrelated failure"
  fails=$((fails + 1))
else
  echo "  ok: no size-skip warning appears on an unrelated failure"
fi
grep -q "status 500 Internal Server Error" "$work/o3"
check "the original failure text reaches the run log" $?

# ------------- AC5: a dependent's pin must match the sub-crate's manifest
# A loose or stale pin would publish fno against an older registry copy of
# the sub-crate. The stable leg refuses before any upload.
cp "$sb/crates/fno/Cargo.toml" "$work/fno-good.toml"
printf '[package]\nname = "fno"\nversion = "0.0.18"\nfno-mail = { path = "../fno-mail", version = "0.0.1" }\nfno-proto = { path = "../fno-proto", version = "0.0" }\n' > "$sb/crates/fno/Cargo.toml"
: > "$calls"
run_publish "$work/o4" "$work/e4"
rc=$?
check_rc "a pin that differs from the sub-crate's manifest fails the stable leg" "$rc" "1"
grep -q "fno pins fno-proto 0.0 but crates/fno-proto reads 0.0.1" "$work/o4" "$work/e4"
check "the refusal names the dependent, the pin and the manifest version" $?
[ ! -s "$calls" ]
check "no crate reaches cargo when a pin mismatches" $?
cp "$work/fno-good.toml" "$sb/crates/fno/Cargo.toml"

# ------------ AC6: pending-subcrates.sh names each unpublished sub-crate
# The rc resolve step reads this list to mark a required patch release.
cp scripts/release/pending-subcrates.sh "$sb/scripts/release/"
run_pending() { # run_pending <outfile>; PROBE_404 names the unpublished crates
  env PATH="$sb/fakebin:$PATH" CRATES_UA=test-agent \
    bash "$sb/scripts/release/pending-subcrates.sh" >"$1" 2>/dev/null
}
cat > "$sb/fakebin/curl" <<'EOF'
#!/usr/bin/env bash
url="${*: -1}"
crate_ver="${url##*/crates/}"
crate="${crate_ver%%/*}"
case " ${PROBE_404:-} " in
  *" $crate "*) echo 404; exit 0 ;;
esac
case " ${PROBE_DOWN:-} " in
  *" $crate "*) printf 000; exit 6 ;;
esac
echo 200
EOF
PROBE_404="fno-proto" run_pending "$work/p1"
check_rc "the probe exits 0 with a pending sub-crate" "$?" "0"
[ "$(cat "$work/p1")" = "fno-proto 0.0.1" ]
check "only the unpublished sub-crate is listed, with its manifest version" $?
PROBE_404="fno-mail fno-proto fno-agent fno" run_pending "$work/p2"
[ "$(tr '\n' ' ' < "$work/p2")" = "fno-mail 0.0.1 fno-proto 0.0.1 fno-agent 0.0.18 " ]
check "fno-agent marks a required patch release beside the other sub-crates; fno never does" $?
PROBE_404="" run_pending "$work/p3"
[ ! -s "$work/p3" ]
check "every sub-crate published reads as an empty list" $?
PROBE_DOWN="fno-mail" run_pending "$work/p4"
check_rc "a curl transport failure does not fail the probe" "$?" "0"
[ "$(cat "$work/p4")" = "fno-mail 0.0.1" ]
check "an unanswered probe counts the sub-crate as unpublished" $?

# ---------- AC7: the crates come from the release commit, whatever main holds
# release.yml's own step scripts, against a candidate that main has passed.
# publish-crates.sh is a recorder: it names the tree it was run from.
step() { # step <name> <key>: that step's `run` script, or its `if` line
  awk -v name="      - name: $1" -v key="        $2: " '
    index($0, "      - name: ") == 1 { on = index($0, name) == 1; block = 0; next }
    !on { next }
    index($0, key) == 1 {
      if (key ~ /run/ && $0 ~ /\|$/) { block = 1; next }
      print substr($0, length(key) + 1); next
    }
    block && $0 != "" && $0 !~ /^          / { block = 0 }
    block { print substr($0, 11) }
  ' .github/workflows/release.yml
}
step "Stamp the stable" run > "$work/stamp-step.sh"
step "crates.io" run > "$work/crates-step.sh"
[ -s "$work/stamp-step.sh" ] && [ -s "$work/crates-step.sh" ]
check "the two step scripts are readable" $?
crates_if="$(step crates.io if)"

ws="$work/ws"
mkdir -p "$ws/scripts/release" "$ws/.claude-plugin"
cp scripts/release/candidate-sha.sh "$ws/scripts/release/"
printf '{"plugins":[{"name":"fno","source":{"ref":"v0.0.17"}},{"name":"buddy","source":{"ref":"main"}}]}\n' > "$ws/.claude-plugin/marketplace.json"
cat > "$ws/scripts/release/sync-version.sh" <<'EOF'
#!/usr/bin/env bash
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
[ "$1" = "--check" ] || echo "$1" > version
EOF
cat > "$ws/scripts/release/publish-crates.sh" <<'EOF'
#!/usr/bin/env bash
cd "$(dirname "${BASH_SOURCE[0]}")/../.."
echo "$(cat source) $(cat version) $(git rev-parse HEAD)" > "$RECORD"
EOF
# The real stamp step shells out to this one; its own content is proven by
# scripts/ci/check-plugin-hooks.sh and the real-install harness, not here.
# This order test only needs the call to succeed with a tree the stamp
# worktree's own repo already holds.
cat > "$ws/scripts/release/build-plugin-payload.sh" <<'EOF'
#!/usr/bin/env bash
echo "{\"payload_tree\":\"$(git write-tree)\"}"
EOF
g() { git -C "$ws" "$@"; }
g init -q -b main
g config user.name t
g config user.email t@example.invalid
echo candidate > "$ws/source"; echo 0.0.17 > "$ws/version"
g add -A; g commit -qm candidate
sha="$(g rev-parse HEAD)"
echo newer-main > "$ws/source"
g commit -qam "main moves on"

run_step() { # run_step <script> <runner-temp>; the crates step reads the stamp step's outputs
  mkdir -p "$2"
  (cd "$ws" && env RUNNER_TEMP="$2" GITHUB_OUTPUT="$2/out" GITHUB_ENV="$2/env" RECORD="$2/record" \
    CHANNEL=stable VERSION=0.0.18 TAG=v0.0.18 SHA="$sha" DRY_RUN=false \
    TREE="$(sed -n 's/^tree=//p' "$2/out" 2>/dev/null)" bash "$1" >/dev/null 2>&1)
}
run_step "$work/stamp-step.sh" "$work/run1"
target="$(sed -n 's/^target=//p' "$work/run1/out")"
# What the pin and version-sync steps do to the job's checkout.
g checkout -qb version-sync/v0.0.18 main
run_step "$work/crates-step.sh" "$work/run1"
[ "$(cat "$work/run1/record" 2>/dev/null)" = "candidate 0.0.18 $target" ]
check "the crates come from the stamped candidate after another step moved the checkout" $?

g tag v0.0.18 "$target"
g worktree remove --force "$work/run1/stamp" 2>/dev/null
run_step "$work/stamp-step.sh" "$work/run2"
run_step "$work/crates-step.sh" "$work/run2"
[ "$(cat "$work/run2/record" 2>/dev/null)" = "candidate 0.0.18 $target" ]
check "a re-run that finds the tag publishes the tagged tree" $?

case "$crates_if" in
  *"!cancelled()"*"steps.release.outcome == 'success'"*) true ;;
  *) false ;;
esac
check "the crates wait for the release step, and for no step after it" $?
case "$(step "Stamp the stable" if)" in *dry_run* | "") false ;; *) true ;; esac
check "a dry run stamps the candidate too" $?

# The rc is stamped like the stable, and its own catalog serves its own tree.
catalog_source() { git -C "$ws" show "$1:.claude-plugin/marketplace.json" | jq -c '.plugins[] | select(.name == "fno") | .source'; }
[ "$(catalog_source "$target")" = '{"ref":"v0.0.17"}' ]
check "a stable stamp leaves the catalog alone" $?
mkdir -p "$work/run3"
(cd "$ws" && env RUNNER_TEMP="$work/run3" GITHUB_OUTPUT="$work/run3/out" GITHUB_ENV="$work/run3/env" \
  CHANNEL=rc VERSION=0.0.19rc1 TAG=v0.0.19rc1 SHA="$sha" bash "$work/stamp-step.sh" >/dev/null 2>&1)
rc_target="$(sed -n 's/^target=//p' "$work/run3/out")"
[ "$(catalog_source "$rc_target")" = '"./plugin-dist/fno"' ] &&
  [ -n "$(git -C "$ws" ls-tree "$rc_target" plugin-dist)" ]
check "an rc stamp carries the payload and a catalog that serves it" $?
[ "$(git -C "$ws" show "$rc_target:.claude-plugin/marketplace.json" | jq -c '[.name, [.plugins[].name]]')" = '["fno-rc",["fno"]]' ]
check "an rc catalog is named fno-rc and lists only fno" $?
g tag stamped-probe "$rc_target"
[ "$(cd "$ws" && bash scripts/release/candidate-sha.sh stamped-probe)" = "$sha" ]
check "a stamped candidate tag reads as its main commit" $?
g tag bare-probe "$sha"
[ "$(cd "$ws" && bash scripts/release/candidate-sha.sh bare-probe)" = "$sha" ]
check "an unstamped candidate tag reads as its own commit" $?
g tag -d stamped-probe bare-probe >/dev/null
case "$(step "Stamp the stable" if)" in *"'rc'"*) true ;; *) false ;; esac
check "the stamp step runs for a candidate" $?

# ------- AC8: an rc puts its candidate on a branch before it publishes
# GITHUB_TOKEN may push a commit only while some branch holds each of its
# workflow files as they are. The stable tag comes days later, when main can
# have moved on, so the candidate's own branch has to hold them by then.
step "GitHub Release and tag" run > "$work/release-step.sh"
git init -q --bare "$work/origin.git"
g remote add origin "$work/origin.git"
cat > "$sb/fakebin/gh" <<EOF
#!/usr/bin/env bash
[ "\$1 \$2" = "release view" ] && exit 1
echo "\$1 \$2 \$3 branch=\$(git -C "$work/origin.git" rev-parse -q --verify "refs/heads/release/\$3")" >> "$work/gh-calls"
while [ \$# -gt 0 ]; do
  [ "\$1" = "--generate-notes" ] && [ -n "\${STABLE:-}" ] && echo generate-notes >> "$work/gh-calls"
  [ "\$1" = "--notes-file" ] && echo "notes: \$(cat "\$2")" >> "$work/gh-calls"
  shift
done
EOF
chmod +x "$sb/fakebin/gh"
release() { # release <channel> <tag> <sha> [dry_run] [stamp]
  : > "$work/gh-calls"
  (cd "$ws" && env PATH="$sb/fakebin:$PATH" CHANNEL="$1" TAG="$2" SHA="$3" \
    VERSION="${2#v}" RUNNER_TEMP="$work" STABLE="$([ "$1" = stable ] && echo 1)" \
    REQUIRED="" DRY_RUN="${4:-false}" STAMP_TARGET="${5:-}" bash "$work/release-step.sh" >"$work/release-out" 2>&1)
}
heads() { git -C "$work/origin.git" for-each-ref --format='%(refname:strip=2) %(objectname)' refs/heads; }
release rc v0.0.19rc1 "$sha" true
[ -z "$(git -C "$work/origin.git" for-each-ref)" ]
check "a dry run pushes nothing" $?
release rc v0.0.19rc1 "$sha" false "$rc_target"
[ "$(cat "$work/gh-calls")" = "release create v0.0.19rc1 branch=$sha" ]
check "the branch holds the candidate when the rc is published" $?
[ "$(git -C "$work/origin.git" rev-parse -q --verify refs/tags/v0.0.19rc1)" = "$rc_target" ]
check "the rc tag points at the stamp commit" $?
newer="$(g rev-parse main)"
release rc v0.0.19rc2 "$newer"
release rc v0.0.20rc1 "$newer"
heads | grep -qx "release/v0.0.19rc1 $sha"
check "a newer candidate leaves the waiting one its branch" $?
printf 'echo "written notes $1"\n' > "$ws/scripts/release/release-notes.sh"
release stable v0.0.19 "$sha"
[ "$(git -C "$work/origin.git" rev-parse -q --verify refs/tags/v0.0.19)" = "$sha" ] &&
  [ "$(heads)" = "release/v0.0.20rc1 $newer" ]
check "the stable tag clears its own candidates' branches, and no other" $?
grep -q "^notes: written notes 0.0.19$" "$work/gh-calls" && ! grep -q generate-notes "$work/gh-calls"
check "the stable publishes the written notes, not the commit list" $?
printf 'exit 1\n' > "$ws/scripts/release/release-notes.sh"
release stable v0.0.20 "$sha"
[ $? -ne 0 ] && ! git -C "$work/origin.git" rev-parse -q --verify refs/tags/v0.0.20 >/dev/null
check "a stable with no notes pushes no tag" $?

# A refused branch stops the rc before any tag, and refuses the stable before the
# builds. Both name the push, and that push is what lets the release go on.
step "Refuse a stable whose candidate has no branch" run > "$work/branch-step.sh"
[ -s "$work/branch-step.sh" ]
check "the stable's branch check is readable" $?
branch_line="$(grep -n 'name: Refuse a stable whose candidate has no branch' .github/workflows/release.yml | cut -d: -f1)"
[ "${branch_line:-99999}" -lt "$(grep -n '^  binaries:' .github/workflows/release.yml | cut -d: -f1)" ]
check "the branch check runs before the builds" $?
branch_check() { # branch_check <sha>
  (cd "$ws" && env SHA="$1" bash "$work/branch-step.sh" >"$work/branch-out" 2>&1)
}
mkdir -p "$work/origin.git/hooks"
printf '#!/bin/sh\nexit 1\n' > "$work/origin.git/hooks/pre-receive"
chmod +x "$work/origin.git/hooks/pre-receive"
release rc v0.0.21rc1 "$sha" false "$rc_target"
check_rc "a refused branch stops the rc" "$?" "1"
[ ! -s "$work/gh-calls" ] && ! git -C "$work/origin.git" rev-parse -q --verify refs/tags/v0.0.21rc1 >/dev/null
check "a refused branch leaves no tag and no release" $?
push="git push origin ${sha}:refs/heads/release/v0.0.21rc1"
grep "^::error::" "$work/release-out" | grep -qF "$push"
check "the rc refusal prints the push command" $?
g tag v0.0.21rc1 "$sha"
branch_check "$sha"
check_rc "a stable whose candidate has no branch is refused" "$?" "1"
grep "^::error::" "$work/branch-out" | grep -qF "$push"
check "the refusal prints the same push command" $?
rm "$work/origin.git/hooks/pre-receive"
(cd "$ws" && $push 2>/dev/null) && branch_check "$sha"
check_rc "the printed push lets the stable go on" "$?" "0"
g tag v0.0.22rc1 "$rc_target"
git -C "$work/origin.git" update-ref -d refs/heads/release/v0.0.21rc1
branch_check "$sha"
grep -qF "v0.0.22rc1 has no branch" "$work/branch-out"
check "a stamped candidate is found by its main commit" $?
g tag -d v0.0.22rc1 >/dev/null
(cd "$ws" && $push 2>/dev/null)
branch_check "$target"
[ $? -eq 1 ] && grep -q "is not a candidate" "$work/branch-out"
check "a commit that is no candidate is told to cut one" $?
g remote set-url origin "$work/no-such.git"
branch_check "$sha"
[ $? -ne 0 ] && ! grep -q "has no branch" "$work/branch-out"
check "an origin that does not answer is not read as a missing branch" $?

# ------------------------------------- a newer stable replaces a waiting run
# A fake gh serves five runs. Run 5 is this run. Run 1 waits on release, run 2
# waits on another environment, run 3 lists as waiting but re-reads as
# in_progress, run 6 is newer than this run. Only run 1 may be cancelled, and no call may
# write to a deployment.
cw="$work/cw"
mkdir -p "$cw/bin"
cat > "$cw/bin/gh" <<'GHEOF'
#!/usr/bin/env bash
echo "$*" >> "$CW_CALLS"
case "$*" in
  "run list "*) printf '1\n2\n3\n6\n5\n' ;;
  "api repos/o/r/actions/runs/1/pending_deployments "*|"api repos/o/r/actions/runs/3/pending_deployments "*) echo release ;;
  "api repos/o/r/actions/runs/2/pending_deployments "*) echo staging ;;
  "api repos/o/r/actions/runs/1 "*) echo waiting ;;
  "api repos/o/r/actions/runs/3 "*) echo in_progress ;;
  "run cancel "*) exit 0 ;;
  *) echo "unexpected gh call: $*" >&2; exit 9 ;;
esac
GHEOF
chmod +x "$cw/bin/gh"
run_cw() { # run_cw <script>
  : > "$cw/calls"
  PATH="$cw/bin:$PATH" CW_CALLS="$cw/calls" REPO=o/r OWN_RUN_ID=5 bash "$1" > "$cw/out" 2>&1
}
run_cw scripts/release/cancel-waiting-stable.sh
[ "$(grep -c '^run cancel ' "$cw/calls")" -eq 1 ] && grep -q '^run cancel 1 ' "$cw/calls" \
  && grep -qx 'cancelled waiting stable run 1, replaced by 5' "$cw/out" \
  && grep -q 'skip run 2' "$cw/out" && grep -q 'skip run 3: status re-read as in_progress' "$cw/out" \
  && grep -q 'skip run 6' "$cw/out" && grep -q 'skip run 5' "$cw/out"
check "a newer stable cancels only an older run waiting on the release approval" $?
! grep -qE -- 'POST|-X|--method|review|approve|-f |--field' "$cw/calls"
check "the cancel script never writes to a deployment" $?
sed 's/cancel "\$id"/cancel 3/' scripts/release/cancel-waiting-stable.sh > "$cw/bad.sh"
run_cw "$cw/bad.sh"
! { [ "$(grep -c '^run cancel ' "$cw/calls")" -eq 1 ] && grep -q '^run cancel 1 ' "$cw/calls"; }
check "a script that cancels run 3 fails the replace test" $?

if [ "$fails" -eq 0 ]; then
  echo "test_release_publish_order: ALL PASS"
fi
exit "$fails"
