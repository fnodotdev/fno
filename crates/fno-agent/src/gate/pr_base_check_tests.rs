use super::*;
use crate::gate_probes::Run;

/// One fake probe answering the guard's whole git world from a case row:
/// whether the fetch succeeds, the merge-base sha (None fails it), the
/// behind count, and the two commit dates by ref.
struct Case {
    fetch_ok: bool,
    merge_base: Option<&'static str>,
    behind: &'static str,
    compare: &'static str,
    tip_epoch: Option<i64>,
    mb_epoch: Option<i64>,
    remotes: &'static str,
}

fn ok(stdout: String) -> Option<Run> {
    Some(Run {
        ok: true,
        code: Some(0),
        stdout,
        stderr: String::new(),
    })
}

fn run_of(c: &Case) -> impl Fn(&[&str], &Path) -> Option<Run> + '_ {
    move |args: &[&str], _dir: &Path| match (args.first(), args.get(1)) {
        (Some(&"git"), Some(&"remote")) => ok(c.remotes.into()),
        (Some(&"git"), Some(&"fetch")) => {
            if c.fetch_ok {
                ok(String::new())
            } else {
                Some(Run {
                    ok: false,
                    code: Some(128),
                    stdout: String::new(),
                    stderr: "fetch failed\n".into(),
                })
            }
        }
        (Some(&"git"), Some(&"merge-base")) => c.merge_base.map(|sha| Run {
            ok: true,
            code: Some(0),
            stdout: format!("{sha}\n"),
            stderr: String::new(),
        }),
        (Some(&"git"), Some(&"rev-list")) => ok(format!("{}\n", c.behind)),
        (Some(&"git"), Some(&"show")) => {
            let ref_name = *args.last().expect("git show carries a ref");
            if ref_name == c.compare {
                c.tip_epoch
            } else {
                c.mb_epoch
            }
            .map(|e| format!("{e}\n"))
            .and_then(ok)
        }
        _ => None,
    }
}

fn answer(c: &Case, base: &str) -> (i32, Option<String>) {
    let probe = run_of(c);
    check_stale_base(base, Path::new("/repo"), &probe, false)
}

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

#[test]
fn stale_branch_refuses_with_the_four_line_message() {
    let c = Case {
        fetch_ok: true,
        merge_base: Some(SHA),
        behind: "7",
        compare: "origin/main",
        tip_epoch: Some(1_000_000_000),
        mb_epoch: Some(900_000_000),
        remotes: "origin\n",
    };
    let (code, msg) = answer(&c, "origin/main");
    assert_eq!(code, 3);
    let msg = msg.expect("stale carries a message");
    assert!(msg.contains("days behind"), "{msg}");
    assert!(msg.contains("phantom deletions"), "{msg}");
    assert!(msg.contains("fno do pr push"), "{msg}");
    assert!(msg.contains("FNO_PR_BASE_OK=stale-acknowledged"), "{msg}");
}

#[test]
fn failed_fetch_fails_open_with_the_skipped_warning() {
    let c = Case {
        fetch_ok: false,
        merge_base: Some(SHA),
        behind: "0",
        compare: "origin/main",
        tip_epoch: None,
        mb_epoch: None,
        remotes: "origin\n",
    };
    let (code, msg) = answer(&c, "origin/main");
    assert_eq!(code, 0);
    assert!(msg.unwrap_or_default().contains("skipped"));
}
