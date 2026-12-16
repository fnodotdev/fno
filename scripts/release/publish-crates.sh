#!/usr/bin/env bash
# Publish the release's crates to crates.io. Called by release.yml's
# "crates.io (stable only)" step; dry_run=true rehearses with --dry-run.
#
# Modes:
#   (no flag)  The stable-release leg: stamps fno via sync-version.sh and
#              publishes all four crates, fno included.
#   --leaves   The leaf door (crates-publish.yml's publish-leaves job): no
#              stamp, no VERSION, freshness in PR mode, and the loop covers
#              the three self-versioned crates only - fno's version is the
#              release number, so it never publishes outside a release.
#
# Ordering law: this leg runs LAST in the stable publish job. The GitHub
# Release, the binaries and the tap are the user-facing artifacts, so a
# registry refusal must never block them. A size refusal (413 Payload Too
# Large, the crates.io 10 MiB cap) warns and names the skipped crate instead
# of failing the run: the crate stays off the registry for that release and
# a dependent crate that pins it is skipped with its own warning, since
# cargo cannot resolve a version the index does not hold. Every other
# failure still fails the run.
#
# Env: CHANNEL, VERSION, DRY_RUN come from the stable job; CARGO_REGISTRY_TOKEN,
# CRATES_UA and FRESHNESS_CACHE_DIR from the step.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
cd "$root"

mode="stable"
if [ "${1:-}" = "--leaves" ]; then
  mode="leaves"
fi

# The stable step's `if: env.CHANNEL == 'stable'` guard owns the channel
# check; leaf mode never touches the release number, so no VERSION.
version=""
if [ "$mode" = "stable" ]; then
  version="${VERSION:?VERSION is required}"
fi
dry_run="${DRY_RUN:-false}"

if [ "$mode" = "stable" ]; then
  # Main's manifests can lag a shipped stable, so publish the version the
  # resolve job printed: a workspace-only stamp, never committed.
  bash scripts/release/sync-version.sh "$version"
  # The decoupled-version preflight: a crate whose tree changed while its
  # manifest still reads a version crates.io has would be skipped by the
  # probe below and strand that change off the registry. It runs after the
  # stamp, so fno reads its release number here.
  bash scripts/release/check-publish-freshness.sh --include-fno

  # Matching pins: fno-agent and fno publish against the versions this
  # release uploads, each other's included. A pin that differs from the
  # dependency's manifest (a stale one, or a loose `0.0`) would resolve an
  # older registry copy, so the stable leg refuses before any upload.
  pin_bad=""
  for dep in fno-agent fno; do
    for sib in fno-mail fno-proto fno-agent; do
      line="$(grep -E "^${sib} *=" "crates/${dep}/Cargo.toml" || true)"
      [ -n "$line" ] || continue
      pin="$(printf '%s' "$line" | perl -ne 'if(/version\s*=\s*"([^"]*)"/ || /^\S+\s*=\s*"([^"]*)"/){print $1; exit}')"
      want="$(perl -ne 'if(/^version = "(.*)"/){print $1; exit}' "crates/${sib}/Cargo.toml")"
      if [ "$pin" != "$want" ]; then
        echo "::error::${dep} pins ${sib} ${pin:-<no version>} but crates/${sib} reads ${want}; set the pin to ${want} before the stable publish"
        pin_bad=1
      fi
    done
  done
  [ -z "$pin_bad" ] || exit 1
else
  # The leaf preflight keeps PR mode: the changed-tree-on-published-version
  # refusal covers the self-versioned crates, and fno is out of scope.
  bash scripts/release/check-publish-freshness.sh
fi

# crates.io uploads are permanent: a version already there is an idempotent
# skip, so a re-run after a partial publish never retries. Each crate
# publishes at its own manifest version: fno-mail and fno-proto version on
# their own API, so most releases skip them as already published. They go
# first: crates that pin them resolve them from the index. The class-home
# resolver lives in fno-proto's homes module, so no separate homes crate
# publishes.
skipped=""
if [ "$mode" = "stable" ]; then
  pairs="fno-mail:crates/fno-mail fno-proto:crates/fno-proto fno-agent:crates/fno-agent fno:crates/fno"
else
  pairs="fno-mail:crates/fno-mail fno-proto:crates/fno-proto fno-agent:crates/fno-agent"
fi
for pair in $pairs; do
  name="${pair%%:*}"
  dir="${pair#*:}"
  ver="$(perl -ne 'if(/^version = "(.*)"/){print $1; exit}' "${dir}/Cargo.toml")"

  # A sibling this crate pins that was skipped above cannot resolve on the
  # index, so the upload would die mid-loop; skip the dependent up front
  # with its own warning rather than a red step after it.
  dep_blocked=""
  for sib in fno-mail fno-proto fno-agent; do
    [ "$sib" = "$name" ] && continue
    grep -qE "^${sib} *=" "${dir}/Cargo.toml" || continue
    case " ${skipped} " in
      *" ${sib} "*) dep_blocked="${sib}" ;;
    esac
  done
  if [ -n "$dep_blocked" ]; then
    echo "::warning::${name} ${ver} skipped: its pinned dependency ${dep_blocked} is not on crates.io this release"
    skipped="${skipped:+$skipped }${name}"
    continue
  fi

  # crates.io answers 403 to a request with no User-Agent.
  code="$(curl -s -o /dev/null -w '%{http_code}' -A "$CRATES_UA" "https://crates.io/api/v1/crates/${name}/${ver}")"
  if [ "$code" = "200" ]; then
    echo "${name} ${ver} is already on crates.io - skipping"
    continue
  fi
  [ "$code" = "404" ] || echo "::warning::crates.io probe for ${name} ${ver} answered ${code}; publishing anyway"
  if [ "$dry_run" = "true" ]; then
    extra=()
    # A new version of fno-mail, fno-proto or fno-agent is not on crates.io
    # until the upload above lands, so the dry runs of the crates that
    # depend on them resolve them through the tree. A dry run uploads
    # nothing; the real publish needs no patch, because cargo waits for
    # the index after that upload.
    for sib in fno-mail fno-proto fno-agent; do
      # Only what this crate depends on: an unused patch rewrites the
      # lockfile and the dry run refuses a dirty tree.
      grep -qE "^${sib} *=" "${dir}/Cargo.toml" || continue
      extra+=(--config "patch.crates-io.${sib}.path=\"crates/${sib}\"")
    done
    cargo publish --dry-run --allow-dirty --manifest-path "${dir}/Cargo.toml" "${extra[@]}"
  else
    test -n "$CARGO_REGISTRY_TOKEN" || { echo "CARGO_REGISTRY_TOKEN not set; refusing to publish"; exit 1; }
    log="${RUNNER_TEMP:-${TMPDIR:-/tmp}}/publish-${name}.log"
    if ! cargo publish --allow-dirty --manifest-path "${dir}/Cargo.toml" 2>&1 | tee "$log"; then
      # The probe can miss a version (a 5xx, a policy change). The
      # registry's own refusal of a duplicate is the same skip.
      if grep -q "already exists on crates.io index" "$log"; then
        echo "${name} ${ver} is already on crates.io - skipping"
      elif grep -qE "status 413 Payload Too Large|max upload size is:" "$log"; then
        echo "::warning::${name} ${ver} skipped: the package is over the crates.io 10 MiB upload limit (413 Payload Too Large); it stays off the registry this release"
        skipped="${skipped:+$skipped }${name}"
      else
        exit 1
      fi
    fi
  fi
done

if [ -n "$skipped" ]; then
  echo "::warning::crates.io publish skipped: ${skipped}; the GitHub Release, the binaries and the tap already shipped above"
fi
