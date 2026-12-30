//! The download leg of `fno update`: install the release tarball CI built
//! for the source's crates/ rev, so an update never compiles when CI already
//! did. `main-binaries.yml` builds one tarball per platform on each main merge
//! that touches crates/ and uploads it to the rolling `bin-cache` pre-release
//! as `fno-bin-<crates_rev>-<platform>.tar.gz`, beside a `.sha256` file.
//!
//! Keyed by the crates/ subtree rev, not HEAD: that is the rev the binaries
//! bake in and the rev the freshness verdict compares, so a Python-only merge
//! reuses the last tarball instead of waiting on a build.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::install::agent_link;
pub(crate) use fno_agent::release_fetch::{
    curl_auth_config, curl_to, download_verified, github_token, release_repo,
};

pub(crate) const BIN_CACHE_TAG: &str = "bin-cache";

const LOCAL_PROBE_SECS: u64 = 30;

/// The pair every tarball must carry: the `fno-agent` client and the
/// `fno` image. The standalone `footnote` harness left the tarball when
/// crates/footnote was retired; requiring it here refused every update. This
/// is the required core, not the inventory: swap_into lands every binary the
/// tarball carries, so a bin added to crates/fno-agent reaches machines
/// without this list learning about it.
pub(crate) const BINARIES: [&str; 2] = ["fno-agent", "fno"];

/// Shims the tarball carries only so an updater that predates the fold finds
/// the bins it requires (crates/fno/compat-bins). This updater never lands them.
const COMPAT_SHIMS: [&str; 2] = ["fno-agent-daemon", "fno-agent-worker"];

/// The compat stub's own markers: a sh shebang on the first line plus the
/// retirement line anywhere in the file. Only a file carrying both is the
/// no-op stub the old tarballs packed; a real binary fails the read or the
/// match, so the cleanup can never delete one.
const STUB_SHEBANG: &str = "#!/bin/sh";
const STUB_RETIREMENT: &str = "footnote is retired; use fno";

/// The CI matrix name for this host, or None where CI builds no tarball.
pub(crate) fn platform() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("macos-arm64"),
        ("macos", "x86_64") => Some("macos-x64"),
        ("linux", "x86_64") => Some("linux-x64"),
        ("linux", "aarch64") => Some("linux-arm64"),
        _ => None,
    }
}

pub(crate) fn asset_name(crates_rev: &str, platform: &str) -> String {
    format!("fno-bin-{crates_rev}-{platform}.tar.gz")
}

pub(crate) fn asset_url(crates_rev: &str, platform: &str) -> String {
    let repo = release_repo();
    format!(
        "https://github.com/{repo}/releases/download/{BIN_CACHE_TAG}/{}",
        asset_name(crates_rev, platform)
    )
}

/// The bin-cache asset naming the newest published rev, one `<rev> <platform>`
/// line per tarball. main-binaries.yml uploads it after the tarballs, so a
/// rev it names is downloadable.
pub(crate) const LATEST_MANIFEST: &str = "fno-bin-latest.txt";

/// The rev the latest manifest names for `platform`, or None.
pub(crate) fn manifest_rev(text: &str, platform: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let rev = words.next()?;
        (words.next() == Some(platform)
            && !rev.is_empty()
            && rev.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| rev.to_ascii_lowercase())
    })
}

/// The latest manifest's text through the download URL. That URL is not rate
/// limited, so machines behind one IP never spend the 60-an-hour REST
/// allowance on it.
fn fetch_latest_manifest() -> Result<String, String> {
    let url = format!(
        "https://github.com/{}/releases/download/{BIN_CACHE_TAG}/{LATEST_MANIFEST}",
        release_repo()
    );
    let dest = std::env::temp_dir().join(format!("fno-prebuilt-latest-{}.txt", std::process::id()));
    let _ = std::fs::remove_file(&dest);
    let fetched = curl_to(&url, &dest);
    let text = std::fs::read_to_string(&dest).unwrap_or_default();
    let _ = std::fs::remove_file(&dest);
    fetched?;
    Ok(text)
}

/// The newest published tarball rev for `platform`, from the latest manifest
/// only. The release listing is no substitute: branch builds upload there under
/// the same names, so its newest asset can be unmerged code.
pub(crate) fn newest_published(platform: &str) -> Result<String, String> {
    manifest_answer(fetch_latest_manifest(), platform)
}

/// The rev a manifest read names, or why `fno update` installs nothing by it.
fn manifest_answer(read: Result<String, String>, platform: &str) -> Result<String, String> {
    read.and_then(|text| {
        manifest_rev(&text, platform).ok_or_else(|| format!("it names no build for {platform}"))
    })
    .map_err(|why| format!("{LATEST_MANIFEST} cannot be read: {why}; run `fno update` again later"))
}

/// The curl run can fail before a status exists: spawn or wait. Typed so
/// the error seam stays off the string ratchet (docs/rust-style.md R6).
#[derive(Debug)]
pub(crate) enum CurlRunError {
    Spawn(std::io::Error),
    Wait(std::io::Error),
}

impl std::fmt::Display for CurlRunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CurlRunError::Spawn(e) => write!(f, "curl spawn: {e}"),
            CurlRunError::Wait(e) => write!(f, "curl wait: {e}"),
        }
    }
}

impl std::error::Error for CurlRunError {}

/// Run curl with the auth config on stdin: `args` are the pre-URL flags
/// (ending in `-K -`), `tail` the post-config arguments ending in the URL.
/// GitHub's anonymous-CDN surge (2026-11-08/09) 504'd unauthenticated
/// release downloads and reddened main; the token lifts the anonymous
/// throttle. The config rides stdin, so old curls (config files have been
/// in curl forever) need no new flag.
pub(crate) fn spawn_authed_curl(
    args: &[String],
    tail: &[String],
) -> Result<std::process::Output, CurlRunError> {
    use std::io::Write;
    let mut child = crate::process_admission::std_command("curl")
        .args(args)
        .args(tail)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(CurlRunError::Spawn)?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(curl_auth_config(github_token().as_deref()).as_bytes());
    }
    // unbounded wait is safe: every caller passes --max-time
    child.wait_with_output().map_err(CurlRunError::Wait)
}

/// Ok when CI published a tarball for `crates_rev`: its `.sha256` answers.
pub(crate) fn probe_published(crates_rev: &str, platform: &str) -> Result<(), String> {
    let dest = std::env::temp_dir().join(format!("fno-probe-{}.sha256", std::process::id()));
    let got = curl_to(
        &format!("{}.sha256", asset_url(crates_rev, platform)),
        &dest,
    );
    let _ = std::fs::remove_file(&dest);
    Ok(got?)
}

/// Download, verify and unpack the tarball for `crates_rev` into a fresh dir
/// under `staging_parent`. Returns the dir holding the four binaries. Every
/// Err names why, so the caller's compile fallback says what it replaced. A
/// failed fetch removes its staging dir.
pub(crate) fn fetch(crates_rev: &str, staging_parent: &Path) -> Result<PathBuf, String> {
    let platform = platform().ok_or("CI builds no binary for this platform")?;
    let staging = staging_parent.join(format!("prebuilt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    let fetched = fetch_into(crates_rev, platform, &staging);
    if fetched.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    fetched
}

fn fetch_into(crates_rev: &str, platform: &str, staging: &Path) -> Result<PathBuf, String> {
    let unpacked = download_verified(&asset_url(crates_rev, platform), staging)?;
    proves_rev(&unpacked, crates_rev)?;
    Ok(unpacked)
}

/// The unpacked client must report `crates_rev` from a clean build before
/// anything is swapped. A tarball that would fail the post-deploy verify is
/// refused here instead, so the caller compiles rather than wedging on it.
fn proves_rev(unpacked: &Path, crates_rev: &str) -> Result<(), String> {
    let mut probe = crate::process_admission::std_command(unpacked.join("fno-agent"));
    probe.args(["version", "--json"]);
    let out = crate::process_admission::output_bounded(&mut probe, LOCAL_PROBE_SECS)
        .map_err(|e| format!("the downloaded fno-agent did not run: {e}"))?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("the downloaded fno-agent version --json is not JSON: {e}"))?;
    let baked = v.get("crates_rev").and_then(serde_json::Value::as_str);
    let dirty = v.get("dirty").and_then(serde_json::Value::as_bool);
    if baked == Some(crates_rev) && dirty == Some(false) {
        Ok(())
    } else {
        Err(format!(
            "the downloaded fno-agent reports crates_rev {} dirty {}, want {crates_rev} clean",
            baked.unwrap_or("none"),
            dirty.map_or("unknown".to_string(), |d| d.to_string())
        ))
    }
}

/// Move every unpacked binary into `bin_dir`. The four core names must be
/// present (a truncated or foreign tarball refuses here and swaps nothing);
/// anything else the tarball carries is swapped too, so a bin added to
/// crates/fno-agent reaches machines whose install predates it. On
/// 2026-10-22 a four-name swap list dropped the new fno-gh-proxy and left
/// the `gh` shim execing a binary no install ever landed. Every copy lands
/// first as a temp file beside its target, and only then do the renames run,
/// so a failed copy leaves the old set whole. A rename over a running binary
/// is safe on unix: the live process keeps its old inode. A tarball that holds
/// `fno-agent` as a link lands it as a link.
pub(crate) fn swap_into(unpacked: &Path, bin_dir: &Path) -> Result<(), String> {
    let missing: Vec<&str> = BINARIES
        .iter()
        .copied()
        .filter(|n| !unpacked.join(n).is_file())
        .collect();
    if !missing.is_empty() {
        return Err(format!("the tarball lacks {}", missing.join(", ")));
    }
    let mut names: Vec<String> = match std::fs::read_dir(unpacked) {
        Ok(entries) => entries
            .filter_map(|e| e.ok())
            .filter(|e| e.path().is_file())
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !is_release_archive(n) && !COMPAT_SHIMS.contains(&n.as_str()))
            .collect(),
        Err(e) => return Err(format!("{}: {e}", unpacked.display())),
    };
    names.sort();
    agent_link::sort_for_landing(&mut names, unpacked);
    std::fs::create_dir_all(bin_dir).map_err(|e| format!("{}: {e}", bin_dir.display()))?;
    let mut staged: Vec<(PathBuf, PathBuf)> = Vec::new();
    for name in &names {
        let tmp = bin_dir.join(format!(".{name}.prebuilt-{}", std::process::id()));
        if let Err(e) = agent_link::stage(unpacked, name, &tmp) {
            let _ = std::fs::remove_file(&tmp);
            for (t, _) in &staged {
                let _ = std::fs::remove_file(t);
            }
            return Err(format!("{}: {e}", tmp.display()));
        }
        staged.push((tmp, bin_dir.join(name)));
    }
    for (tmp, dest) in &staged {
        std::fs::rename(tmp, dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    remove_installed_stub(bin_dir);
    remove_stray_archives(bin_dir);
    Ok(())
}

/// A release tarball or its sum is download residue, never a binary.
fn is_release_archive(name: &str) -> bool {
    name.ends_with(".tar.gz") || name.ends_with(".tar.gz.sha256")
}

/// Earlier installers left the downloaded archive in the bin dir. Best effort.
fn remove_stray_archives(bin_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(bin_dir) else {
        return;
    };
    for e in entries.filter_map(|e| e.ok()) {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with("fno-agent") && is_release_archive(&name) {
            std::fs::remove_file(e.path()).ok();
        }
    }
}

/// The tarball stopped carrying `footnote`, and swap_into lands only members
/// it carries, so a machine that took the compat stub would keep that no-op
/// script forever. Retire the name when the file is the stub script; any
/// other file, real binary included, is left alone. Best effort: a name the
/// next update can retire again is better than a failed update.
fn remove_installed_stub(bin_dir: &Path) {
    let path = bin_dir.join("footnote");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    if text.lines().next() == Some(STUB_SHEBANG) && text.contains(STUB_RETIREMENT) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fno_agent::release_fetch::parse_sha_line;

    #[test]
    fn asset_names_key_on_crates_rev_and_platform() {
        assert_eq!(
            asset_name("abc123", "macos-arm64"),
            "fno-bin-abc123-macos-arm64.tar.gz"
        );
        assert!(asset_url("abc123", "linux-x64")
            .ends_with("/releases/download/bin-cache/fno-bin-abc123-linux-x64.tar.gz"));
        let hex = "a".repeat(64);
        assert_eq!(parse_sha_line(&format!("{hex}  x.tar.gz\n")), Some(hex));
        assert_eq!(parse_sha_line("not-a-digest  x.tar.gz"), None);

        // Only the manifest names the newest build: an unread or foreign one
        // yields no rev, and says what to run.
        let read = |r: Result<&str, &str>| {
            manifest_answer(r.map(String::from).map_err(String::from), "linux-x64")
        };
        assert_eq!(read(Ok("AB12 linux-x64\n")), Ok("ab12".to_string()));
        for unread in [Err("curl exited 22"), Ok("ab12 macos-arm64\n")] {
            let why = read(unread).unwrap_err();
            assert!(why.contains("run `fno update` again"), "{why}");
        }
    }

    #[test]
    fn swap_leaves_no_release_archive_in_bin() {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        for name in BINARIES {
            std::fs::write(src.path().join(name), b"new").unwrap();
        }
        std::fs::write(src.path().join("fno-agent-linux-x64.tar.gz"), b"z").unwrap();
        std::fs::write(src.path().join("fno-agent-linux-x64.tar.gz.sha256"), b"h").unwrap();
        std::fs::write(dest.path().join("fno-agent-linux-x64.tar.gz"), b"old").unwrap();
        swap_into(src.path(), dest.path()).unwrap();
        let mut got: Vec<String> = std::fs::read_dir(dest.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        got.sort();
        assert!(got.iter().all(|n| !n.contains(".tar.gz")), "{got:?}");
    }

    #[test]
    fn swap_skips_the_compat_shims_and_the_shims_delegate_to_the_image() {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        for name in BINARIES.iter().chain(COMPAT_SHIMS.iter()) {
            std::fs::write(src.path().join(name), b"new").unwrap();
        }
        swap_into(src.path(), dest.path()).unwrap();
        for name in COMPAT_SHIMS {
            assert!(!dest.path().join(name).exists(), "{name} landed");
        }
        let shipped = Path::new(env!("CARGO_MANIFEST_DIR")).join("compat-bins");
        for (name, lane) in COMPAT_SHIMS.iter().zip(["daemon", "worker"]) {
            let text = std::fs::read_to_string(shipped.join(name)).unwrap();
            assert!(text.starts_with("#!/bin/sh\n"), "{text}");
            assert!(
                text.contains(&format!("agent internal runtime {lane} ")),
                "{text}"
            );
        }
    }

    #[test]
    fn swap_moves_every_tarball_binary_or_none() {
        let src = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        for name in &BINARIES[..1] {
            std::fs::write(src.path().join(name), b"new").unwrap();
        }
        std::fs::write(dest.path().join("fno-agent"), b"old").unwrap();
        let err = swap_into(src.path(), dest.path()).unwrap_err();
        assert_eq!(err, "the tarball lacks fno", "{err}");
        assert_eq!(
            std::fs::read(dest.path().join("fno-agent")).unwrap(),
            b"old"
        );

        // The pair swaps; so does anything else the tarball carries (a bin
        // added to crates/fno-agent after this machine's first install).
        std::fs::write(src.path().join(BINARIES[1]), b"new").unwrap();
        std::fs::write(src.path().join("fno-gh-proxy"), b"proxy").unwrap();
        swap_into(src.path(), dest.path()).unwrap();
        for name in BINARIES {
            assert_eq!(std::fs::read(dest.path().join(name)).unwrap(), b"new");
        }
        assert_eq!(
            std::fs::read(dest.path().join("fno-gh-proxy")).unwrap(),
            b"proxy"
        );
        let leftovers = std::fs::read_dir(dest.path()).unwrap().count();
        assert_eq!(leftovers, BINARIES.len() + 1);
    }

    #[test]
    fn update_retires_the_stub_script_but_never_a_real_binary() {
        let dir = tempfile::tempdir().unwrap();
        let stub = dir.path().join("footnote");
        std::fs::write(
            &stub,
            "#!/bin/sh\n# Compat stub: the standalone footnote harness is retired. Use fno.\necho \"footnote is retired; use fno\" >&2\nexit 1\n",
        )
        .unwrap();
        remove_installed_stub(dir.path());
        assert!(!stub.exists(), "the stub script must go");

        // A real binary fails the read; a script without the retirement
        // marker is someone else's file. Neither is touched.
        let bin = dir.path().join("footnote");
        std::fs::write(&bin, b"\xcf\xfa\xed\xfe old harness binary").unwrap();
        remove_installed_stub(dir.path());
        assert_eq!(
            std::fs::read(&bin).unwrap(),
            b"\xcf\xfa\xed\xfe old harness binary"
        );

        std::fs::write(&bin, "#!/bin/sh\nexec real-harness \"$@\"\n").unwrap();
        remove_installed_stub(dir.path());
        assert!(bin.exists(), "a real script must stay");
    }
    #[test]
    fn curl_auth_config_carries_the_bearer_only_with_a_token() {
        let anon = curl_auth_config(None);
        assert!(
            anon.contains("Accept: application/vnd.github+json"),
            "{anon}"
        );
        assert!(!anon.contains("Authorization"), "{anon}");

        let authed = curl_auth_config(Some("tok123"));
        assert!(authed.contains("Authorization: Bearer tok123"), "{authed}");
        assert!(
            authed.contains("Accept: application/vnd.github+json"),
            "{authed}"
        );

        // A blank token reads as anonymous, not as a malformed header.
        let blank = curl_auth_config(Some("   "));
        assert!(!blank.contains("Authorization"), "{blank}");
    }
}
