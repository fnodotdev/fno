#!/usr/bin/env bash
# tests/ci/test_release_leaf_door.sh
#
# The leaf-publish door (node x-aa46): a merged leaf change publishes its
# crate alone, without an fno release. Three contracts, each at its real
# boundary:
#   1. publish-crates.sh --leaves uploads exactly the self-versioned crates
#      whose manifest versions are unpublished, in loop order - never fno,
#      never the sync-version stamp, freshness in PR mode (no --include-fno).
#   2. crates-publish.yml exposes the door as workflow_dispatch behind the
#      release environment, with its own serialization guard.
#   3. bump-leaf-pins.sh rides a published leaf version onto the dependents'
#      pin lines, bumps fno-agent's own version when its manifest moved, and
#      never arms an auto-merge (main's ruleset requires the ci-required
#      aggregate, which a GITHUB_TOKEN PR cannot ever report).
# The stable path (fno in the loop, sync-version called) is owned by
# test_release_publish_order.sh; this file asserts its absence in leaf mode.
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

# ------------------------------------------------------- AC1: the --leaves loop
# One sandbox reused by both loop scenarios: the fake curl answers 404 for the
# crates named in PROBE_404 and 200 for everything else, so each scenario
# reruns the same script unmodified. sync-version.sh and
# check-publish-freshness.sh are recording stubs: the leaf contract is that
# the stamp never runs and freshness runs without --include-fno.
sb="$work/sandbox"
mkdir -p "$sb/scripts/release" "$sb/crates/fno-mail" "$sb/crates/fno-proto" \
  "$sb/crates/fno-agent" "$sb/crates/fno" "$sb/fakebin"
cp scripts/release/publish-crates.sh "$sb/scripts/release/"
sync_calls="$sb/sync-calls.log"
fresh_calls="$sb/fresh-calls.log"
printf '#!/usr/bin/env bash\necho sync-version "$@" >> "%s"\nexit 0\n' "$sync_calls" > "$sb/scripts/release/sync-version.sh"
printf '#!/usr/bin/env bash\necho freshness "$@" >> "%s"\nexit 0\n' "$fresh_calls" > "$sb/scripts/release/check-publish-freshness.sh"
printf '[package]\nname = "fno-mail"\nversion = "0.0.1"\n' > "$sb/crates/fno-mail/Cargo.toml"
printf '[package]\nname = "fno-proto"\nversion = "0.0.2"\n' > "$sb/crates/fno-proto/Cargo.toml"
printf '[package]\nname = "fno-agent"\nversion = "0.0.19"\nfno-mail = { path = "../fno-mail", version = "0.0.1" }\n' > "$sb/crates/fno-agent/Cargo.toml"
printf '[package]\nname = "fno"\nversion = "0.0.18"\nfno-mail = { path = "../fno-mail", version = "0.0.1" }\nfno-proto = { path = "../fno-proto", version = "0.0.2" }\n' > "$sb/crates/fno/Cargo.toml"

calls="$sb/cargo-calls.log"
cat > "$sb/fakebin/curl" <<EOF
#!/usr/bin/env bash
url="\${*: -1}"
crate_ver="\${url##*/crates/}"
crate="\${crate_ver%%/*}"
case " \${PROBE_404:-} " in
  *" \$crate "*) echo 404; exit 0 ;;
esac
echo 200
EOF
cat > "$sb/fakebin/cargo" <<'EOF'
#!/usr/bin/env bash
mp=""
prev=""
for a in "$@"; do
  [ "$prev" = "--manifest-path" ] && mp="$a"
  prev="$a"
done
basename "$(dirname "$mp")" >> "$CARGO_CALLS"
exit 0
EOF
chmod +x "$sb/fakebin/curl" "$sb/fakebin/cargo"

# run_leaves <outfile> <errfile>; VERSION stays unset on purpose: leaf mode
# must not require the release number.
run_leaves() {
  local out="$1" err="$2"
  env PATH="$sb/fakebin:$PATH" \
    DRY_RUN=false CARGO_CALLS="$calls" \
    CARGO_REGISTRY_TOKEN=fake-token CRATES_UA=test-agent \
    bash "$sb/scripts/release/publish-crates.sh" --leaves >"$out" 2>"$err"
}

# AC1-HP: fno-proto 0.0.2 is unpublished, fno-mail and fno-agent are published.
: > "$calls"
PROBE_404="fno-proto" run_leaves "$work/o" "$work/e"
check_rc "leaf mode exits 0" "$?" "0"
grep -q "^fno-proto$" "$calls"
check "the unpublished leaf uploads" $?
grep -q "^fno-mail$" "$calls" || grep -q "^fno-agent$" "$calls"
check_rc "published leaves skip (only fno-proto reaches cargo)" "$(grep -c . "$calls")" "1"
if grep -q "^fno$" "$calls"; then
  echo "  FAIL: the leaf loop must never publish fno"
  fails=$((fails + 1))
else
  echo "  ok: fno never reaches cargo in leaf mode"
fi

# AC1-ERR: fno's own manifest version also answers 404; the loop still must
# not carry it, and the stamp must not run.
: > "$calls"
: > "$sync_calls"
: > "$fresh_calls"
PROBE_404="fno-proto fno" run_leaves "$work/o2" "$work/e2"
check_rc "leaf mode exits 0 with fno unpublished too" "$?" "0"
if grep -q "^fno$" "$calls"; then
  echo "  FAIL: fno published despite 404 - leaf mode carried fno"
  fails=$((fails + 1))
else
  echo "  ok: an unpublished fno is still absent from the leaf loop"
fi
[ ! -s "$sync_calls" ]
check "leaf mode never runs the release stamp" $?
grep -q "freshness" "$fresh_calls" && ! grep -q -- "--include-fno" "$fresh_calls"
check "leaf freshness runs in PR mode (no --include-fno)" $?

# -------------------------------------------- AC2: the workflow_dispatch door
wf=".github/workflows/crates-publish.yml"
grep -q "workflow_dispatch:" "$wf"
check "the workflow exposes a dispatch trigger" $?
grep -q "dry_run:" "$wf"
check "the dispatch carries a dry_run input" $?
grep -q "publish-leaves:" "$wf"
check "the publish-leaves job exists" $?
sed -n '/^  publish-leaves:/,/^  [a-z]/p' "$wf" | grep -q "environment: release"
check "publish-leaves sits behind the release environment" $?
sed -n '/^  publish-leaves:/,/^  [a-z]/p' "$wf" | grep -q "github.event_name == 'workflow_dispatch'"
check "publish-leaves runs on dispatch only" $?
sed -n '/^  publish-leaves:/,/^  [a-z]/p' "$wf" | grep -q "publish-crates.sh --leaves"
check "publish-leaves calls the leaf mode" $?
grep -q "publish-leaves-" "$wf"
check "the dispatch job carries its own concurrency group" $?

# ------------------------------------------- AC3: the pin-follow ride script
# A REAL git fixture (init + bare origin) so the script's branch/commit/push
# flow runs for real; only curl (the registry probe) and gh (PR + status) are
# faked. The gh fake records every subcommand, which is how the no-auto-merge
# contract is asserted.
make_fixture() { # make_fixture <dir> <mail_pin> <proto_pin> <agent_ver>
  local d="$1" mail_pin="$2" proto_pin="$3" agent_ver="$4"
  mkdir -p "$d/crates/fno-mail" "$d/crates/fno-proto" "$d/crates/fno-agent" "$d/crates/fno" "$d/fakebin"
  printf '[package]\nname = "fno-mail"\nversion = "0.0.2"\n' > "$d/crates/fno-mail/Cargo.toml"
  printf '[package]\nname = "fno-proto"\nversion = "0.0.2"\n' > "$d/crates/fno-proto/Cargo.toml"
  printf '[package]\nname = "fno-agent"\nversion = "%s"\nfno-mail = { path = "../fno-mail", version = "%s" }\nfno-proto = { path = "../fno-proto", version = "%s", features = ["vt", "feed"] }\n' "$agent_ver" "$mail_pin" "$proto_pin" > "$d/crates/fno-agent/Cargo.toml"
  printf '[package]\nname = "fno"\nversion = "0.0.18"\nfno-mail = { path = "../fno-mail", version = "%s" }\nfno-proto = { path = "../fno-proto", version = "%s" }\n' "$mail_pin" "$proto_pin" > "$d/crates/fno/Cargo.toml"
  cp scripts/release/bump-leaf-pins.sh "$d/"
  fixture_default="main"
  git -C "$d" init -q
  git -C "$d" config user.email t@t && git -C "$d" config user.name t
  git -C "$d" branch -M "$fixture_default"
  git -C "$d" add -A && git -C "$d" commit -qm init
  git init -q --bare "$d/origin.git"
  git -C "$d" remote add origin "$d/origin.git"
  git -C "$d" push -q origin HEAD
}
gh_calls="$work/gh-calls.log"
cat > "$work/fake-gh" <<EOF
#!/usr/bin/env bash
echo gh "\$*" >> "$gh_calls"
case "\$*" in
  "pr create"*) echo "https://x/pull/7" ;;
  *) exit 0 ;;
esac
EOF
cp "$work/fake-gh" "$work/gh"
chmod +x "$work/gh"
cat > "$work/curl" <<'EOF'
#!/usr/bin/env bash
exit 0
EOF
# The bump fixture's curl always answers 200 (every leaf just published).
make_probe() { # <dir>
  printf '#!/usr/bin/env bash\necho 200\n' > "$1/fakebin/curl"
  chmod +x "$1/fakebin/curl"
}

# AC3-HP: fno and fno-agent pin 0.0.1 while fno-mail published 0.0.2.
fx="$work/fix1"
make_fixture "$fx" 0.0.1 0.0.1 0.0.19
make_probe "$fx"
: > "$gh_calls"
( cd "$fx" && env PATH="$fx/fakebin:$work:$PATH" GH_TOKEN=fake DEFAULT_BRANCH=main REPO_SLUG=test/fno bash bump-leaf-pins.sh >"$work/o4" 2>&1 )
check_rc "bump-leaf-pins exits 0 when pins lag" "$?" "0"
grep -q 'fno-mail = { path = "../fno-mail", version = "0.0.2" }' "$fx/crates/fno/Cargo.toml"
check "fno's fno-mail pin rides the published version" $?
grep -q 'fno-mail = { path = "../fno-mail", version = "0.0.2" }' "$fx/crates/fno-agent/Cargo.toml"
check "fno-agent's fno-mail pin rides the published version" $?
grep -q 'version = "0.0.2", features = \["vt", "feed"\]' "$fx/crates/fno-agent/Cargo.toml"
check "the pin rewrite keeps the features suffix" $?
grep -q '^version = "0.0.20"' "$fx/crates/fno-agent/Cargo.toml"
check "fno-agent's own version bumped one patch with its manifest" $?
git -C "$fx" symbolic-ref --short refs/remotes/origin/HEAD >/dev/null 2>&1
git -C "$fx" ls-remote --heads origin >/dev/null 2>&1
git -C "$fx" ls-remote --heads origin "refs/heads/leaf-pins/*" | grep -q leaf-pins
check "the bot branch pushed to origin" $?
git -C "$fx" show origin/main:crates/fno/Cargo.toml | grep -q 'version = "0.0.1"'
check "origin/main itself is untouched" $?
grep -q "gh pr create" "$gh_calls"
check "the pin PR was opened" $?
if grep -q "gh pr merge" "$gh_calls"; then
  echo "  FAIL: the pin follow armed an auto-merge (ci-required can never pass on a bot PR)"
  fails=$((fails + 1))
else
  echo "  ok: no auto-merge armed"
fi
grep -q "stacked-base-guard" "$gh_calls"
check "the stacked-base-guard context was stamped" $?

# AC3-ERR: pins already match -> no-op, no branch, no gh calls.
fx2="$work/fix2"
make_fixture "$fx2" 0.0.2 0.0.2 0.0.20
make_probe "$fx2"
: > "$gh_calls"
( cd "$fx2" && env PATH="$fx2/fakebin:$work:$PATH" GH_TOKEN=fake DEFAULT_BRANCH=main REPO_SLUG=test/fno bash bump-leaf-pins.sh >"$work/o5" 2>&1 )
check_rc "bump-leaf-pins exits 0 when pins match" "$?" "0"
git -C "$fx2" ls-remote --heads origin "refs/heads/leaf-pins/*" | grep -q leaf-pins
check_rc "no branch was created for a no-op" "$?" "1"
[ ! -s "$gh_calls" ]
check "no gh call ran for a no-op" $?

# Idempotence: a second run on the already-bumped fixture is a no-op too.
( cd "$fx" && env PATH="$fx/fakebin:$work:$PATH" GH_TOKEN=fake DEFAULT_BRANCH=main REPO_SLUG=test/fno bash bump-leaf-pins.sh >>"$work/o4" 2>&1 )
check_rc "a rerun on the bumped tree exits 0" "$?" "0"
if grep -c "gh pr create" "$gh_calls" | grep -qv "^1$"; then
  echo "  FAIL: the rerun opened a second PR"
  fails=$((fails + 1))
else
  echo "  ok: the rerun opened no second PR"
fi

if [ "$fails" -eq 0 ]; then
  echo "test_release_leaf_door: ALL PASS"
fi
exit "$fails"
