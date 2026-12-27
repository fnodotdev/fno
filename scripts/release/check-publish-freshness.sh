#!/usr/bin/env bash
# Refuse a release or a PR whose crate changed but kept a published version.
#
# Crate versions stay decoupled from the release number: a crate gets a new
# version only when its own source changed since its last crates.io version,
# and fno takes a new version whenever a crate it depends on does.
#
# Modes:
#   default        PR gate over the self-versioned crates.
#   --include-fno  Release gate: adds fno (run it after sync-version.sh
#                  stamps fno) and the dependency rule: a dependency bump is
#                  an fno bump, so published fno must never name an
#                  unpublished dependency.
#   --list-stale   Informational, never refuses: prints the name of each
#                  self-versioned crate whose tree differs from its
#                  published copy, one per line, so a caller can raise it
#                  instead of failing on it. Used by release.yml's
#                  version-sync step after a stable publish.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

UA="fno-release (https://crates.io)"
SELF_VERSIONED="fno-mail fno-proto fno-agent"
DEPENDENCIES_OF_FNO="fno-mail fno-proto fno-agent"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

manifest_version() { perl -ne 'if(/^version = "(.*)"/){print $1; exit}' "crates/$1/Cargo.toml"; }

probe() { curl -s -o /dev/null -w '%{http_code}' -A "$UA" "https://crates.io/api/v1/crates/$1/$2"; }

# Opt-in tarball cache (FRESHNESS_CACHE_DIR). The download endpoint serves the
# .crate file, and crates.io counts every serve as a public download, so a
# wired CI run pays one download per (name, version) instead of one per run.
# A (name, version) pair is immutable on crates.io - a version can never be
# re-uploaded - so a cached tarball under this key is byte-identical to the
# published one forever.
cache_dir="${FRESHNESS_CACHE_DIR:-}"

fetch_tarball() { # fetch_tarball <name> <ver> <dest>
  local name="$1" ver="$2" dest="$3"
  local cached="$cache_dir/$name-$ver.crate"
  if [ -n "$cache_dir" ] && [ -s "$cached" ]; then
    cp "$cached" "$dest"
    echo "  cache: $name $ver tarball served from cache" >&2
    return 0
  fi
  if ! curl -sfL -A "$UA" -o "$dest" "https://crates.io/api/v1/crates/$name/$ver/download"; then
    return 1
  fi
  if [ -n "$cache_dir" ]; then
    # A cache-write failure must not fail the fetch: the tarball is already
    # in dest, and the compare matters more than the cache.
    mkdir -p "$cache_dir" 2>/dev/null && cp "$dest" "$cached" \
      || echo "  warn: $name $ver cache write failed; comparing uncached" >&2
  fi
}

# Exit 0 when the published tarball and the tree tell the same story.
# A fetch or unpack problem fails open: a registry hiccup must not block a
# release, so it warns and reports "unchanged".
tree_matches_registry() { # tree_matches_registry <name> <version>
  local name="$1" ver="$2"
  local dir="crates/$name"
  local pkg="$work/$name-$ver"
  local p

  rm -rf "$pkg"
  if ! fetch_tarball "$name" "$ver" "$work/c.crate"; then
    echo "  warn: $name $ver tarball fetch failed; assuming unchanged" >&2
    return 0
  fi
  if ! tar -xzf "$work/c.crate" -C "$work"; then
    echo "  warn: $name $ver tarball unpack failed; assuming unchanged" >&2
    return 0
  fi

  # The manifest as written survives in the tarball under Cargo.toml.orig.
  # A packaging format that stops shipping it fails open, like the other
  # registry contingencies.
  if [ ! -f "$pkg/Cargo.toml.orig" ]; then
    echo "  warn: $name $ver tarball carries no Cargo.toml.orig; manifest unchecked" >&2
  elif ! cmp -s "$pkg/Cargo.toml.orig" "$dir/Cargo.toml"; then
    echo "  differs: crates/$name/Cargo.toml" >&2
    return 1
  fi

  # Only packaged paths count: the crate's package include list, not the
  # whole directory, is the published surface. A packaged file missing from
  # the tree is a difference too.
  local differs=0
  while IFS= read -r p; do
    case "$p" in
      Cargo.toml|.cargo_vcs_info.json|Cargo.lock|Cargo.toml.orig) continue ;;
    esac
    if ! cmp -s "$pkg/$p" "$dir/$p"; then
      echo "  differs: crates/$name/$p" >&2
      differs=1
    fi
  done < <(tar -tzf "$work/c.crate" | sed -n "s|^${name}-${ver}/||p" | grep -v '/$')
  return "$differs"
}

mode="pr"
if [ "${1:-}" = "--include-fno" ]; then
  mode="release"
elif [ "${1:-}" = "--list-stale" ]; then
  mode="list-stale"
fi

crates="$SELF_VERSIONED"
if [ "$mode" = "release" ]; then
  crates="$crates fno"
fi

# list-stale's stdout is a clean, parseable crate-name list for a caller to
# act on; every informational line below goes to stderr in that mode only,
# so the two existing modes keep logging to stdout exactly as before.
info() {
  if [ "$mode" = "list-stale" ]; then
    echo "$@" >&2
  else
    echo "$@"
  fi
}

refused=()
stale=()
bad=0
for name in $crates; do
  ver="$(manifest_version "$name")"
  code="$(probe "$name" "$ver")" || code=000
  if [ "$code" = "404" ] || [ "$code" = "000" ]; then
    info "ok: $name $ver is not on crates.io; it publishes fresh"
    continue
  fi
  if [ "$code" != "200" ]; then
    info "  warn: crates.io probe for $name $ver answered $code; assuming unchanged"
    continue
  fi
  if ! tree_matches_registry "$name" "$ver"; then
    if [ "$mode" = "list-stale" ]; then
      stale+=("$name")
    else
      refused+=("$name $ver is already on crates.io and its tree changed; bump crates/$name/Cargo.toml")
      bad=1
    fi
  else
    info "ok: $name $ver matches the published copy"
  fi
done

if [ "$mode" = "list-stale" ]; then
  for name in "${stale[@]:-}"; do
    [ -n "$name" ] && printf '%s\n' "$name"
  done
  exit 0
fi

# Release mode only: a dependency bump is an fno bump. fno must be
# unpublished whenever one of its library dependencies is, so the published
# fno never asks crates.io for a version that is not there.
if [ "$mode" = "release" ]; then
  fno_ver="$(manifest_version fno)"
  fno_code="$(probe fno "$fno_ver")" || fno_code=000
  if [ "$fno_code" = "200" ]; then
    for dep in $DEPENDENCIES_OF_FNO; do
      dep_ver="$(manifest_version "$dep")"
      dep_code="$(probe "$dep" "$dep_ver")" || dep_code=000
      if [ "$dep_code" = "404" ]; then
        refused+=("fno $fno_ver is already on crates.io while $dep $dep_ver is not; a dependency bump is an fno bump")
        bad=1
      fi
    done
  fi
fi

if [ "$bad" -ne 0 ]; then
  echo "publish freshness preflight refused:" >&2
  if [ "${#refused[@]}" -gt 0 ]; then
    for r in "${refused[@]}"; do
      echo "  refuse: $r" >&2
    done
  fi
  exit 1
fi
echo "publish freshness: every checked crate's tree matches its published version"
