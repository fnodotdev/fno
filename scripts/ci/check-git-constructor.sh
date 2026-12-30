#!/usr/bin/env bash
# check-git-constructor.sh - product code starts git through one constructor.
#
# crates/fno-proto/src/git.rs holds the settings that every git started by fno
# reads a repository under: git_in, git_at, Tree for more than one start in a
# folder, and tool_in for a runner that takes any program. A new
# Command::new("git") reads it under other settings, so it fails here. Tests may
# start plain git. So may a build script and pr-affected.rs, which CI compiles
# alone: neither can depend on the crate. The settings depend on the index, so
# GIT_INDEX_FILE goes in through Tree::git_on_index and not afterwards.
#
# Run:  bash scripts/ci/check-git-constructor.sh [root]
#       bash scripts/ci/check-git-constructor.sh --self-test
# Exit: 0 no direct start, 1 a direct start, 2 misuse.

set -euo pipefail

scan() {
  [[ -d "$1/crates" ]] || { echo "check-git-constructor: no crates/ under $1" >&2; return 2; }
  python3 - "$1" <<'PY'
import re
import sys
from pathlib import Path

root = Path(sys.argv[1])
OWNER = "crates/fno-proto/src/git.rs"
# Command::new, an alias of it, or a crate's own wrapper, over a literal git or
# a variable that names it.
START = re.compile(
    r'\b(?:(?!Path|OsStr)\w+::new|std_command|tokio_command)\(\s*'
    r'(?:"(?:/[^"\n]*/)?git"|&?git|&?(?:self\.|\w+\.)?git_bin(?:_\w+)?(?:\(\))?)\s*,?\s*\)'
    r'|\.env\(\s*"GIT_INDEX_FILE"'
)
TEST_ITEM = re.compile(r"#\[cfg\((?:test|all\([^\]]*\btest\b[^\]]*)\)\]|#\[(?:tokio::)?test\b")


def is_test(rel):
    name = rel.name
    return (
        "tests" in rel.parts
        or "examples" in rel.parts
        or name in ("build.rs", "pr-affected.rs")
        or name.startswith("tests_")
        or name.endswith(("_tests.rs", "_test.rs", "_test_helpers.rs", "_testkit.rs"))
        or name in ("tests.rs", "test_support.rs")
    )


def blank(text):
    """The text with comments, strings and chars blanked, except the two names."""
    keep = lambda m: m[0] if re.fullmatch(r'"(?:/[^"]*/)?git"|"GIT_INDEX_FILE"', m[0]) else re.sub(r"[^\n]", " ", m[0])
    token = r'//[^\n]*|/\*.*?\*/|r(#*)".*?"\1|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\\n])\''
    return re.sub(token, keep, text, flags=re.S)


def without_tests(text):
    """The text with every test item blanked, each to the end of its braces."""
    at = 0
    while found := TEST_ITEM.search(text, at):
        end = found.end()
        depth = 0
        while end < len(text):
            char = text[end]
            depth += (char == "{") - (char == "}")
            end += 1
            if depth == 0 and char in "};":
                break
        text = text[: found.start()] + re.sub(r"[^\n]", " ", text[found.start() : end]) + text[end:]
        at = end
    return text


files = sorted((root / "crates").glob("*/src/**/*.rs"))
if not files:
    sys.exit("check-git-constructor: found no source file to read")
hits = []
for path in files:
    rel = path.relative_to(root)
    if rel.as_posix() == OWNER or is_test(rel):
        continue
    text = path.read_text(encoding="utf-8")
    if not START.search(text):
        continue
    text = without_tests(blank(text))
    for found in START.finditer(text):
        hits.append(f"  {rel}:{text.count(chr(10), 0, found.start()) + 1}: {' '.join(found[0].split())}")
if hits:
    print("check-git-constructor: git started past the one constructor:", file=sys.stderr)
    print("\n".join(hits), file=sys.stderr)
    print(
        "  Use fno_proto::git: git_in(dir) for a working directory, git_at(dir) for\n"
        "  `git -C dir`, tool_in(program, args, dir) in a runner, Tree::at(dir).git() for a\n"
        "  worktree that the caller knows, and its git_on_index(index) for another index.",
        file=sys.stderr,
    )
    sys.exit(1)
print(f"check-git-constructor: ok ({len(files)} files, no direct start of git)")
PY
}

if [[ "${1:-}" == "--self-test" ]]; then
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  mkdir -p "$tmp/crates/x/src"
  expect() {
    local want="$1" name="$2" rc=0
    cat > "$tmp/crates/x/src/a.rs"
    scan "$tmp" >/dev/null 2>&1 || rc=$?
    [[ "$rc" -eq "$want" ]] || { echo "self-test: $name: exit $rc, want $want" >&2; exit 1; }
  }
  expect 1 "a direct start" <<< 'fn a() { std::process::Command::new("git").arg("status"); }'
  expect 1 "a start over two lines" <<< $'fn a() {\n    Command::new(\n        "git",\n    );\n}'
  expect 1 "an alias" <<< 'fn a() { Proc::new("git"); }'
  expect 1 "a full path" <<< 'fn a() { std::process::Command::new("/usr/bin/git"); }'
  expect 1 "a wrapper" <<< 'fn a() { crate::process_admission::std_command("git"); }'
  expect 1 "a variable that names git" <<< 'fn a(git_bin: &str) { Command::new(git_bin); }'
  expect 1 "a start below a test" <<< $'#[test]\nfn t() {}\nfn a() { Command::new("git"); }'
  expect 1 "a start after a brace in a string" <<< $'#[test]\nfn t() { let a = "{"; }\nfn a() { Command::new("git"); }'
  expect 1 "an index set afterwards" <<< 'fn a() { git_in(".").env("GIT_INDEX_FILE", i); }'
  expect 0 "the constructor" <<< 'fn a() { fno_proto::git::git_in("."); }'
  expect 0 "a path" <<< 'fn a() { run(Path::new("git"), OsStr::new(git_bin)); }'
  expect 0 "another program" <<< 'fn a() { Command::new("gh"); }'
  expect 0 "a comment" <<< '// Command::new("git") is refused'
  expect 0 "a test module" <<< $'#[cfg(test)]\nmod tests {\n    fn t() { Command::new("git"); }\n}'
  echo "check-git-constructor: self-test ok"
  exit 0
fi

scan "${1:-$(git rev-parse --show-toplevel 2>/dev/null || pwd)}"
