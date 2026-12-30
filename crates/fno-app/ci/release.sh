#!/usr/bin/env bash
set -euo pipefail

target="${1:?Rust target required}"
# Extract debug information before the build's symbols are removed.
export CARGO_PROFILE_RELEASE_STRIP=none
out="${CARGO_TARGET_DIR:-crates/fno-app/target}/$target/release"
report="${APP_REPORT_DIR:-app-release-report}"
mkdir -p "$report/symbols"
start=$SECONDS
cargo build --locked --release --manifest-path crates/fno-app/Cargo.toml --bin fno-app --target "$target"
build_seconds=$((SECONDS - start))
xcrun dsymutil "$out/fno-app" -o "$report/symbols/fno-app-$target.dSYM"
test -s "$report/symbols/fno-app-$target.dSYM/Contents/Resources/DWARF/fno-app"
dwarfdump --uuid "$out/fno-app" > "$report/symbols/$target.uuid"
dwarfdump --uuid "$report/symbols/fno-app-$target.dSYM" > "$report/symbols/$target.dsym-uuid"
diff <(awk '{print $2}' "$report/symbols/$target.uuid") <(awk '{print $2}' "$report/symbols/$target.dsym-uuid")
strip "$out/fno-app"
codesign --force -s - "$out/fno-app"
codesign --verify --strict "$out/fno-app"
bytes=$(stat -f %z "$out/fno-app")
gzip_bytes=$(gzip -cn "$out/fno-app" | wc -c | tr -d ' ')
printf 'target\tbytes\tgzip_bytes\tbuild_seconds\ttotal_seconds\n%s\t%s\t%s\t%s\t%s\n' \
  "$target" "$bytes" "$gzip_bytes" "$build_seconds" "$((SECONDS - start))" > "$report/$target.tsv"
cat "$report/$target.tsv"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  cat "$report/$target.tsv" >> "$GITHUB_STEP_SUMMARY"
fi
