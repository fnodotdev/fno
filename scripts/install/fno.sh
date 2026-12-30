#!/bin/sh
# fno.sh - the no-prerequisite install channel for fno.
#
# Served at https://fno.sh and run as:
#
#     curl -fsSL https://fno.sh | sh
#
# The only thing the user must already have is curl (or wget). The script
# installs the release binaries; no Python and no uv are involved:
#
#   1. pick this machine's release tarball (fno-agent-<platform>.tar.gz, the
#      pair: fno, fno-agent),
#   2. fetch it and its .sha256 from the GitHub release, and verify the sum
#      (a mismatch names both digests and touches nothing),
#   3. unpack it to a staging dir and run the staged `fno update --adopt`:
#      the front door proves the version, swaps the binaries into
#      ~/.fno/install/bin, links them into the PATH dir, and moves an old
#      wheel install over,
#   4. verify `fno version --json` and `fno-agent --version` answer, then put
#      the PATH dir on PATH in the shell profile (opt out with
#      FNO_NO_MODIFY_PATH to get a manual hint only).
#
# POSIX sh ONLY (runs unmodified under dash and macOS /bin/sh): no bashisms, no
# arrays, no `local`, no `set -o pipefail`. The script itself never reads its
# own stdin: under `curl | sh` that stdin is the pipe. On a machine with a
# controlling terminal, the interactive setup wizard runs at the end against
# /dev/tty; agents, CI and --yes keep the non-interactive setup. Every
# configuration is an env var.
#
# Env knobs:
#   FNO_VERSION          pin an exact release (`FNO_VERSION=1.2.3` -> tag v1.2.3)
#   FNO_INSTALL_TARBALL  install from a local tarball path or URL instead of the
#                        GitHub release (its sum is read from `<tarball>.sha256`);
#                        the clean-machine smokes use it before a release exists
#   FNO_INSTALL_DIR      the PATH dir the binaries are linked into (default
#                        ~/.local/bin); the binaries themselves live in
#                        ~/.fno/install/bin
#   FNO_NO_MODIFY_PATH   set to any non-empty value to skip the profile edit and
#                        print a manual PATH hint instead
#   FNO_NO_WIRE          set to any non-empty value to skip the plugin wiring step
#                        (every agent CLI on PATH gets the fno plugin otherwise;
#                        `fno do wizard` still chooses by hand); the
#                        non-interactive setup is skipped with it. A person on
#                        a terminal of a machine fno has not set up gets no
#                        wiring here: their first `fno` opens the wizard,
#                        which wires every found CLI
#
# The channel is read from the TREE this script sits in: the nightly tag stamps
# a dev version into .claude-plugin/plugin.json, so an install run from inside a
# nightly tree installs the nightly release binaries beside the nightly skills
# and hooks. Served standalone at fno.sh there is no tree and the latest stable
# release applies.
set -eu

# --- output helpers --------------------------------------------------------
# Progress + info go to stderr so a `curl | sh` caller's stdout stays clean and
# every failure path is detectable (message on stderr, non-zero exit).
say()  { printf 'fno: %s\n' "$*" >&2; }
die()  { printf 'fno: %s\n' "$*" >&2; exit "${2:-1}"; }

have() { command -v "$1" >/dev/null 2>&1; }

# fno does nothing without one of these on PATH already or installed next.
# The full wired set (crates/fno/src/setup/setup_autowire.rs HARNESS_LIST):
# claude, gemini, codex, opencode, pi, omp, agy, footnote. The notice below
# still only suggests the three most people reach for first.
have_agent_cli() {
	have claude || have gemini || have codex || have opencode \
		|| have pi || have omp || have agy || have footnote
}

# fetch_to <url> <file>: download over HTTPS, preferring curl, else wget.
# A github.com release download sends a bearer token when GH_TOKEN or
# GITHUB_TOKEN is set, so GitHub's anonymous-CDN surge cannot 504 the
# install. The header is github.com-only: FNO_INSTALL_TARBALL may point at
# a private mirror and the token must not leak there.
fetch_to() {
	_token="${GH_TOKEN:-${GITHUB_TOKEN:-}}"
	case "$1" in
	https://github.com/*) ;;
	*) _token="" ;;
	esac
	if have curl; then
		if [ -n "$_token" ]; then
			curl -fsSL --max-time 300 -H "Authorization: Bearer $_token" -o "$2" "$1"
		else
			curl -fsSL --max-time 300 -o "$2" "$1"
		fi
	elif have wget; then
		if [ -n "$_token" ]; then
			wget -qO "$2" --header "Authorization: Bearer $_token" "$1"
		else
			wget -qO "$2" "$1"
		fi
	else
		die "neither curl nor wget is available to fetch the release; install one and re-run."
	fi
}

# sha256_of <file>: the hex digest, from sha256sum or shasum.
sha256_of() {
	if have sha256sum; then
		sha256sum "$1" | cut -d' ' -f1
	elif have shasum; then
		shasum -a 256 "$1" | cut -d' ' -f1
	else
		die "neither sha256sum nor shasum is available to verify the release."
	fi
}

# --- plugin channel detection -----------------------------------------------
# plugin_channel and friends come from scripts/release/plugin-version.sh, the
# same helper .claude-plugin/postinstall.sh sources. Sourced only when it sits
# beside this script (an in-tree run); the served fno.sh copy needs nothing.
# $0 under `curl | sh` is the shell name, so the paths below never resolve and
# the stable channel stands.
FNO_RELEASE_REPO="${FNO_RELEASE_REPO:-fnodotdev/fno}"
FNO_DECLARED_VERSION=
FNO_CHANNEL=stable
detect_channel() {
	_dir=$(cd "$(dirname "$0")" 2>/dev/null && pwd) || return 0
	[ -f "$_dir/../release/plugin-version.sh" ] || return 0
	# shellcheck disable=SC1090,SC1091
	. "$_dir/../release/plugin-version.sh"
	[ -f "$_dir/../../.claude-plugin/plugin.json" ] || return 0
	FNO_DECLARED_VERSION=$(sed -n -E 's/.*"version"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' "$_dir/../../.claude-plugin/plugin.json" | head -n 1)
	[ -n "$FNO_DECLARED_VERSION" ] || { FNO_DECLARED_VERSION=; return 0; }
	FNO_CHANNEL=$(plugin_channel "$FNO_DECLARED_VERSION")
}

# pep_tag <version>: the release tag of a version in either spelling
# (1.2.3 -> v1.2.3, 0.4.0-rc.1 or 0.4.0rc1 -> v0.4.0rc1).
pep_tag() {
	printf 'v%s\n' "$(printf '%s' "$1" | sed -E 's/-dev\.([0-9]+)$/.dev\1/; s/-rc\.([0-9]+)$/rc\1/')"
}

# Choose the release to install. FNO_VERSION wins, then the tree's channel;
# stable takes the latest release. Sets FNO_TAG (`latest` means the newest
# non-prerelease, read through GitHub's latest-release redirect).
FNO_TAG=
resolve_source() {
	# FNO_VERSION, when PROVIDED (even empty), must be a real version - a malformed
	# pin fails loudly rather than silently installing latest.
	if [ "${FNO_VERSION+x}" = x ]; then
		case "$FNO_VERSION" in
			"")
				die "FNO_VERSION is set but empty; unset it to install the latest, or set an exact version like FNO_VERSION=1.2.3." ;;
			*[!0-9A-Za-z.+_-]*)
				die "FNO_VERSION='$FNO_VERSION' is not a valid version; use an exact version like FNO_VERSION=1.2.3." ;;
			[0-9]*)
				FNO_TAG=$(pep_tag "$FNO_VERSION")
				return 0 ;;
			*)
				die "FNO_VERSION='$FNO_VERSION' must start with a digit (e.g. 1.2.3)." ;;
		esac
	fi
	case "$FNO_CHANNEL" in
		nightly) FNO_TAG=nightly ;;
		rc) FNO_TAG=$(pep_tag "$FNO_DECLARED_VERSION") ;;
		*) FNO_TAG=latest ;;
	esac
}

# The release asset URL for this platform and tag.
release_url() {
	if [ "$FNO_TAG" = latest ]; then
		printf 'https://github.com/%s/releases/latest/download/fno-agent-%s.tar.gz\n' "$FNO_RELEASE_REPO" "$1"
	else
		printf 'https://github.com/%s/releases/download/%s/fno-agent-%s.tar.gz\n' "$FNO_RELEASE_REPO" "$FNO_TAG" "$1"
	fi
}

# api_digest <platform>: the sha256 GitHub recorded for this tag's asset. A
# release published before the .sha256 files shipped beside the archives still
# verifies against it. Prints nothing when the read fails or the digest is null.
api_digest() {
	if [ "$FNO_TAG" = latest ]; then
		_api="https://api.github.com/repos/$FNO_RELEASE_REPO/releases/latest"
	else
		_api="https://api.github.com/repos/$FNO_RELEASE_REPO/releases/tags/$FNO_TAG"
	fi
	fetch_to "$_api" "$_stage/release.json" || return 0
	_digest=$(awk -v n="\"name\": \"fno-agent-$1.tar.gz\"" '
		index($0, n) { hit = 1; next }
		hit && /"browser_download_url":/ { exit }
		hit && /"digest": "sha256:[0-9a-f]+"/ { sub(/.*"sha256:/, ""); sub(/".*/, ""); if (length($0) == 64) print; exit }
	' "$_stage/release.json")
	printf '%s\n' "$_digest"
}

# --- install ---------------------------------------------------------------
FNO_STATE="${FNO_STATE_DIR:-${HOME:-}/.fno}"
FNO_BIN="$FNO_STATE/install/bin"
FNO_LINK_DIR="${FNO_INSTALL_DIR:-${HOME:-}/.local/bin}"

# install_tarball <source> <platform>: fetch (or copy) the tarball and its
# .sha256, verify, unpack, and adopt it through the staged front door.
install_tarball() {
	_src="$1"
	_stage="$FNO_STATE/install/stage-$$"
	rm -rf "$_stage"
	mkdir -p "$_stage"
	_tar="$_stage/fno-agent-$2.tar.gz"
	case "$_src" in
		*://*)
			say "fetching the release binaries: $_src"
			_url="$_src"
			fetch_to "$_url" "$_tar" || { rm -rf "$_stage"; die "the release tarball fetch failed (offline, or the release does not exist yet): $_url"; }
			_name=${_url##*/}; _name=${_name%.tar.gz}
			fetch_to "$_url.sha256" "$_tar.sha256" || rm -f "$_tar.sha256"
			if [ ! -f "$_tar.sha256" ]; then
				_digest=$(api_digest "$2")
				[ -n "$_digest" ] || { rm -rf "$_stage"; die "the .sha256 fetch failed and the release records no digest: $_url.sha256"; }
				say "no .sha256 beside the release asset; verifying against the digest GitHub recorded for it."
				printf '%s  %s.tar.gz\n' "$_digest" "$_name" > "$_tar.sha256"
			fi
			;;
		*)
			[ -f "$_src" ] || { rm -rf "$_stage"; die "FNO_INSTALL_TARBALL=$_src is not a file."; }
			[ -f "$_src.sha256" ] || { rm -rf "$_stage"; die "no checksum beside the tarball: $_src.sha256"; }
			cp "$_src" "$_tar"
			cp "$_src.sha256" "$_tar.sha256"
			;;
	esac
	_want=$(cut -d' ' -f1 "$_tar.sha256")
	_got=$(sha256_of "$_tar")
	if [ "$_got" != "$_want" ]; then
		rm -rf "$_stage"
		die "sha256 mismatch for fno-agent-$2.tar.gz: expected ${_want:-none}, got ${_got:-none}. Nothing was installed."
	fi
	tar -xzf "$_tar" -C "$_stage" || { rm -rf "$_stage"; die "the tarball did not unpack."; }
	# --adopt lands every file in the stage dir, so the archive and its sum go first.
	rm -f "$_tar" "$_tar.sha256"
	[ -x "$_stage/fno" ] || { rm -rf "$_stage"; die "the tarball carries no executable fno front door."; }
	say "installing the binaries into $FNO_BIN and linking them into $FNO_LINK_DIR..."
	_log="$_stage.adopt.log"
	if FNO_INSTALL_DIR="$FNO_LINK_DIR" "$_stage/fno" update --adopt "$_stage" >"$_log" 2>&1; then
		cat "$_log" >&2
	elif grep -q 'unknown flag: --adopt' "$_log"; then
		# A front door released before --adopt existed: place it the same way.
		place_binaries "$_stage" || { rm -rf "$_stage" "$_log"; die "could not place the binaries into $FNO_BIN and $FNO_LINK_DIR."; }
	else
		cat "$_log" >&2
		rm -rf "$_stage" "$_log"
		die "the staged front door's --adopt run failed (its error is above)."
	fi
	rm -rf "$_stage" "$_log"
}

# place_binaries <dir>: what `fno update --adopt` does, for a front door that
# predates it: each binary and each PATH link lands as a temp file renamed
# over the old one, then the channel marker reads binary.
place_binaries() {
	mkdir -p "$FNO_BIN" "$FNO_LINK_DIR" || return 1
	for _b in fno fno-agent; do
		[ -x "$1/$_b" ] || { say "the tarball carries no $_b."; return 1; }
		cp "$1/$_b" "$FNO_BIN/.$_b.new" && chmod 755 "$FNO_BIN/.$_b.new" && mv -f "$FNO_BIN/.$_b.new" "$FNO_BIN/$_b" || return 1
		ln -sf "$FNO_BIN/$_b" "$FNO_LINK_DIR/.$_b.new" && mv -f "$FNO_LINK_DIR/.$_b.new" "$FNO_LINK_DIR/$_b" || return 1
	done
	printf 'binary\n' >"$FNO_STATE/install/channel"
}

# latest_version: the newest stable release's version, or nothing when it
# cannot be read. FNO_LATEST_VERSION overrides the lookup (offline machines,
# the smoke test). The release redirect costs no API quota.
latest_version() {
	if [ -n "${FNO_LATEST_VERSION:-}" ]; then
		printf '%s\n' "$FNO_LATEST_VERSION"
		return 0
	fi
	if have curl; then
		_final=$(curl -fsSL --max-time 30 -o /dev/null -w '%{url_effective}' "https://github.com/$FNO_RELEASE_REPO/releases/latest" 2>/dev/null) || return 0
		case "$_final" in
			*/releases/tag/*) _t=${_final##*/} ;;
			*) return 0 ;;
		esac
		_t=${_t#v}
		case "$_t" in
			[0-9]*) printf '%s\n' "$_t" ;;
		esac
	fi
}

# installed_version: the version the installed front door reports.
installed_version() {
	"$FNO_BIN/fno" version --json 2>/dev/null | sed -n -E 's/.*"package"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | head -n 1
}

# version_older <a> <b>: true when a is strictly older than b.
version_older() {
	[ "$1" != "$2" ] && [ "$(printf '%s\n%s\n' "$1" "$2" | sort -V | head -n 1)" = "$1" ]
}

# Prove the installed binaries answer before declaring success.
verify_install() {
	_out=$("$FNO_BIN/fno" version --json 2>&1) || die "INCOMPLETE install: '$FNO_BIN/fno version --json' failed: $(printf '%s' "$_out" | head -n 1)"
	FNO_VERIFIED_VERSION=$(printf '%s' "$_out" | sed -n -E 's/.*"package"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | head -n 1)
	"$FNO_BIN/fno-agent" --version >/dev/null 2>&1 ||
		die "INCOMPLETE install: '$FNO_BIN/fno-agent --version' did not answer."
}

# The post-install shim sweep: repair any fno* shim in the link dir that is
# missing, dangles, or resolves into a temp dir; fail loud when unrepairable.
shim_sweep() {
	"$FNO_BIN/fno" config setup shim-check --help >/dev/null 2>&1 || return 0
	"$FNO_BIN/fno" config setup shim-check --repair --bin-dir "$FNO_LINK_DIR" && return 0
	say "INCOMPLETE install: fno shims in $FNO_LINK_DIR are missing, dangle, or point into a temp dir and could not be relinked. Inspect: $FNO_BIN/fno config setup shim-check --bin-dir $FNO_LINK_DIR"
	return 1
}

# --- plugin auto-wire (detect-and-wire) -------------------------------------
# Every agent CLI on PATH gets the fno plugin without asking, and the command
# names every outcome. Best-effort: the CLI is already installed.
wire_harnesses() {
	[ -n "${FNO_NO_WIRE:-}" ] && return 0
	# A person on a fresh machine wires from the wizard's first screen on
	# their first `fno`, so the install itself stays quick.
	wizard_pending && return 0
	say "wiring the fno plugin into detected agent CLIs (set FNO_NO_WIRE to skip this)..."
	if ! "$FNO_BIN/fno" config setup auto-wire >&2; then
		say "plugin wiring did not finish; run 'fno do wizard' to wire by hand."
	fi
}

# A machine fno already set up: the same test the bare-`fno` first-run gate
# applies (wizard_term.rs first_run_needed): a wizard or setup marker in
# either sidecar home (the folded db/sidecar or the legacy sidecar), or a
# global config.toml that sets any key.
fno_configured() {
	for _dir in "$FNO_STATE/db/sidecar" "$FNO_STATE/sidecar"; do
		for _f in wizard-done setup-done setup-profile.toml; do
			[ -f "$_dir/$_f" ] && return 0
		done
	done
	[ -f "$FNO_STATE/config.toml" ] \
		&& grep -qv -e '^[[:space:]]*#' -e '^[[:space:]]*$' "$FNO_STATE/config.toml"
}

# A person on a terminal of a machine fno has not set up: their first bare
# `fno` opens the wizard, whose first screen wires every agent CLI it finds.
# FNO_YES and a machine with no controlling terminal (agents, CI) never get
# that first launch, so they keep the non-interactive setup.
wizard_pending() {
	[ -z "${FNO_YES:-}" ] && ! fno_configured && ( : </dev/tty ) 2>/dev/null
}

# The one run-once setup (config + wiring), best effort. The install stays
# quick for a person: setup waits for their first `fno`. This is also the
# installer's one and only "next:" line - report_success names what got
# installed, this names what to do about it, so the two are never printed
# twice or at odds. The no-agent-CLI notice below is informational, not a
# stop: fno still has config and gh/jq/git checks to run with or without
# one, so it never skips the rest of this function.
run_setup_once() {
	if ! have_agent_cli; then
		say "fno needs an agent CLI to do anything: install Claude Code (https://claude.com/download), Codex (https://developers.openai.com/codex/cli) or opencode (https://opencode.ai)."
	fi
	if [ -n "${FNO_NO_WIRE:-}" ]; then
		say "next: run 'fno --help' to get started."
		return 0
	fi
	_yes=""
	[ -n "${FNO_YES:-}" ] && _yes="--yes"
	if wizard_pending; then
		say "next: run fno. Its first screen wires every agent CLI it finds (Claude Code, Codex, OpenCode, ...) with one keypress."
		return 0
	fi
	if _out=$("$FNO_BIN/fno" config setup run --once $_yes --json 2>&1); then
		printf '%s\n' "$_out"
		if have claude || have codex || have opencode; then
			say "next: in your project folder, run your harness (claude, codex or opencode), then type /fno:target with one small task. In Codex, type \$fno:target."
		else
			say "next: run 'fno --help' to get started."
		fi
	else
		say "next: run 'fno config setup run --once --yes' by hand, then 'fno --help'."
	fi
}

# The profile a PATH line goes into, by login shell.
shell_profile() {
	case "$(basename "${SHELL:-sh}")" in
		zsh) printf '%s\n' "${ZDOTDIR:-$HOME}/.zshrc" ;;
		bash)
			if [ "$(uname -s 2>/dev/null)" = Darwin ]; then
				printf '%s\n' "$HOME/.bash_profile"
			else
				printf '%s\n' "$HOME/.bashrc"
			fi
			;;
		*) printf '%s\n' "$HOME/.profile" ;;
	esac
}

# --- success report --------------------------------------------------------
# Reports what got installed and wired. The one "next:" line that follows
# it is run_setup_once's job, never this function's - two functions both
# naming "the next step" is how the old script ended up printing two (or
# three) competing lines back to back.
report_success() {
	[ -n "${FNO_VERIFIED_VERSION:-}" ] || FNO_VERIFIED_VERSION="(version unreadable)"
	if [ -n "${FNO_KEPT_INSTALL:-}" ]; then
		say "kept fno $FNO_VERIFIED_VERSION in $FNO_BIN; nothing was installed."
	else
		say "installed fno $FNO_VERIFIED_VERSION into $FNO_BIN."
	fi
	shim_sweep || :
	case ":${PATH:-}:" in
		*":$FNO_LINK_DIR:"*)
			wire_harnesses
			return 0
			;;
	esac
	if [ -n "${FNO_NO_MODIFY_PATH:-}" ]; then
		say "installed, but $FNO_LINK_DIR is not on your PATH yet (FNO_NO_MODIFY_PATH set)."
		say "add it for this and future shells, e.g.:"
		say "    export PATH=\"$FNO_LINK_DIR:\$PATH\""
		wire_harnesses
		return 0
	fi
	_profile=$(shell_profile)
	_line="export PATH=\"$FNO_LINK_DIR:\$PATH\"  # added by fno.sh"
	if [ -f "$_profile" ] && grep -F "# added by fno.sh" "$_profile" >/dev/null 2>&1; then
		say "$_profile already adds $FNO_LINK_DIR to PATH."
	elif printf '\n%s\n' "$_line" >>"$_profile" 2>/dev/null; then
		say "added $FNO_LINK_DIR to PATH in $_profile."
	else
		say "installed, but could not edit $_profile; add $FNO_LINK_DIR to PATH yourself."
	fi
	say "restart your shell, or run this to use fno now:"
	say "    export PATH=\"$FNO_LINK_DIR:\$PATH\""
	wire_harnesses
}

# --- main ------------------------------------------------------------------
main() {
	# `--yes` (or FNO_YES=1): hand the run-once setup the same answer, so an
	# agent install never prompts. `sh -s -- --yes` is the pipe form.
	for _arg in "$@"; do
		case "$_arg" in
			--yes) FNO_YES=1 ;;
		esac
	done

	# footnote is not supported on native Windows yet (the agent runtime uses
	# POSIX flock + Unix-domain sockets).
	case "$(uname -s 2>/dev/null)" in
		MINGW* | MSYS* | CYGWIN* | Windows_NT)
			die "footnote is not supported on native Windows yet. Please run under WSL2 (a Linux environment)."
			;;
	esac
	[ -n "${HOME:-}" ] || die "HOME is not set; fno installs under \$HOME/.fno."

	case "$(uname -s 2>/dev/null)/$(uname -m 2>/dev/null)" in
		Darwin/arm64) _plat=macos-arm64 ;;
		Darwin/x86_64) _plat=macos-x64 ;;
		Linux/x86_64) _plat=linux-x64 ;;
		Linux/aarch64 | Linux/arm64) _plat=linux-arm64 ;;
		*)
			die "no release binaries for $(uname -s 2>/dev/null)/$(uname -m 2>/dev/null): releases ship macOS arm64, macOS x86_64, Linux x86_64 and Linux aarch64. With a Rust toolchain (https://rustup.rs), build from source: cargo install --locked fno"
			;;
	esac

	detect_channel

	# Idempotency: a working binary install at the latest stable release, and
	# no explicit pin, is a no-op success with no download. An older stable
	# install falls through and upgrades. An unreadable latest keeps the
	# install and says so. Nightly and rc channels never compare to stable.
	if [ -z "${FNO_INSTALL_TARBALL:-}" ] && [ "${FNO_VERSION+x}" != x ] \
		&& [ "$(cat "$FNO_STATE/install/channel" 2>/dev/null)" = binary ] \
		&& [ -x "$FNO_BIN/fno" ] && "$FNO_BIN/fno" version --json >/dev/null 2>&1; then
		_have=$(installed_version)
		_have=${_have:-unknown}
		_latest=""
		case "$FNO_CHANNEL" in
			nightly | rc) ;;
			*) _latest=$(latest_version) ;;
		esac
		if [ -n "$_latest" ] && [ "$_have" != unknown ] && version_older "$_have" "$_latest"; then
			say "fno $_have is installed; the latest is $_latest. Upgrading."
		else
			if [ -n "$_latest" ]; then
				say "fno $_have is already installed at $FNO_BIN; the latest is $_latest. Nothing to do (fno update updates it)."
			else
				say "fno $_have is already installed at $FNO_BIN; the latest release could not be read. Nothing to do (fno update updates it)."
			fi
			FNO_KEPT_INSTALL=1
			verify_install
			report_success
			run_setup_once
			return 0
		fi
	fi

	if [ -n "${FNO_INSTALL_TARBALL:-}" ]; then
		install_tarball "$FNO_INSTALL_TARBALL" "$_plat"
	else
		resolve_source
		case "$FNO_CHANNEL" in
			nightly) say "channel nightly (${FNO_DECLARED_VERSION}): installing the nightly release binaries." ;;
			rc) say "channel rc: installing the candidate $FNO_TAG." ;;
		esac
		install_tarball "$(release_url "$_plat")" "$_plat"
	fi
	verify_install
	report_success
	run_setup_once
}

main "$@"
