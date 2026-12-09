#!/usr/bin/env bash
# Skill-reach lint. The fno skills ship together as one plugin, so /target
# may load any of them by name mid-run. This lint guards that reach.
#
# Five checks:
#   1. Each of target, review, fix and think declares its `fno` binary
#      dependency under `metadata.requires.binaries` in frontmatter. Mirrors
#      how an npm skill declares `node` or a CLI tool declares `gh`.
#   2. skills/target/references/toolbag.md names every other skill dir as
#      `fno:<name>`, so a new skill cannot ship without target knowing it.
#   3. No file under skills/target says target never hands off to a sibling
#      skill. That sentence was the old portability rule.
#   4. The Phase loads and Rare branches tables in skills/target/SKILL.md name
#      real references, no reference is orphaned, and each row of
#      skills/target/references/phase-anchors.tsv still holds.
#   5. The SKILL.md body stays under a byte ceiling and within a band of it.
#
# The ${REPO_ROOT}/scripts ban is a separate lint
# (no-repo-root-scripts-in-skills.sh) and still holds.
#
# Usage:
#   bash scripts/lint/check-skill-reach.sh
#   bash scripts/lint/check-skill-reach.sh --root /tmp/fixture
#
# The --root flag lets tests point the lint at a fixture tree instead
# of the real repo. Default: the git toplevel of the working directory.
set -euo pipefail

# ---------------------------------------------------------------------------
# Arg parsing
# ---------------------------------------------------------------------------
ROOT=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --root)
      ROOT="$2"
      shift 2
      ;;
    --root=*)
      ROOT="${1#--root=}"
      shift
      ;;
    -h|--help)
      sed -n '2,/^# Usage/p' "$0" >&2
      exit 0
      ;;
    *)
      echo "ERROR: unknown arg: $1" >&2
      exit 2
      ;;
  esac
done

if [[ -z "$ROOT" ]]; then
  ROOT="$(git rev-parse --show-toplevel 2>/dev/null || true)"
  if [[ -z "$ROOT" ]]; then
    echo "ERROR: not in a git repo and --root not set" >&2
    exit 2
  fi
fi

if [[ ! -d "$ROOT" ]]; then
  echo "ERROR: --root not a directory: $ROOT" >&2
  exit 2
fi

# Helper paths resolve from the lint script's own location so test
# fixtures (which set --root to a tmp dir that doesn't bundle helpers)
# still find the helpers in the real repo.
SCRIPT_DIR_REAL="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPT_REPO_ROOT="$(cd "$SCRIPT_DIR_REAL/../.." && pwd)"
FRONTMATTER_CHECKER="$SCRIPT_REPO_ROOT/scripts/lib/check-skill-frontmatter.py"

# PyYAML: prefer the host interpreter, else an ephemeral uv env. Homebrew's
# python3 is PEP 668 externally-managed, so pyyaml is routinely absent there and
# `pip install` refuses; uv is already this repo's standard everywhere else.
# When neither is available, leave PY as plain python3 - the checker's own
# rc=2 "PyYAML not available" path reports it better than a lint-level abort.
if python3 -c 'import yaml' 2>/dev/null || ! command -v uv >/dev/null 2>&1; then
  PY=(python3)
else
  PY=(uv run --no-project --with pyyaml python3)
  # A uv that cannot actually materialize pyyaml (offline, cold cache) would
  # otherwise surface once per skill as "does not declare fno in frontmatter",
  # blaming the author for an environment fault. Fall back so the checker's own
  # rc=2 reports the real cause.
  "${PY[@]}" -c 'import yaml' 2>/dev/null || PY=(python3)
fi

# Skills that must declare the fno binary. Missing dirs are tolerated (lint
# just skips them) so tests can fixture only the skills they care about.
FNO_DECLARING_SKILLS=(target review fix think)
EXIT=0

for skill in "${FNO_DECLARING_SKILLS[@]}"; do
  SKILL_DIR="$ROOT/skills/$skill"
  if [[ ! -d "$SKILL_DIR" ]]; then
    continue
  fi

  # -------------------------------------------------------------------
  # Check 1: metadata.requires.binaries.fno declared in SKILL.md frontmatter.
  # -------------------------------------------------------------------
  SKILL_FILE="$SKILL_DIR/SKILL.md"
  if [[ ! -f "$SKILL_FILE" ]]; then
    echo "ERROR: skills/$skill/SKILL.md missing." >&2
    EXIT=1
    continue
  fi
  # Frontmatter validation lives in scripts/lib/check-skill-frontmatter.py
  # so it can be tested in isolation and reused. The helper splits failure
  # modes: rc=2 for PyYAML-missing / file-missing / malformed-frontmatter
  # (substrate problems) and rc=1 for "binary not declared" (authoring
  # problem). The `if ...; then:; else rc=$?; fi` pattern is tested
  # context, so `set -e` does NOT abort when the helper exits non-zero.
  rc=0
  if "${PY[@]}" "$FRONTMATTER_CHECKER" "$SKILL_FILE" --require fno; then
    :  # frontmatter OK and declares fno
  else
    rc=$?
  fi
  if [[ $rc -eq 2 ]]; then
    # PyYAML missing: the python helper already printed the install hint
    # to stderr. Emit a context-bearing follow-up so the user knows which
    # SKILL.md the lint was inspecting when the dep was missing.
    echo "  (while checking skills/$skill/SKILL.md frontmatter)" >&2
    echo "" >&2
    EXIT=1
  elif [[ $rc -ne 0 ]]; then
    echo "ERROR: skills/$skill/SKILL.md does not declare 'fno' under metadata.requires.binaries in frontmatter." >&2
    echo "  Add a requires: block to the frontmatter." >&2
    echo "" >&2
    EXIT=1
  fi
done

TARGET_DIR="$ROOT/skills/target"
if [[ -d "$TARGET_DIR" ]]; then
  # -------------------------------------------------------------------
  # Check 2: the toolbag names every other skill.
  # -------------------------------------------------------------------
  TOOLBAG="$TARGET_DIR/references/toolbag.md"
  if [[ ! -f "$TOOLBAG" ]]; then
    echo "ERROR: skills/target/references/toolbag.md missing." >&2
    EXIT=1
  else
    TOTAL=0
    NAMED=0
    for skill_md in "$ROOT"/skills/*/SKILL.md; do
      [[ -f "$skill_md" ]] || continue
      name="$(basename "$(dirname "$skill_md")")"
      [[ "$name" == "target" ]] && continue
      TOTAL=$((TOTAL + 1))
      # The boundary keeps fno:ship from matching a row for fno:ship-docs.
      if grep -qE "fno:${name}([^a-z0-9-]|\$)" "$TOOLBAG"; then
        NAMED=$((NAMED + 1))
      else
        echo "ERROR: skills/target/references/toolbag.md does not name fno:$name." >&2
        EXIT=1
      fi
    done
    if [[ $NAMED -eq $TOTAL ]]; then
      echo "toolbag names $NAMED of $TOTAL skills"
    fi
  fi

  # -------------------------------------------------------------------
  # Check 3: target never claims it cannot hand off to a sibling skill.
  # -------------------------------------------------------------------
  HITS=$(grep -rn 'never hands off' "$TARGET_DIR" --include='*.md' 2>/dev/null || true)
  if [[ -n "$HITS" ]]; then
    echo "ERROR: skills/target says target never hands off to a sibling skill." >&2
    echo "  The fno skills ship together. Name the skill in toolbag.md and reach for it." >&2
    echo "$HITS" >&2
    EXIT=1
  fi

  # -------------------------------------------------------------------
  # Check 4: the Phase loads and Rare branches tables in SKILL.md name
  # references that exist, no reference is orphaned, and each phase anchor
  # in phase-anchors.tsv still sits in SKILL.md or a reference the tables
  # name for that phase. Skipped when the tree ships no phase-anchors.tsv
  # (a fixture that tests another check).
  # Check 5: the SKILL.md body stays under TARGET_BODY_MAX_BYTES and within
  # TARGET_BODY_BAND_BYTES of it, so the ceiling follows a cut down.
  # -------------------------------------------------------------------
  ANCHORS="$TARGET_DIR/references/phase-anchors.tsv"
  BODY="$TARGET_DIR/SKILL.md"
  TARGET_BODY_MAX_BYTES=18000
  TARGET_BODY_BAND_BYTES=2048
  if [[ -f "$ANCHORS" && -f "$BODY" ]]; then
    # "phase<TAB>file" per reference named in a table row. Phase loads rows key
    # on the first word of column one; Rare branches rows key on "rare".
    PAIRS="$(awk '
      /^## /{sec=($0=="## Phase loads")?"p":(($0=="## Rare branches")?"r":""); next}
      sec!="" && /^\| / && !/^\|---/ && !/^\| (Phase|Branch) /{
        n=split($0, c, "|"); key="rare"
        if (sec=="p") { split(c[2], w, " "); key=w[1] }
        s=$0
        while (match(s, /references\/[A-Za-z0-9_.-]+\.md/)) {
          print key "\t" substr(s, RSTART, RLENGTH); s=substr(s, RSTART+RLENGTH)
        }
      }' "$BODY")"
    if [[ -z "$PAIRS" ]]; then
      echo "ERROR: skills/target/SKILL.md names no references in its Phase loads or Rare branches tables." >&2
      EXIT=1
    fi
    while IFS=$'\t' read -r _phase ref; do
      [[ -n "$ref" ]] || continue
      if [[ ! -f "$TARGET_DIR/$ref" ]]; then
        echo "ERROR: skills/target/SKILL.md names $ref (phase $_phase), which does not exist." >&2
        EXIT=1
      fi
    done <<<"$PAIRS"
    for f in "$TARGET_DIR"/references/*.md; do
      base="$(basename "$f")"
      [[ "$base" == "gate-artifacts.md" || "$base" == "phase-verifiers.md" ]] && continue
      if ! grep -rqF --include="*.md" --exclude="$base" -- "$base" "$BODY" "$TARGET_DIR/references"; then
        echo "ERROR: skills/target/references/$base is named by no table row and no other file." >&2
        EXIT=1
      fi
    done
    PHASES=0
    ANCHOR_N=0
    while IFS=$'\t' read -r phase kind literal; do
      [[ -z "$phase" || "$phase" == \#* ]] && continue
      ANCHOR_N=$((ANCHOR_N + 1))
      files=("$BODY")
      searched="SKILL.md"
      if [[ "$phase" != "every" ]]; then
        while IFS= read -r ref; do
          [[ -n "$ref" && -f "$TARGET_DIR/$ref" ]] || continue
          files+=("$TARGET_DIR/$ref")
          searched="$searched $ref"
        done < <(awk -F'\t' -v p="$phase" '$1==p{print $2}' <<<"$PAIRS" | sort -u)
      fi
      if grep -qF -- "$literal" "${files[@]}"; then found=1; else found=0; fi
      if [[ "$kind" == "must" && $found -eq 0 ]]; then
        echo "ERROR: phase '$phase' lost its anchor: '$literal' is in none of: $searched" >&2
        EXIT=1
      elif [[ "$kind" == "never" && $found -eq 1 ]]; then
        echo "ERROR: phase '$phase' carries a forbidden literal: '$literal' (searched: $searched)" >&2
        EXIT=1
      fi
    done <"$ANCHORS"
    PHASES="$(awk -F'\t' '$1!="rare"{print $1}' <<<"$PAIRS" | sort -u | wc -l | tr -d ' ')"
    BYTES="$(wc -c <"$BODY" | tr -d ' ')"
    if (( BYTES > TARGET_BODY_MAX_BYTES )); then
      echo "ERROR: skills/target/SKILL.md is $BYTES bytes, over the $TARGET_BODY_MAX_BYTES ceiling. Move phase-only text into a reference the Phase loads table names." >&2
      EXIT=1
    elif (( BYTES < TARGET_BODY_MAX_BYTES - TARGET_BODY_BAND_BYTES )); then
      echo "ERROR: skills/target/SKILL.md is $BYTES bytes, more than $TARGET_BODY_BAND_BYTES under the $TARGET_BODY_MAX_BYTES ceiling. Lower TARGET_BODY_MAX_BYTES in scripts/lint/check-skill-reach.sh to follow the cut." >&2
      EXIT=1
    fi
    echo "phase loads: $PHASES phases, $ANCHOR_N anchors, body $BYTES of $TARGET_BODY_MAX_BYTES bytes"
  fi
fi

exit $EXIT
