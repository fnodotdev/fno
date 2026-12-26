#![cfg(target_os = "linux")]
//! Proves the once-at-startup open-file raise
//! (`crates/fno-agent/src/bin/client.rs::main`, calling
//! `crate::spawn::subprocess_ask::raise_nofile_cap_for_children`) reaches a
//! real forked child of the `fno-agent` entry point, not only this test
//! process's own `getrlimit` reading. The test lowers its own soft limit
//! first, so a child that inherited it unraised would prove the opposite.

use std::process::Command;

#[test]
fn a_child_of_the_fno_agent_entry_point_sees_the_raised_limit() {
    let hard = unsafe {
        let mut limits = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &mut limits), 0);
        let lowered = libc::rlimit {
            rlim_cur: 512,
            rlim_max: limits.rlim_max,
        };
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &lowered), 0);
        limits.rlim_max
    };
    let expected: u64 = if hard == libc::RLIM_INFINITY {
        65536
    } else {
        hard.min(65536)
    };

    let out = Command::new(env!("CARGO_BIN_EXE_fno-agent"))
        .env("FNO_AGENT_TEST_PRINT_NOFILE_CHILD", "1")
        .output()
        .expect("fno-agent runs");

    let printed = String::from_utf8_lossy(&out.stdout);
    let seen: u64 = printed.trim().parse().unwrap_or_else(|_| {
        panic!(
            "not a number: stdout={printed:?} stderr={}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    assert_eq!(
        seen, expected,
        "a child of the fno-agent entry point saw soft nofile {seen}, want {expected} \
         (this test's own soft limit was lowered to 512 first, so this proves the raise \
         in main() ran and reached the child, not that the child merely inherited an \
         already-healthy limit)"
    );
}
