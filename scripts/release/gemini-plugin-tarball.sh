#!/usr/bin/env bash
# Build the gemini-cli plugin payload tarballs a release ships.
#
# `gemini extensions install https://github.com/fnodotdev/fno` resolves through
# gemini-cli's github-release path: it downloads a release ASSET only, and an
# asset is picked only when its name starts with the gemini platform prefix
# (`darwin.`, `linux.`; the full form is `<platform>.<arch>.`). With no match
# it falls back to GitHub's auto source tarball, which extracts under
# `fnodotdev-fno-<sha>/`, so gemini-extension.json is never at the temp dir
# root and the install dies with "Configuration file not found at
# .../gemini-extension.../gemini-extension.json". Shipping these two assets
# keeps the documented install one-liner working; the payload must stay at the
# tarball root, with no wrapping directory.
#
# Payload: gemini-extension.json, GEMINI.md and AGENTS.md. The manifest names
# GEMINI.md as contextFileName and that stub imports AGENTS.md, so the
# installed extension needs both files beside it - the same shape a git-clone
# install carries. The version inside gemini-extension.json is the one
# sync-version.sh stamped at the released sha.
#
# The release workflow calls this in each publish leg's "Drop the files that
# never ship" step; the upload globs (`dist/*`, `dist/*.tar.gz`) then carry
# both files with no further wiring.
#
# Usage:
#   scripts/release/gemini-plugin-tarball.sh <sha> <outdir>
set -euo pipefail

sha="${1:?usage: gemini-plugin-tarball.sh <sha> <outdir>}"
out="${2:?usage: gemini-plugin-tarball.sh <sha> <outdir>}"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT

for f in gemini-extension.json GEMINI.md AGENTS.md; do
  git show "${sha}:${f}" > "${stage}/${f}"
done

for platform in darwin linux; do
  tar -czf "${out}/${platform}.fno-gemini-plugin.tar.gz" -C "$stage" \
    gemini-extension.json GEMINI.md AGENTS.md
done

ls -1 "${out}"/*fno-gemini-plugin.tar.gz
