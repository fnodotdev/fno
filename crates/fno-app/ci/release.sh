#!/usr/bin/env bash
set -euo pipefail

target="${1:?Rust target required}"
variant="${2:-symbols}"
# Extract debug information before the build's symbols are removed.
export CARGO_PROFILE_RELEASE_STRIP=none
case "$variant" in
  symbols) ;;
  baseline|strip|thin|fat|units)
    export CARGO_PROFILE_RELEASE_DEBUG=0
    export CARGO_PROFILE_RELEASE_LTO=false
    export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
    case "$variant" in
      thin) export CARGO_PROFILE_RELEASE_LTO=thin ;;
      fat) export CARGO_PROFILE_RELEASE_LTO=fat ;;
      units) export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 ;;
    esac
    ;;
  *) echo "unknown release variant: $variant" >&2; exit 2 ;;
esac
out="${CARGO_TARGET_DIR:-crates/fno-app/target}/$target/release"
report="${APP_REPORT_DIR:-app-release-report}"
mkdir -p "$report"
start=$SECONDS
cargo build --locked --release --manifest-path crates/fno-app/Cargo.toml --bin fno-app --target "$target"
build_seconds=$((SECONDS - start))
if [ "$variant" = symbols ]; then
  mkdir -p "$report/symbols"
  xcrun dsymutil "$out/fno-app" -o "$report/symbols/fno-app-$target.dSYM"
  test -s "$report/symbols/fno-app-$target.dSYM/Contents/Resources/DWARF/fno-app"
  dwarfdump --uuid "$out/fno-app" > "$report/symbols/$target.uuid"
  dwarfdump --uuid "$report/symbols/fno-app-$target.dSYM" > "$report/symbols/$target.dsym-uuid"
  diff <(awk '{print $2}' "$report/symbols/$target.uuid") <(awk '{print $2}' "$report/symbols/$target.dsym-uuid")
fi
if [ "$variant" = strip ] || [ "$variant" = symbols ]; then strip "$out/fno-app"; fi
codesign --force -s - "$out/fno-app"
codesign --verify --strict "$out/fno-app"
bytes=$(stat -f %z "$out/fno-app")
gzip_bytes=$(gzip -cn "$out/fno-app" | wc -c | tr -d ' ')
printf 'target\tvariant\tbytes\tgzip_bytes\tbuild_seconds\ttotal_seconds\n%s\t%s\t%s\t%s\t%s\t%s\n' \
  "$target" "$variant" "$bytes" "$gzip_bytes" "$build_seconds" "$((SECONDS - start))" > "$report/$target-$variant.tsv"
cat "$report/$target-$variant.tsv"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  cat "$report/$target-$variant.tsv" >> "$GITHUB_STEP_SUMMARY"
fi
