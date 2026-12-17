//! macOS signing for the binaries an update places.
//!
//! The signature decides what each launch costs. Every exec of a non-Apple
//! binary waits on syspolicyd, and an un-notarized Developer ID signature
//! with the hardened runtime is assessed as such on each launch: measured
//! under fleet load, `fno --version` took 9-12s Developer ID signed against
//! 6-8s ad-hoc. The fleet launches `fno` and `fno-agent` several times a
//! second, so the hot binaries get the cheap signature.
//!
//! Three outcomes per binary. A notarized binary (a CI release build) keeps
//! its signature: a local re-sign would strip the notarization. The daemon,
//! launched once and the parent whose privacy grants its children use, takes
//! the keychain's `Developer ID Application` identity when one answers, so
//! its grants and its Login Items label survive updates. Every other binary
//! is signed ad-hoc under its fixed `dev.fno.<stem>` identifier. An ad-hoc
//! designated requirement is the cdhash, so grants made to those binaries
//! reset on update; a CLI's grants normally belong to the terminal that
//! runs it.
//!
//! Best effort by design: a failed sign warns and continues rather than
//! failing an install that already succeeded. The Python `fno` console
//! script cannot carry a signature at all: it is a script, not a Mach-O.

use std::path::Path;
use std::process::Command;

/// The distribution identity class. An `Apple Development` cert also
/// produces a valid signature that Gatekeeper still refuses, so only this
/// class counts.
const IDENTITY_CLASS: &str = "Developer ID Application";

/// Every fno Mach-O in `bin_dir`: the front door, the fno-agent triad, and
/// the helpers other builds drop beside them (`fno-books`, `fno-gh-proxy`,
/// `fnob`). Found by scanning, not by a fixed list, so a bin is signed the
/// day it appears, not the day someone notices it ad hoc. Symlinks and
/// scripts are skipped: a script is not a Mach-O and cannot carry a
/// signature.
fn placed_stems(bin_dir: &Path, suffix: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(bin_dir) else {
        return Vec::new();
    };
    let mut stems: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let stem = name.strip_suffix(suffix)?;
            let ours = stem == "fno" || stem == "fnob" || stem.starts_with("fno-");
            (ours && is_mach_o(&e.path())).then(|| stem.to_string())
        })
        .collect();
    stems.sort();
    stems
}

/// True when the file opens with a Mach-O or fat-binary magic number, in
/// either byte order.
fn is_mach_o(path: &Path) -> bool {
    use std::io::Read;
    let mut magic = [0u8; 4];
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    if f.read_exact(&mut magic).is_err() {
        return false;
    }
    matches!(
        u32::from_be_bytes(magic),
        0xfeed_face | 0xfeed_facf | 0xcefa_edfe | 0xcffa_edfe | 0xcafe_babe | 0xbeba_feca
    )
}

/// The codesign identifier for a binary stem, in the fixed `dev.fno`
/// namespace. macOS ties permission grants to identifier plus team, so a
/// stable identifier keeps a user's grants across every version; an ad-hoc
/// build ties to the hash, which is why each rebuild re-prompts today.
fn identifier(stem: &str) -> String {
    format!("dev.fno.{stem}")
}

/// The first `Developer ID Application` identity line in
/// `security find-identity -v -p codesigning` output; None when the
/// keychain holds only other identity classes. An `Apple Development`
/// line never matches.
fn parse_first_developer_id(output: &str) -> Option<String> {
    output.lines().find_map(|line| {
        let quoted = line.split('"').nth(1)?;
        quoted
            .starts_with(IDENTITY_CLASS)
            .then(|| quoted.to_string())
    })
}

fn discover_identity() -> Option<String> {
    let mut find = Command::new("security");
    find.args(["find-identity", "-v", "-p", "codesigning"]);
    let out = crate::process_admission::output_bounded(&mut find, 30).ok()?;
    if !out.status.success() {
        return None;
    }
    parse_first_developer_id(&String::from_utf8_lossy(&out.stdout))
}

/// The one binary that keeps a Developer ID signature: launched once by
/// launchd and the responsible parent of what it spawns, so its grants are
/// the ones worth keeping across updates.
const DEVELOPER_ID_STEM: &str = "fno-agent-daemon";

/// What an update does to one placed binary.
#[derive(Debug, PartialEq, Eq)]
enum Sign<'a> {
    /// Notarized already: re-signing would strip the notarization.
    Keep,
    DeveloperId(&'a str),
    AdHoc,
}

fn sign_for<'a>(stem: &str, notarized: bool, identity: Option<&'a str>) -> Sign<'a> {
    if notarized {
        return Sign::Keep;
    }
    match identity {
        Some(id) if stem == DEVELOPER_ID_STEM => Sign::DeveloperId(id),
        _ => Sign::AdHoc,
    }
}

/// The codesign arguments for one outcome, the binary path excluded. The
/// ad-hoc form carries no hardened runtime and no timestamp, so it never
/// crosses the network.
fn sign_args(sign: &Sign<'_>, stem: &str) -> Vec<String> {
    let ident = identifier(stem);
    match sign {
        Sign::Keep => Vec::new(),
        Sign::DeveloperId(id) => [
            "--force",
            "--sign",
            *id,
            "--identifier",
            ident.as_str(),
            "--options",
            "runtime",
            "--timestamp",
        ]
        .map(String::from)
        .to_vec(),
        Sign::AdHoc => ["--force", "--sign", "-", "--identifier", ident.as_str()]
            .map(String::from)
            .to_vec(),
    }
}

/// True when the binary carries a notarized Developer ID signature. A bare
/// Mach-O cannot hold a stapled ticket, so codesign may ask Apple online.
fn is_notarized(bin: &Path) -> bool {
    let mut check = Command::new("codesign");
    check
        .args(["--verify", "-R=notarized", "--check-notarization"])
        .arg(bin);
    crate::process_admission::output_bounded(&mut check, 30).is_ok_and(|out| out.status.success())
}

fn run_codesign(args: &[String], bin: &Path) -> Result<(), String> {
    let mut sign = Command::new("codesign");
    sign.args(args).arg(bin);
    // --timestamp asks the Apple timestamp server, so this read can cross the network
    let out = crate::process_admission::output_bounded(&mut sign, 120)
        .map_err(|e| format!("codesign: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Sign every placed binary present in `bin_dir`. macOS only, silent
/// elsewhere; one line per binary, one warning per failed binary. Never
/// fails the caller: the deploy already succeeded, and the next update
/// retries.
pub(crate) fn sign_placed(bin_dir: &Path, dry_run: bool) {
    if !cfg!(target_os = "macos") || !bin_dir.is_dir() {
        return;
    }
    let suffix = crate::doctor_update::exe_suffix();
    let present = placed_stems(bin_dir, suffix);
    if present.is_empty() {
        return;
    }
    let identity = present
        .iter()
        .any(|s| s == DEVELOPER_ID_STEM)
        .then(discover_identity)
        .flatten();
    for stem in present {
        let bin = bin_dir.join(format!("{stem}{suffix}"));
        let sign = sign_for(&stem, is_notarized(&bin), identity.as_deref());
        let how = match &sign {
            Sign::Keep => {
                println!(
                    "fno doctor update: {} keeps its notarized signature",
                    bin.display()
                );
                continue;
            }
            Sign::DeveloperId(_) => "Developer ID",
            Sign::AdHoc => "ad-hoc",
        };
        if dry_run {
            println!(
                "Would codesign ({how}): {} -> {}",
                bin.display(),
                identifier(&stem)
            );
            continue;
        }
        match run_codesign(&sign_args(&sign, &stem), &bin) {
            Ok(()) => println!("fno doctor update: signed {} ({how})", bin.display()),
            Err(e) => eprintln!(
                "fno doctor update: WARNING: codesign failed on {}: {e}",
                bin.display()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_daemon_takes_developer_id_and_notarized_bins_are_kept() {
        let id = Some("Developer ID Application: Example Dev (TEAM1234)");
        assert_eq!(sign_for("fno-agent-daemon", true, id), Sign::Keep);
        assert_eq!(sign_for("fno", true, None), Sign::Keep);
        assert_eq!(
            sign_for("fno-agent-daemon", false, id),
            Sign::DeveloperId("Developer ID Application: Example Dev (TEAM1234)"),
        );
        assert_eq!(sign_for("fno-agent-daemon", false, None), Sign::AdHoc);
        assert_eq!(sign_for("fno-agent", false, id), Sign::AdHoc);
        assert_eq!(
            sign_args(&Sign::AdHoc, "fno-agent"),
            [
                "--force",
                "--sign",
                "-",
                "--identifier",
                "dev.fno.fno-agent"
            ],
        );
    }

    #[test]
    fn placed_stems_take_every_fno_mach_o_and_skip_scripts_and_strangers() {
        let dir = std::env::temp_dir().join(format!("fno-codesign-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mach_o = [0xcf, 0xfa, 0xed, 0xfe, 0, 0, 0, 0];
        for name in [
            "fno",
            "fno-agent",
            "fno-books",
            "fno-gh-proxy",
            "fnob",
            "other",
        ] {
            std::fs::write(dir.join(name), mach_o).unwrap();
        }
        std::fs::write(dir.join("fno-autocontinue"), b"#!/bin/bash\n").unwrap();
        assert_eq!(
            placed_stems(&dir, ""),
            vec!["fno", "fno-agent", "fno-books", "fno-gh-proxy", "fnob"],
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_picks_the_developer_id_over_apple_development() {
        let out = concat!(
            "  1) AAA111 \"Developer ID Application: Example Dev (TEAM1234)\"\n",
            "  2) BBB222 \"Apple Development: Example Dev (TEAM5678)\"\n",
        );
        assert_eq!(
            parse_first_developer_id(out).as_deref(),
            Some("Developer ID Application: Example Dev (TEAM1234)"),
        );
    }

    #[test]
    fn parse_answers_none_without_a_developer_id_identity() {
        let out = "  1) BBB222 \"Apple Development: Example Dev (TEAM5678)\"\n   2 valid identities found\n";
        assert_eq!(parse_first_developer_id(out), None);
    }
}
