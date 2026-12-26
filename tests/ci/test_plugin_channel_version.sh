#!/usr/bin/env bash
# tests/ci/test_plugin_channel_version.sh
#
# Table test for the plugin channels: the marketplace entries pin their refs
# and carry no version field (tasks 3.1/3.2), and plugin-version.sh's channel
# detection plus spelling-tolerant version match behave for every channel
# form postinstall.sh can meet (task 3.3). The real checkout is only read.
set -uo pipefail
cd "$(git rev-parse --show-toplevel)"

root="$(pwd)"
fails=0
ok() { echo "  ok: $1"; }
bad() { echo "  FAIL: $1"; fails=$((fails + 1)); }
check() { if [ "$2" = "0" ]; then ok "$1"; else bad "$1"; fi; }

# shellcheck disable=SC1091
source scripts/release/plugin-version.sh

# ---------------------------------------------------------- channel detection
expect_channel() { # expect_channel <version> <want>
  got="$(plugin_channel "$1")"
  [ "$got" = "$2" ]
}
expect_channel 0.4.0 stable; check "0.4.0 detects stable" $?
expect_channel 0.4.0rc1 rc; check "0.4.0rc1 detects rc" $?
expect_channel 0.4.0rc2 rc; check "0.4.0rc2 detects rc" $?
expect_channel 0.4.0-rc.1 rc; check "semver 0.4.0-rc.1 detects rc" $?
expect_channel 0.4.0.dev20260925 nightly; check "PEP 440 dev detects nightly" $?
expect_channel 0.4.0-dev.20260925 nightly; check "semver dev detects nightly" $?

# ------------------------------------------------------- spelling-tolerant match
expect_match() { # expect_match <installed> <declared> <want: 0 match | 1 no>
  plugin_version_matches "$1" "$2"
  [ "$?" = "$3" ]
}
expect_match 0.4.0 0.4.0 0; check "stable matches itself" $?
expect_match 0.4.0rc1 0.4.0rc1 0; check "rc matches itself" $?
expect_match 0.4.0rc1 0.4.0-rc.1 0; check "PEP 440 rc matches semver rc" $?
expect_match 0.4.0.dev20260925 0.4.0-dev.20260925 0; check "PEP 440 dev matches semver dev" $?
expect_match 0.3.1 0.4.0 1; check "an older release never matches" $?
expect_match 0.0.0 0.4.0 1; check "the 0.0.0 placeholder never matches" $?
expect_match "" 0.4.0 1; check "an unresolved install never matches" $?
expect_match 0.4.0rc1 0.4.0 1; check "an rc never satisfies a stable plugin" $?
expect_match 0.4.0.dev20260924 0.4.0-dev.20260925 1; check "yesterday's nightly never matches today's" $?

# ------------------------------------------------------------ platform regex
[ "$(plugin_wheel_platform Darwin arm64)" = "macosx.*arm64" ]; check "darwin arm64 wheel regex" $?
[ "$(plugin_wheel_platform Darwin x86_64)" = "macosx.*x86_64" ]; check "darwin x86_64 wheel regex" $?
[ "$(plugin_wheel_platform Linux x86_64)" = "manylinux.*x86_64" ]; check "linux x86_64 wheel regex" $?
[ "$(plugin_wheel_platform Linux aarch64)" = "manylinux.*aarch64" ]; check "linux aarch64 wheel regex" $?
[ -z "$(plugin_wheel_platform MINGW_NT x86_64)" ]; check "an unsupported platform has no pattern" $?
printf 'fno-0.4.0.dev20260925-py3-none-macosx_11_0_arm64.whl' | python3 -c 'import re,sys; sys.exit(0 if re.search("macosx.*arm64", sys.stdin.read()) else 1)'
check "the darwin arm64 regex matches a real wheel filename" $?

# ------------------------------------------------- marketplace + plugin shape
python3 - <<'PY' || fails=$((fails + 1))
import json, sys

with open(".claude-plugin/marketplace.json") as fh:
    marketplace = json.load(fh)
entries = {p["name"]: p for p in marketplace["plugins"]}

fail = []
if "fno-nightly" in entries:
    fail.append("fno-nightly entry still listed; the nightly plugin channel is retired")
if marketplace.get("renames", {}).get("fno-nightly", "missing") is not None:
    fail.append("renames must map fno-nightly to null so old installs migrate")
if not marketplace.get("forceRemoveDeletedPlugins"):
    fail.append("forceRemoveDeletedPlugins must be true so retired installs uninstall")
entry = entries.get("fno")
if entry is None:
    fail.append("fno entry missing")
else:
    src = entry.get("source") or {}
    src_kind = src.get("source")
    if src_kind == "github":
        if src.get("repo") != "fnodotdev/fno":
            fail.append("fno source is not the github repo")
    elif src_kind == "git-subdir":
        if src.get("url") != "https://github.com/fnodotdev/fno.git":
            fail.append("fno git-subdir source is not the github repo")
        if src.get("path") != "plugin-dist/fno":
            fail.append("fno git-subdir source does not pin the release payload path")
    else:
        fail.append(f"fno source kind is neither github nor git-subdir; got {src_kind!r}")
    if "version" in entry:
        fail.append("fno entry carries a version field; plugin.json is the one version")
    ref, sha = src.get("ref", ""), src.get("sha", "")
    if not (ref.startswith("v") and len(sha) == 40):
        fail.append(f"fno must pin a v* tag ref and a full sha; got ref={ref!r} sha={sha!r}")

for manifest in (".claude-plugin/plugin.json", ".codex-plugin/plugin.json"):
    with open(manifest) as fh:
        plugin = json.load(fh)
    if not plugin.get("version"):
        fail.append(f"{manifest} carries no version")

with open(".agents/plugins/marketplace.json") as fh:
    agents_market = json.load(fh)
agents_entry = (agents_market.get("plugins") or [{}])[0]
agents_src = agents_entry.get("source") or {}
if agents_src.get("ref", "").startswith("v") and len(agents_src.get("sha", "")) == 40:
    pass
else:
    fail.append("the codex catalog fno entry must pin a v* tag ref and a full sha")

if fail:
    for line in fail:
        print(f"  FAIL: {line}", file=sys.stderr)
    sys.exit(1)
PY
[ "$?" = "0" ]; check "catalogs pin the release tag with ref and sha; the nightly entry is renamed to null" $?

# ------------------------------------- fno.sh resolves the tree's channel (x-6f1d)
# scripts/install/fno.sh run INSIDE a tree must not pair the tree's nightly
# skills and hooks with the stable release binaries. Drive the installer's own
# detect_channel + resolve_source in a sandbox tree; nothing here installs.
# fn_from_fno_sh prints one function's text from the real installer, so a
# rename there fails loud here instead of testing a stale copy.
fn_from_fno_sh() {
  sed -n "/^$1() {/,/^}/p" "$root/scripts/install/fno.sh"
}

FNO_SH_SANDBOX="$(mktemp -d)"
mkdir -p "$FNO_SH_SANDBOX/scripts/install" "$FNO_SH_SANDBOX/scripts/release" \
  "$FNO_SH_SANDBOX/.claude-plugin"
cp "$root/scripts/install/fno.sh" "$FNO_SH_SANDBOX/scripts/install/fno.sh"
cp "$root/scripts/release/plugin-version.sh" "$FNO_SH_SANDBOX/scripts/release/plugin-version.sh"

# fno_sh_tag_in_tree <declared-version>
#   Runs detect_channel + resolve_source from the sandbox tree with $0 inside
#   it; prints FNO_TAG. A resolve that dies exits 9 with the reason on stderr.
fno_sh_tag_in_tree() {
  printf '{"name": "fno", "version": "%s"}\n' "$1" \
    > "$FNO_SH_SANDBOX/.claude-plugin/plugin.json"
  sh -c '
    FNO_RELEASE_REPO=fnodotdev/fno
    FNO_DECLARED_VERSION=
    FNO_CHANNEL=stable
    FNO_TAG=
    '"$(fn_from_fno_sh detect_channel; fn_from_fno_sh pep_tag; fn_from_fno_sh resolve_source)"'
    say() { :; }
    die() { printf "die: %s\n" "$1" >&2; exit 9; }
    detect_channel
    resolve_source
    printf "%s\n" "$FNO_TAG"
  ' "$FNO_SH_SANDBOX/scripts/install/fno.sh"
}

got="$(fno_sh_tag_in_tree 0.4.1)"
[ "$got" = "latest" ]; check "a stable tree installs the latest release" $?

got="$(fno_sh_tag_in_tree 0.4.1-dev.20261003)"
[ "$got" = "nightly" ]; check "a nightly tree installs the nightly release binaries" $?

got="$(fno_sh_tag_in_tree 0.4.0-rc.1)"
[ "$got" = "v0.4.0rc1" ]; check "an rc tree pins the candidate's PEP 440 tag" $?

got="$(FNO_VERSION=0.3.9 fno_sh_tag_in_tree 0.4.1-dev.20261003)"
[ "$got" = "v0.3.9" ]; check "an explicit FNO_VERSION still wins over the tree channel" $?

FNO_VERSION='1;2' fno_sh_tag_in_tree 0.4.1 >/dev/null 2>&1
[ "$?" = "9" ]; check "a malformed FNO_VERSION dies, never installs latest" $?

rm -rf "$FNO_SH_SANDBOX"

if [ "$fails" -eq 0 ]; then
  echo "test_plugin_channel_version: ALL PASS"
fi
exit "$fails"
