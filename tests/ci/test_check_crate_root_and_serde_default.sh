#!/usr/bin/env bash
# tests/ci/test_check_crate_root_and_serde_default.sh
#
# Exercises scripts/ci/check-crate-root-and-serde-default.sh against scratch
# repos: a base commit holding a one-crate workspace, and a second commit whose
# diff is the case under test. Every case asserts the exit code AND a marker
# only that outcome prints, so a check that skipped a path cannot pass by
# printing nothing.
#
# Run: bash tests/ci/test_check_crate_root_and_serde_default.sh

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
GATE="$(cd "${SCRIPT_DIR}/../.." && pwd)/scripts/ci/check-crate-root-and-serde-default.sh"
[[ -f "$GATE" ]] || { echo "gate not found at $GATE" >&2; exit 1; }

export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

PASS=0; FAIL=0
OK='check-crate-root-and-serde-default: ok'

# fresh <lib.rs body> <m.rs body>: a base commit with one crate, then the
# caller's second commit adds m.rs (the file under test) on top.
fresh() {
  rm -rf "$TMP/repo"
  git init -q "$TMP/repo"
  cd "$TMP/repo" || exit 1
  mkdir -p crates/demo/src
  printf '[package]\nname = "demo"\n' > crates/demo/Cargo.toml
  printf '%s\n' "$1" > crates/demo/src/lib.rs
  git add -A && git commit -qm base
}

# add <m.rs body>: commit the file under test.
add() {
  printf '%s\n' "$1" > crates/demo/src/m.rs
  git add -A && git commit -qm change
}

# check <label> <want_exit> <marker>
check() {
  local out got
  out="$(bash "$GATE" HEAD~1 HEAD 2>&1)"; got=$?
  if [[ "$got" -eq "$2" && "$out" == *"$3"* ]]; then
    PASS=$((PASS + 1))
  else
    FAIL=$((FAIL + 1))
    printf 'FAIL: %s\n  want exit %s with: %s\n  got exit %s:\n%s\n' "$1" "$2" "$3" "$got" "$out"
  fi
}

LIB='pub mod m;
mod foo;
pub use inner::reexported;
#[macro_export]
macro_rules! shout { () => {}; }'

fresh "$LIB"; add 'use crate::foo::Thing;'
check "declared mod passes" 0 "$OK"

fresh "$LIB"; add 'use crate::bar::Thing;'
check "undeclared mod is refused" 1 "crate::bar names nothing"

fresh "$LIB"; add 'use crate::reexported;'
check "pub use re-export passes" 0 "$OK"

fresh "$LIB"; add 'crate::shout!();'
check "macro_rules passes" 0 "$OK"

fresh "$LIB"; add '// crate::bar in a comment, "crate::baz" in a string, $crate::qux in a macro'
check "comment, string and \$crate are not paths" 0 "$OK"

fresh "$LIB"; printf 'use crate::bar::Thing;\n' > crates/demo/src/m.rs; git add -A; git commit -qm old
printf '// touched\n' >> crates/demo/src/m.rs; git add -A; git commit -qm touch
check "a pre-existing undeclared path is not judged" 0 "$OK"

fresh "$LIB"; add 'enum Mode { A }
struct S {
    #[serde(default)]
    mode: Mode,
}'
check "serde default field on a local type with no Default is refused" 1 "needs Mode to implement Default"

fresh "$LIB"; add '#[derive(Default)]
enum Mode { #[default] A }
struct S {
    #[serde(default)]
    mode: Mode,
}'
check "derive Default passes" 0 "$OK"

fresh "$LIB"; add 'enum Mode { A }
impl Default for Mode { fn default() -> Self { Mode::A } }
struct S {
    #[serde(default)]
    mode: Mode,
}'
check "impl Default passes" 0 "$OK"

fresh "$LIB"; add 'struct S {
    #[serde(default)]
    names: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    other: Option<Foreign>,
}'
check "std and foreign field types are not judged" 0 "$OK"

fresh "$LIB"; add 'enum Mode { A }
struct S {
    #[serde(default = "mode_a")]
    mode: Mode,
}'
check "default = \"path\" is not a bare default" 0 "$OK"

fresh "$LIB"; add '#[derive(Debug)]
#[serde(default)]
pub struct Cfg { a: u8 }'
check "container serde default with no Default is refused" 1 "sits on struct Cfg"

fresh "$LIB"; add '#[derive(Debug, Default)]
#[serde(default)]
pub struct Cfg { a: u8 }'
check "container serde default with derive Default passes" 0 "$OK"

fresh "$LIB"; add 'use crate::foo::A; use crate::bar::B;'
check "two paths on one line judge each name" 1 "crate::bar names nothing"

fresh "$LIB"; add 'use crate::bar::A;
use crate::bar::B;'
out="$(bash "$GATE" HEAD~1 HEAD 2>&1)"
if [[ "$(grep -c 'crate::bar names nothing' <<<"$out")" -eq 2 ]]; then PASS=$((PASS + 1)); else FAIL=$((FAIL + 1)); printf 'FAIL: one undeclared name on two lines reports both\n%s\n' "$out"; fi

fresh "$LIB"; mkdir -p crates/demo/src/deep/er; printf 'use crate::bar::Thing;\n' > crates/demo/src/deep/er/n.rs; git add -A; git commit -qm nested
check "a file nested below src finds its crate" 1 "crate::bar names nothing"

echo "check-crate-root-and-serde-default selftest: $PASS passed, $FAIL failed"
[[ "$FAIL" -eq 0 ]]
