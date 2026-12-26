#!/usr/bin/env bash
# Strip a release binary and keep its symbols in a file of its own.
#
#   split-symbols.sh split <platform> <out-dir> <binary>...
#       save each binary's symbols to <out-dir>, strip it, print its size
#   split-symbols.sh check <binary> <symbols>
#       exit 1 unless the symbols belong to this build of the binary
#   split-symbols.sh smoke <platform> <binary-tarball> <symbols-tarball>
#       prove both on the packaged files
#
# macOS keeps a <name>.dSYM: with it beside the binary, `sample` prints function
# names again. Linux keeps a <name>.debug that the binary links to by name and
# checksum, the form gdb and perf follow.
#
# Run it before any signing: a strip invalidates the signature.
set -euo pipefail

if [ "$(uname -s)" = Darwin ]; then ext=dSYM; else ext=debug; fi
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

die() {
  echo "::error::split-symbols: $*" >&2
  exit 1
}

# The id a binary asks its symbols for, or the id a symbols file has.
binary_id() {
  if [ "$ext" = dSYM ]; then
    dwarfdump --uuid "$1" | awk '{print $2}'
    return
  fi
  rm -f "$tmp/link"
  objcopy --dump-section .gnu_debuglink="$tmp/link" "$1" "$tmp/copy"
  python3 -c 'import sys; print("%08x" % int.from_bytes(open(sys.argv[1], "rb").read()[-4:], "little"))' "$tmp/link"
}
symbols_id() {
  if [ "$ext" = dSYM ]; then
    dwarfdump --uuid "$1" | awk '{print $2}'
  else
    python3 -c 'import sys, zlib; print("%08x" % zlib.crc32(open(sys.argv[1], "rb").read()))' "$1"
  fi
}

cmd_check() {
  local want have
  want="$(binary_id "$1")" || want=""
  have="$(symbols_id "$2")" || have=""
  if [ -z "$want" ] || [ "$want" != "$have" ]; then
    die "$1 asks for symbols ${want:-(none)}, and $2 is ${have:-(none)}"
  fi
}

size_line() { # <platform> <label> <binary>
  printf 'release-size %s %s bytes=%s gzip=%s\n' "$1" "$2" \
    "$(wc -c < "$3" | tr -d ' ')" "$(gzip -cn "$3" | wc -c | tr -d ' ')"
}

cmd_split() {
  local platform="$1" out="$2" bin name symbols
  shift 2
  mkdir -p "$out"
  for bin in "$@"; do
    name="$(basename "$bin")"
    symbols="$out/$name.$ext"
    size_line "$platform" "$name unstripped" "$bin"
    if [ "$ext" = dSYM ]; then
      dsymutil "$bin" -o "$symbols"
      strip "$bin"
      # An arm64 binary with a broken signature does not start.
      codesign --force -s - "$bin"
    else
      objcopy --only-keep-debug "$bin" "$symbols"
      strip "$bin"
      objcopy --add-gnu-debuglink="$symbols" "$bin"
    fi
    cmd_check "$bin" "$symbols"
    size_line "$platform" "$name" "$bin"
  done
}

# Sample an fno-agent that waits on its stdin. A Developer ID signature carries
# the hardened runtime, which can refuse a plain `sample`.
sample_agent() { # <dir> <report>
  local pid rc=0
  mkfifo "$1/stdin"
  HOME="$1" "$1/fno-agent" hook gate < "$1/stdin" > /dev/null 2>&1 &
  pid=$!
  exec 9> "$1/stdin"
  sleep 2
  if sample "$pid" 1 -file "$2" > /dev/null 2>&1; then
    echo "sample: read without sudo"
  else
    sudo -n sample "$pid" 1 -file "$2" > /dev/null || rc=$?
    echo "sample: needed sudo (rc=$rc)"
  fi
  exec 9>&-
  wait "$pid" || true
  rm -f "$1/stdin"
  return "$rc"
}

cmd_smoke() {
  local platform="$1" dir="$tmp/pkg"
  mkdir -p "$dir" "$tmp/symbols"
  tar -xzf "$2" -C "$dir"
  tar -xzf "$3" -C "$tmp/symbols"
  cmd_check "$dir/fno" "$tmp/symbols/fno.$ext"
  if (cmd_check /bin/ls "$tmp/symbols/fno.$ext") 2> /dev/null; then
    die "the symbols of fno passed for another program"
  fi
  HOME="$dir" "$dir/fno" --version

  # A pinned older ref can hold an fno that does not act by this name.
  [ "$(readlink "$dir/fno-agent")" = fno ] || die "fno-agent is not a link to fno"
  HOME="$dir" "$dir/fno-agent" version --json > "$tmp/agent"
  grep -q '"build":"fno-agent ' "$tmp/agent" || die "fno started as fno-agent is not the agent: $(cat "$tmp/agent")"

  # macOS finds a dSYM anywhere on the disk by its UUID, so a sample without
  # one can still show names. Only the binary itself can prove the strip.
  nm "$dir/fno" > "$tmp/names" 2>&1 || true
  if grep -m1 fno_agent "$tmp/names"; then die "the packaged fno still holds its symbols"; fi

  if [ "$ext" = debug ]; then
    nm "$tmp/symbols/fno.debug" > "$tmp/names"
    grep -m1 fno_agent "$tmp/names" || die "fno.debug names no function"
  elif [ "$platform" = macos-arm64 ]; then
    # The Intel binary runs translated here, and a sample of it reads the
    # translator's frames.
    mv "$tmp/symbols/fno.dSYM" "$dir/"
    sample_agent "$dir" "$tmp/sample"
    grep -m1 'fno_agent.*(in fno' "$tmp/sample" || die "the dSYM gave fno-agent no names"
  fi
  echo "split-symbols: smoke passed on $platform"
}

case "${1:-}" in
  split) [ "$#" -ge 4 ] || die "usage: split <platform> <out-dir> <binary>..." ;;
  check) [ "$#" -eq 3 ] || die "usage: check <binary> <symbols>" ;;
  smoke) [ "$#" -eq 4 ] || die "usage: smoke <platform> <binary-tarball> <symbols-tarball>" ;;
  *) die "usage: split-symbols.sh split|check|smoke ..." ;;
esac
cmd="$1"
shift
"cmd_$cmd" "$@"
