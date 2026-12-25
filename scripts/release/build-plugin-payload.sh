#!/usr/bin/env bash
# Build the small plugin payload a release ships: the repo tree at a commit,
# minus the folders listed in crates/fno-agent/src/spawn/plugin_dropped_trees.txt
# (crates, tests, evals, cli/scripts, .github). No .git, no Rust source, no
# Cargo manifest. `cli/src` stays: opencode setup reads its bridge from the
# plugin root. Of docs/ only the files stay that a shipped skill, hook, agent
# or command names, as a path or as a link to this repo.
#
# Works entirely in a scratch GIT_INDEX_FILE, never the working tree's own
# index: read-tree the revision, drop each listed folder, write-tree. The
# dropped-folder list is read from the revision itself (not the working
# copy), so a payload built from an older commit uses that commit's list.
#
# Then it checks and refuses on any violation:
#   - every kept top-level folder (plus cli/src, less docs) has the same tree
#     id as in the source revision
#   - every docs file that a shipped file names exists
#   - hooks/hooks.json and hooks/codex-hooks.json keep their source blob ids,
#     and every ${PLUGIN_ROOT}-style path they name exists in the payload
#   - the skills/*/SKILL.md count equals the source count
#   - no Rust source, Cargo manifest or Cargo lock file remains
#   - no file under hooks, skills, agents or commands names a dropped folder
#     under a plugin root (the same pattern the Rust guard in
#     codex_runtime_read_guard uses)
#
# Prints one JSON object: revision, payload_tree, skills_tree, hooks_tree,
# claude_hooks_blob, codex_hooks_blob, skills, claude_hooks, codex_hooks,
# files, bytes. With --out <dir> it also writes fno-plugin.tar.gz, its
# .sha256, and the same JSON as fno-plugin.json in that directory.
#
# Usage:
#   scripts/release/build-plugin-payload.sh <tree-ish> [--out <dir>]
set -euo pipefail

rev_arg="${1:?usage: build-plugin-payload.sh <tree-ish> [--out <dir>]}"
shift
out=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --out) out="${2:?--out needs a directory}"; shift 2 ;;
    *) echo "build-plugin-payload.sh: unknown argument $1" >&2; exit 1 ;;
  esac
done

repo_root="$(git rev-parse --show-toplevel)"
cd "$repo_root"

# A commit-ish derefs to its tree; a bare tree (e.g. a staged `git
# write-tree` with no commit yet, as the release stamp step uses) resolves
# as itself. Every later use of $rev is a tree-ish read, so either works.
rev="$(git rev-parse --verify "${rev_arg}^{tree}")"

dropped_list_path="crates/fno-agent/src/spawn/plugin_dropped_trees.txt"
dropped=()
while IFS= read -r line; do
  dropped+=("$line")
done < <(git show "${rev}:${dropped_list_path}" | sed -e 's/[[:space:]]*$//' -e '/^$/d')
if [[ "${#dropped[@]}" -eq 0 ]]; then
  echo "build-plugin-payload.sh: ${dropped_list_path} at ${rev} is empty or missing" >&2
  exit 1
fi

idx="$(mktemp -t fno-plugin-payload-index.XXXXXX)"
scan_dir="$(mktemp -d -t fno-plugin-payload-scan.XXXXXX)"
trap 'rm -rf "$idx" "$scan_dir"' EXIT
# A failure here stops the build: with nothing to scan, no docs page is named.
git archive "$rev" -- hooks skills agents commands | tar -x -C "$scan_dir"

# The docs files that shipped files name, one "path<TAB>file:line" per name.
# A path under another root, as in ${REPO_ROOT}/docs/x.md, is a file of the
# user's project. Test files name made-up pages.
# shellcheck disable=SC2016
docs_named="$(cd "$scan_dir" && find . -type f -not -path '*/tests/*' -print0 | xargs -0 perl -ne '
  s{https?://[^\s)>"\x27`]+}{ $& =~ m{^https?://github\.com/fnodotdev/fno/(?:blob|tree|raw)/[^/]+/(docs/[\w./-]+)} ? " $1 " : " " }ge;
  while (m{(?:(?<![\w./\}-])(?:\.\./)*|PLUGIN_ROOT\}?"?/)(docs/[\w./-]*\.\w+)}g) { print "$1\t", substr($ARGV, 2), ":$.\n" }
  close ARGV if eof;')"
export GIT_INDEX_FILE="$idx"
git read-tree "$rev"
for tree in "${dropped[@]}"; do
  # -f: this index is the scratch one above, never the caller's real index
  # or working tree, so there is no uncommitted change `git rm` could lose.
  # Without it, a caller whose own checkout sits at a different commit than
  # $rev (every "Drop the files that never ship" call, which builds the
  # released sha, not whatever the job happens to have checked out) hits
  # "staged content different from both the file and the HEAD" and refuses.
  git rm --cached -r -q -f --ignore-unmatch -- "$tree" >/dev/null
done
docs_missing=""
while IFS=$'\t' read -r page where; do
  [[ -n "$page" ]] || continue
  [[ -n "$(git ls-files -- "$page")" ]] || docs_missing+="  ${page}, named at ${where}"$'\n'
done <<<"$docs_named"
if [[ -n "$docs_missing" ]]; then
  echo "build-plugin-payload.sh: shipped files name docs files that do not exist:" >&2
  printf '%s' "$docs_missing" >&2
  exit 1
fi
{ git ls-files -- docs | grep -vxFf <(cut -f1 <<<"$docs_named") || true; } |
  git update-index --force-remove --stdin
payload_tree="$(git write-tree)"
unset GIT_INDEX_FILE

is_dropped() {
  local path="$1" tree
  for tree in "${dropped[@]}"; do
    [[ "$path" == "$tree" || "$path" == "$tree"/* ]] && return 0
  done
  return 1
}

# A top-level name with a dropped tree nested inside it (e.g. cli, which
# holds the dropped cli/scripts) legitimately changes: its own tree id
# moves when the child is removed. Only a name with no dropped descendant
# must stay byte-identical.
has_dropped_descendant() {
  local name="$1" tree
  for tree in "${dropped[@]}"; do
    [[ "$tree" == "$name"/* ]] && return 0
  done
  return 1
}

# Check 1: every kept top-level folder, and cli/src, keeps its source tree id.
while IFS=$' \t' read -r mode kind obj name; do
  [[ "$kind" == tree ]] || continue
  is_dropped "$name" && continue
  [[ "$name" == docs ]] && continue
  has_dropped_descendant "$name" && continue
  source_id="$(git rev-parse "${rev}:${name}")"
  payload_id="$(git rev-parse "${payload_tree}:${name}" 2>/dev/null || true)"
  if [[ "$source_id" != "$payload_id" ]]; then
    echo "build-plugin-payload.sh: kept folder ${name} changed (source ${source_id}, payload ${payload_id:-missing})" >&2
    exit 1
  fi
done < <(git ls-tree "$rev")

if git cat-file -e "${rev}:cli/src" 2>/dev/null; then
  src_id="$(git rev-parse "${rev}:cli/src")"
  payload_src_id="$(git rev-parse "${payload_tree}:cli/src" 2>/dev/null || true)"
  if [[ "$src_id" != "$payload_src_id" ]]; then
    echo "build-plugin-payload.sh: cli/src changed (source ${src_id}, payload ${payload_src_id:-missing})" >&2
    exit 1
  fi
fi

# Check 2: the two hook manifests keep their blob id, and every plugin-root
# path they name exists in the payload.
claude_hooks_blob="$(git rev-parse "${payload_tree}:hooks/hooks.json")"
codex_hooks_blob="$(git rev-parse "${payload_tree}:hooks/codex-hooks.json")"
if [[ "$claude_hooks_blob" != "$(git rev-parse "${rev}:hooks/hooks.json")" ]]; then
  echo "build-plugin-payload.sh: hooks/hooks.json changed in the payload" >&2
  exit 1
fi
if [[ "$codex_hooks_blob" != "$(git rev-parse "${rev}:hooks/codex-hooks.json")" ]]; then
  echo "build-plugin-payload.sh: hooks/codex-hooks.json changed in the payload" >&2
  exit 1
fi
while IFS= read -r ref_path; do
  [[ -n "$ref_path" ]] || continue
  if ! git cat-file -e "${payload_tree}:${ref_path}" 2>/dev/null; then
    echo "build-plugin-payload.sh: ${ref_path}, named by a hook manifest, is missing from the payload" >&2
    exit 1
  fi
done < <(
  { git cat-file blob "$claude_hooks_blob"; git cat-file blob "$codex_hooks_blob"; } |
    grep -ohE '\$\{(CLAUDE_PLUGIN_ROOT|CODEX_PLUGIN_ROOT|PLUGIN_ROOT)\}/[^"'"'"'\\[:space:]]+' |
    sed -E 's#.*\}/##' | sort -u
)

# Check 3: the skills count matches the source.
skills_tree="$(git rev-parse "${payload_tree}:skills" 2>/dev/null || true)"
skills_count=0
source_skills_count=0
if [[ -n "$skills_tree" ]]; then
  skills_count="$(git ls-tree -r --name-only "$payload_tree" -- skills | grep -c '/SKILL\.md$' || true)"
fi
source_skills_count="$(git ls-tree -r --name-only "$rev" -- skills | grep -c '/SKILL\.md$' || true)"
if [[ "$skills_count" != "$source_skills_count" ]]; then
  echo "build-plugin-payload.sh: payload has ${skills_count} skills, source has ${source_skills_count}" >&2
  exit 1
fi

# Check 4: no Rust source, Cargo manifest or Cargo lock remains.
rust_leftover="$(git ls-tree -r --name-only "$payload_tree" | grep -E '(^|/)(Cargo\.toml|Cargo\.lock)$|\.rs$' || true)"
if [[ -n "$rust_leftover" ]]; then
  echo "build-plugin-payload.sh: Rust source survives in the payload:" >&2
  echo "$rust_leftover" >&2
  exit 1
fi

# Check 5: no hook, skill, agent or command names a dropped folder under a
# plugin root at run time - the same boundary rule the Rust guard
# (dropped_tree_read) checks: the tree name must not continue into a
# hyphen, underscore or alnum (so cli/src, not just cli/scripts, stays legal).
dropped_alt="$(printf '%s\n' "${dropped[@]}" | sed -E 's/[.[\*^$()+?{}|\/]/\\&/g' | paste -sd'|' -)"
runtime_hit="$(
  find "$scan_dir" -type f -print0 |
    xargs -0 perl -ne "print \"\$ARGV: \$_\" if /(CLAUDE_)?PLUGIN_ROOT[}\"]*\\/(${dropped_alt})(?![-_[:alnum:]])/" 2>/dev/null |
    head -1
)"
if [[ -n "$runtime_hit" ]]; then
  echo "build-plugin-payload.sh: a dropped-tree path is read at run time - ${runtime_hit#"$scan_dir"/}" >&2
  exit 1
fi

claude_hooks_count="$(git cat-file blob "$claude_hooks_blob" | jq '[.. | objects | select(has("command"))] | length')"
codex_hooks_count="$(git cat-file blob "$codex_hooks_blob" | jq '[.. | objects | select(has("command"))] | length')"

files=0
bytes=0
while IFS=$'\t' read -r size path; do
  [[ -n "$path" ]] || continue
  files=$((files + 1))
  bytes=$((bytes + size))
done < <(git ls-tree -r -l "$payload_tree" | awk '{print $4"\t"$5}')

json=$(jq -n \
  --arg revision "$rev" \
  --arg payload_tree "$payload_tree" \
  --arg skills_tree "${skills_tree:-}" \
  --arg hooks_tree "$(git rev-parse "${payload_tree}:hooks")" \
  --arg claude_hooks_blob "$claude_hooks_blob" \
  --arg codex_hooks_blob "$codex_hooks_blob" \
  --argjson skills "$skills_count" \
  --argjson claude_hooks "$claude_hooks_count" \
  --argjson codex_hooks "$codex_hooks_count" \
  --argjson files "$files" \
  --argjson bytes "$bytes" \
  '{revision: $revision, payload_tree: $payload_tree, skills_tree: $skills_tree,
    hooks_tree: $hooks_tree, claude_hooks_blob: $claude_hooks_blob,
    codex_hooks_blob: $codex_hooks_blob, skills: $skills, claude_hooks: $claude_hooks,
    codex_hooks: $codex_hooks, files: $files, bytes: $bytes}')

if [[ -n "$out" ]]; then
  mkdir -p "$out"
  git archive --format=tar --mtime='1970-01-02 00:00:00 +0000' "$payload_tree" |
    gzip -n > "${out}/fno-plugin.tar.gz"
  (cd "$out" && sha256sum fno-plugin.tar.gz > fno-plugin.tar.gz.sha256)
  printf '%s\n' "$json" > "${out}/fno-plugin.json"
fi

printf '%s\n' "$json"
