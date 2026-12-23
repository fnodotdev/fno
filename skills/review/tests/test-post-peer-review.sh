#!/usr/bin/env bash
# What `peer --post` puts on a PR. An older finding posts in full only on a
# repo GitHub names private; a public repo and an unread one get the lines
# about code the PR changed, and a count.
set -euo pipefail

POST="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/scripts/post-peer-review.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
PASS=0; FAIL=0
check() { if "${@:2}"; then PASS=$((PASS + 1)); else FAIL=$((FAIL + 1)); echo "FAIL $1"; fi; }
has() { grep -qF -- "$1" "$SENT"; }
lacks() { ! grep -qF -- "$1" "$SENT"; }

export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
REPO="$TMP/repo"; mkdir -p "$REPO/src" "$TMP/bin"
git -C "$REPO" init -q
printf '%s\n' a b c > "$REPO/src/app.rs"; printf '%s\n' a b > "$REPO/src/old.rs"
git -C "$REPO" add . && git -C "$REPO" commit -qm base
git -C "$REPO" update-ref refs/remotes/origin/main HEAD
printf '%s\n' a B c > "$REPO/src/app.rs"
git -C "$REPO" commit -qam change
HEAD_SHA="$(git -C "$REPO" rev-parse HEAD)"

cat > "$TMP/bin/fno" <<EOF
#!/usr/bin/env bash
echo '{"head_sha":"$HEAD_SHA","base_ref":"main"}'
EOF
cat > "$TMP/bin/gh" <<'EOF'
#!/usr/bin/env bash
case "$*" in
  "api user"*) echo peer-bot ;;
  *"/comments"*) printf '%s\n' "$@" >> "$SENT" ;;
  *"/reviews"*) ;;
  *".user.login"*) echo author ;;
  *".private"*) [[ "$VISIBLE" != fail ]] || exit 1; echo "$VISIBLE" ;;
  "pr review"*) cat "${@: -1}" >> "$SENT" ;;
  *) echo "gh stub: unexpected: $*" >&2; exit 1 ;;
esac
EOF
chmod +x "$TMP/bin/fno" "$TMP/bin/gh"
cat > "$TMP/review.txt" <<'EOF'
P1 src/app.rs:2 - NEW-FAULT - fix it
P2 src/old.rs:1 - OLD-FAULT - fix it
P2 src/app.rs:2 calls src/old.rs:2 - MIXED-FAULT
UNPLACED prose about the old code
EOF

post() {
  : > "$SENT"
  (cd "$REPO" && PATH="$TMP/bin:$PATH" PEER_TOK=x bash "$POST" --pr 7 --provider codex \
    --token-env PEER_TOK --body-file "$TMP/review.txt" "$@") >"$TMP/out" 2>"$TMP/err"
}
export SENT="$TMP/sent" VISIBLE
for VISIBLE in false fail; do
  check "$VISIBLE: posts" post --p1 "src/app.rs:2:NEW-P1" --p1 "src/old.rs:1:OLD-P1"
  for word in NEW-FAULT NEW-P1 "2 older findings are held privately." "fno-peer:codex:$HEAD_SHA"; do
    check "$VISIBLE: shows $word" has "$word"
  done
  for word in OLD-FAULT OLD-P1 MIXED-FAULT UNPLACED old.rs; do
    check "$VISIBLE: holds $word" lacks "$word"
  done
  check "$VISIBLE: the session still sees it" grep -qF OLD-FAULT "$TMP/err"
done

# Every line is about older code: a count goes out, and the session sees all.
VISIBLE=false
cp "$TMP/review.txt" "$TMP/full.txt"; grep OLD-FAULT "$TMP/full.txt" > "$TMP/review.txt"
check "all held: posts" post
check "all held: shows the count" has "1 older finding is held privately."
check "all held: holds the text" lacks OLD-FAULT
check "all held: the session sees it" grep -qF OLD-FAULT "$TMP/err"
cp "$TMP/full.txt" "$TMP/review.txt"

# No proof of age posts nothing: a short path, then a checkout off the PR head.
VISIBLE=false
check "a short path is refused" eval '! post --p1 "app.rs:2:NEW-P1" && [[ ! -s "$SENT" ]]'
git -C "$REPO" commit -q --allow-empty -m ahead
check "a moved checkout is refused" eval '! post && [[ ! -s "$SENT" ]]'

VISIBLE=true
check "private: posts" post --p1 "src/app.rs:2:NEW-P1"
for word in NEW-FAULT OLD-FAULT MIXED-FAULT UNPLACED NEW-P1; do
  check "private: shows $word" has "$word"
done

echo "post-peer-review: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
