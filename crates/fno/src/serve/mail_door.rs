//! The HQ composer's mail door: one bounded shell of the `fno` porcelain,
//! the same verdict shape the web share shows. It lives in the fno crate so
//! the argv, timeout and error policy stay in one place; the app reaches it
//! through `fno::app_api`.

use crate::sessions::process_admission::spawn_failure;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;

/// How long the send may run before the door names the timeout. The mux's
/// own mail door uses the same bound.
const MAIL_TIMEOUT: Duration = Duration::from_secs(20);

/// The sender stamp the HQ composer sends under: a display stamp, not a
/// session. The CLI accepts any XML-safe from-name (the web share passes
/// arbitrary viewer names through this door), and a lead reading the mail
/// sees where it came from.
pub const FROM: &str = "hq";

/// The sender stamp a chat composer send carries, so its mail reads apart
/// from an HQ composer send through the same door.
pub const FROM_CHAT: &str = "chat";

/// The env var naming the caller kind on a mail-send child. One name for
/// both stamp sites (this door and the mux's `mux_command`) so a rename on
/// one surface cannot silently drop the marker the agent reads.
pub(crate) const CALLER_KIND_ENV: &str = "FNO_CALLER_KIND";

/// Resolve the `fno` porcelain: `$FNO_BIN` wins, else bare `fno` on PATH.
/// Never `current_exe()`: this door also runs inside the desktop app, where
/// the running executable is `fno-app`, not the porcelain.
fn fno_bin() -> PathBuf {
    std::env::var_os("FNO_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("fno"))
}

/// The child argv after the binary (`run` owns the binary), factored out so
/// the unit test reads the exact door shape without spawning anything. The
/// `--` ends option parsing so operator text starting with `-` (e.g. a reply
/// of `--help`) is delivered as the message, not consumed as a CLI flag.
fn argv(target: &str, from_name: &str, text: &str) -> Vec<OsString> {
    ["mail", "send", "--from-name", from_name, "--", target, text]
        .iter()
        .map(OsString::from)
        .collect()
}

/// The door's outcome: the receipt the porcelain printed, or the reason it
/// refused. Either half is user-visible verbatim; a refused mail is a
/// result, not a Rust error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailVerdict {
    /// The porcelain's one-line stdout receipt.
    Sent(String),
    Queued(String),
    /// The child may have acted before its outcome became unavailable.
    Unknown,
    /// The first stderr line, or the timeout.
    Refused(String),
}

impl MailVerdict {
    /// The share page's steer-state token. Only a `Sent` verdict reads as
    /// `sent`, so a refused, queued or unknown outcome can never show as a
    /// delivery.
    pub fn state(&self) -> &'static str {
        match self {
            MailVerdict::Sent(_) => "sent",
            MailVerdict::Queued(_) => "queued",
            MailVerdict::Unknown => "unknown",
            MailVerdict::Refused(_) => "refused",
        }
    }

    /// The one-line notice a person reads: the porcelain's receipt on a
    /// delivery or a queue, the refusal reason verbatim, and for `Unknown`
    /// the warning that the message may have arrived anyway.
    pub fn notice(&self, target: &str) -> String {
        match self {
            MailVerdict::Sent(receipt) | MailVerdict::Queued(receipt) => receipt.clone(),
            MailVerdict::Unknown => {
                format!("mail {target}: outcome unknown; the message may have arrived")
            }
            MailVerdict::Refused(reason) => reason.clone(),
        }
    }
}

/// Run one send through the porcelain, bounded. The text is sanitized like
/// every other mail surface (control chars out, the 400-char cap holds), the
/// spawn joins the fleet census, and the CLI's one-line stdout verdict is the
/// receipt verbatim; a nonzero exit surfaces the first stderr line, never an
/// empty error.
pub async fn send(target: &str, from_name: &str, text: &str) -> MailVerdict {
    run(fno_bin(), None, target, from_name, text).await
}

/// The mux server's side of the same door: the mux `fno_bin()` resolution
/// (the mux server IS the porcelain, and nothing else hosts it) and the
/// `FNO_CALLER_KIND=mux` child stamp the shell it replaces carried. The
/// verdict type is the one the web share shows.
pub async fn send_mux(target: &str, from_name: &str, text: &str) -> MailVerdict {
    run(
        crate::mux::server::fno_bin(),
        Some("mux"),
        target,
        from_name,
        text,
    )
    .await
}

/// One bounded child run; the binary and the caller stamp come from the two
/// public doors so the argv, timeout and receipt rules live once.
async fn run(
    bin: PathBuf,
    caller: Option<&'static str>,
    target: &str,
    from_name: &str,
    text: &str,
) -> MailVerdict {
    let text = match crate::mux::server::agent_actions::sanitize_mail_text(text) {
        Ok(text) => text,
        Err(why) => return MailVerdict::Refused(why),
    };
    let mut command = Command::new(&bin);
    if let Some(kind) = caller {
        command.env(CALLER_KIND_ENV, kind);
    }
    command
        .args(argv(target, from_name, &text))
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let fut = crate::sessions::process_admission::tokio_output(&mut command);
    match tokio::time::timeout(MAIL_TIMEOUT, fut).await {
        Err(_) => MailVerdict::Unknown,
        Ok(Err(e)) => MailVerdict::Refused(spawn_failure(&format!("mail {target}"), &bin, &e)),
        Ok(Ok(o)) => verdict(
            o.status.code(),
            &String::from_utf8_lossy(&o.stdout),
            &String::from_utf8_lossy(&o.stderr),
            target,
        ),
    }
}

/// The door's verdict from one child run: the CLI's one-line stdout on
/// success, the first stderr line on failure, never an empty error.
fn verdict(code: Option<i32>, stdout: &str, stderr: &str, target: &str) -> MailVerdict {
    if code.is_none() {
        MailVerdict::Unknown
    } else if code == Some(14) {
        MailVerdict::Queued(crate::mux::server::first_line_or(stdout, "mail queued"))
    } else if code == Some(0) {
        MailVerdict::Sent(crate::mux::server::first_line_or(
            stdout,
            &format!("mailed {target}"),
        ))
    } else {
        MailVerdict::Refused(crate::mux::server::first_line_or(
            stderr,
            &format!("mail {target}: failed"),
        ))
    }
}

/// The reply argv: `fno mail reply --to <id> -- <body>`. The reply
/// routes by the answered message's lane, so the id is the only address.
fn reply_argv(id: &str, body: &str) -> Vec<OsString> {
    ["mail", "reply", "--to", id, "--", body]
        .iter()
        .map(OsString::from)
        .collect()
}

/// Run one reply through the porcelain, bounded: the same sanitize and
/// bounds as [`send`], with the msg id instead of a target for the receipt.
pub async fn reply(id: &str, body: &str) -> MailVerdict {
    let body = match crate::mux::server::agent_actions::sanitize_mail_text(body) {
        Ok(body) => body,
        Err(why) => return MailVerdict::Refused(why),
    };
    let mut command = Command::new(fno_bin());
    command
        .args(reply_argv(id, &body))
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let run = crate::sessions::process_admission::tokio_output(&mut command);
    match tokio::time::timeout(MAIL_TIMEOUT, run).await {
        Err(_) => MailVerdict::Unknown,
        Ok(Err(e)) => MailVerdict::Refused(format!("reply: {e}")),
        Ok(Ok(o)) => verdict(
            o.status.code(),
            &String::from_utf8_lossy(&o.stdout),
            &String::from_utf8_lossy(&o.stderr),
            &format!("reply {id}"),
        ),
    }
}

/// One unread bus row, exactly the keys `fno agent mail unread --json`
/// prints: sender, addressing, thread key, timestamps and the body.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct UnreadRow {
    pub id: String,
    pub thread: String,
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub kind: String,
    pub ts: String,
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub body: String,
}

/// The unread argv: `fno mail unread [-n name] --json`.
fn unread_argv(name: Option<&str>) -> Vec<OsString> {
    let mut parts = vec!["mail", "unread"];
    if let Some(name) = name {
        parts.extend(["-n", name]);
    }
    parts.push("--json");
    parts.into_iter().map(OsString::from).collect()
}

/// Read one name's unread rows through the porcelain, bounded. A timeout, a
/// nonzero exit or unparseable stdout is `None`, never empty-as-success: a
/// name with no mail reads as `Some` of an empty list, a broken read does not.
pub async fn unread(name: Option<&str>) -> Option<Vec<UnreadRow>> {
    let mut command = Command::new(fno_bin());
    command
        .args(unread_argv(name))
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let run = crate::sessions::process_admission::tokio_output(&mut command);
    let out = tokio::time::timeout(MAIL_TIMEOUT, run).await.ok()?.ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_door_argv_is_the_porcelain_send() {
        let a = argv("philip", FROM, "--help");
        let got: Vec<String> = a.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        assert_eq!(
            got,
            [
                "mail",
                "send",
                "--from-name",
                "hq",
                "--",
                "philip",
                "--help"
            ]
        );
    }

    #[test]
    fn a_failed_send_surfaces_the_first_stderr_line() {
        assert_eq!(verdict(None, "", "killed", "philip"), MailVerdict::Unknown);
        assert_eq!(
            verdict(Some(14), "queued", "", "philip"),
            MailVerdict::Queued("queued".into())
        );
        let v = verdict(Some(0), "", "", "philip");
        assert_eq!(v, MailVerdict::Sent("mailed philip".into()));
        let v = verdict(Some(1), "", "graph locked\nmore\n", "philip");
        assert_eq!(v, MailVerdict::Refused("graph locked".into()));
        let v = verdict(Some(1), "", "", "philip");
        assert_eq!(v, MailVerdict::Refused("mail philip: failed".into()));
        // one interpretation for both surfaces: the share state token and the
        // notice a person reads
        assert_eq!(v.state(), "refused");
        assert_eq!(v.notice("philip"), "mail philip: failed");
        assert_ne!(v.state(), "sent");
        assert_eq!(MailVerdict::Sent("m".into()).state(), "sent");
        assert_eq!(MailVerdict::Sent("m".into()).notice("philip"), "m");
        assert_eq!(MailVerdict::Queued("q".into()).state(), "queued");
        assert_eq!(MailVerdict::Queued("q".into()).notice("philip"), "q");
        assert_eq!(MailVerdict::Unknown.state(), "unknown");
        assert_eq!(
            MailVerdict::Unknown.notice("philip"),
            "mail philip: outcome unknown; the message may have arrived"
        );
    }
}
