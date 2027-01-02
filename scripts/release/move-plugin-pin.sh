#!/usr/bin/env bash
# Move the plugin catalog pins to a release tag. Pure file edit: no git, no
# network. The release workflow checks out a pin branch, runs this, commits,
# and opens the pin PR for a lead to merge (this repository does not allow
# auto-merge).
#
# Both plugin.json versions on main are bumped to the version JUST released.
# The version a user's install reads lives in the PINNED tree: the stable
# tag's stamp commit, which already carries this release's own number.
# postinstall.sh fetches the release tarball by that number, so a pin to a
# tree carrying any other version installs another release's binaries.
set -euo pipefail
tag=${1:?release tag, e.g. v0.4.9}
sha=${2:?full sha of the tag commit}
version=${tag#v}
[[ "$sha" =~ ^[0-9a-f]{40}$ ]] || { echo "sha must be a full 40-hex commit sha" >&2; exit 2; }

# The whole source object, never two fields of an existing one: the fno
# entry moves from a whole-repo fetch (url/github) to a subdirectory of the
# tag's own tree (git-subdir), so url, path and source type all move with
# ref and sha, in one write.
source_obj=$(jq -n --arg tag "$tag" --arg sha "$sha" '{
  source: "git-subdir",
  url: "https://github.com/fnodotdev/fno.git",
  path: "plugin-dist/fno",
  ref: $tag,
  sha: $sha
}')

for f in .claude-plugin/marketplace.json .agents/plugins/marketplace.json; do
  tmp=$(mktemp)
  jq --argjson source "$source_obj" '
    .plugins |= map(if .name == "fno" then .source = $source else . end)
  ' "$f" > "$tmp" && mv "$tmp" "$f"
  got_ref=$(jq -r '.plugins[] | select(.name == "fno") | .source.ref' "$f")
  got_sha=$(jq -r '.plugins[] | select(.name == "fno") | .source.sha' "$f")
  got_path=$(jq -r '.plugins[] | select(.name == "fno") | .source.path' "$f")
  if [[ "$got_ref" != "$tag" || "$got_sha" != "$sha" || "$got_path" != "plugin-dist/fno" ]]; then
    echo "pin edit did not land in $f (ref=$got_ref sha=$got_sha path=$got_path)" >&2
    exit 1
  fi
done

for f in .claude-plugin/plugin.json .codex-plugin/plugin.json; do
  tmp=$(mktemp)
  jq --arg version "$version" '.version = $version' "$f" > "$tmp" && mv "$tmp" "$f"
  got=$(jq -r .version "$f")
  if [[ "$got" != "$version" ]]; then echo "version edit did not land in $f" >&2; exit 1
  fi
done
