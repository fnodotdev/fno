//! One process-FFI module: the [`Pid`] type and every pid-scoped libc call.
//!
//! A raw u32 pid reaching `kill(2)` is the hazard this module closes: pid 0
//! signals the caller's own process group, and `pid_t` is signed, so a u32
//! above `i32::MAX` wraps negative - `u32::MAX` is -1, the every-process
//! broadcast target. Twelve hand-written range guards disagreed on whether
//! pid 1 is legal, and each new call site had to re-earn the guard. Here the
//! range is the type ([`Pid`] admits only 1..=i32::MAX; `kill(2)` takes a
//! [`Pid`]), and pid 1 stays a caller-side policy choice via
//! [`Pid::is_init`], because init is a real pid the type cannot refuse.
//!
//! The `proc_pidinfo`/sysctl readers live beside it so the crate pair
//! carries exactly one declaration of each hand-written kernel record
//! (`KinfoProcScratch`, `ProcBsdShortInfo`) and one body per read
//! (`start_time`, `zombie`, `cwd`, ...).
//!
//! Copy contract: `build.rs` copies this file's body (minus the single test
//! module) to `crates/fno/src/pid.rs`, the `chokepoint` pattern. Both crates
//! resolve `crate::pid` - fno by its own `pub mod pid;`, fno-agent by the
//! lib-root `pub use runtime::pid;` re-export - so the body uses only std
//! and libc: no `crate::` paths.

// The build.rs copy into fno may carry readers whose only callers live in
// this crate (the census/claims table walks), so a blanket allowance is the
// copy contract's honest shape: dead in the copy is dead in one crate, not a
// defect.
#![allow(dead_code)]

use std::fmt;
use std::num::NonZeroI32;
use std::path::PathBuf;
use std::process::Child;

/// A process id that cannot hold 0 or a wrapping value: 1..=i32::MAX.
///
/// Every pid that reaches `kill(2)`, `killpg(2)`, `waitpid(2)`, `getpgid(2)`
/// or a `proc_pidinfo` read travels as this type, so the range guard cannot
/// be forgotten at a call site. Pid 1 is admitted (init is a real pid);
/// callers whose policy is "never ours" check [`Pid::is_init`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Pid(NonZeroI32);

/// The typed verdict of one [`Pid::signal`] call. `AlreadyGone` is the
/// success-shaped arm: the target exiting between the caller's status read
/// and the send is the outcome the caller wanted. Any other errno (EPERM,
/// ...) is a loud, named failure.
#[derive(Debug)]
pub enum SignalResult {
    /// Signal delivered.
    Sent,
    /// The pid was already gone (ESRCH).
    AlreadyGone,
    /// The signal could not be delivered; the OS error names the cause.
    Failed(std::io::Error),
}

/// The create-time probe verdict shared by the claims holder probe and the
/// agents-view pid probe. `Refused` is a live holder refusing inspection
/// (EPERM/EACCES): it reads as alive, never as absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Creation {
    /// Epoch milliseconds of the process's birth.
    Created(i64),
    /// The kernel answered, but inspection is denied for this uid.
    Refused,
    /// No readable answer: gone, or unsupported.
    Absent,
}

/// Why a parse into [`Pid`] failed: the value is 0, negative, or above
/// `i32::MAX`, and none of those is a pid the kernel could hold. One arm,
/// because every refusal is the same story: the range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PidParseError;

impl fmt::Display for PidParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "not a valid pid: 0, negative, or above i32::MAX")
    }
}

impl std::error::Error for PidParseError {}

impl Pid {
    /// The only constructor from a raw value: 0 and anything above i32::MAX
    /// refuse, so a wrapping cast can never reach `kill(2)` through this
    /// type.
    pub fn new(raw: u32) -> Option<Pid> {
        let raw = i32::try_from(raw).ok()?;
        NonZeroI32::new(raw).filter(|p| p.get() > 0).map(Pid)
    }

    /// A spawned child's pid. A real child pid always fits: the largest
    /// pid_max any kernel ships (2^22 on Linux) sits far below i32::MAX.
    pub fn from_child(child: &Child) -> Pid {
        Pid::new(child.id()).expect("a spawned child's pid always fits 1..=i32::MAX")
    }

    /// SIGKILL the whole process group a spawned `child` leads, ignoring
    /// "already gone". Spawners setpgid their children, so the child's pid
    /// is its group's id; grandchildren die with it instead of holding a
    /// pipe open past the drain thread.
    pub fn kill_child_group(child: &Child) {
        let _ = Pid::from_child(child).signal_group(libc::SIGKILL);
    }

    /// This process's own pid (`getpid(2)` never fails and never answers 0
    /// in a user process).
    pub fn current() -> Pid {
        // SAFETY: getpid has no preconditions and always returns this
        // process's own pid, which is positive on every supported target.
        let raw = unsafe { libc::getpid() };
        Pid(NonZeroI32::new(raw).expect("getpid returns the caller's own pid, never 0"))
    }

    /// The `pid_t` value for a libc call that this module does not wrap
    /// (`waitpid(2)`, `getpgid(2)`).
    pub fn as_raw(self) -> libc::pid_t {
        self.0.get()
    }

    /// The pid as the u32 the wire, the registry and the CLI spell.
    pub fn as_u32(self) -> u32 {
        self.0.get() as u32
    }

    /// Pid 1: init/launchd. A real pid, refused only where the policy is
    /// "never ours".
    pub fn is_init(self) -> bool {
        self.0.get() == 1
    }

    /// Send `sig` to this pid, mapping the syscall result to a typed verdict.
    /// Signal 0 (`self.signal(0)`) is the permission/existence probe.
    pub fn signal(self, sig: i32) -> SignalResult {
        // SAFETY: kill takes a valid pid and a signal number and has no
        // memory effects; errno is read only on the error return.
        let rc = unsafe { libc::kill(self.0.get(), sig) };
        if rc == 0 {
            return SignalResult::Sent;
        }
        let err = std::io::Error::last_os_error();
        match err.raw_os_error() {
            Some(e) if e == libc::ESRCH => SignalResult::AlreadyGone,
            _ => SignalResult::Failed(err),
        }
    }

    /// Send `sig` to this pid's process group (`killpg(2)`). A group leader
    /// spawned with its own group carries `pgid == pid`, so the group is
    /// addressed by the same [`Pid`] that names the leader.
    pub fn signal_group(self, sig: i32) -> SignalResult {
        // SAFETY: killpg takes a valid group id (this pid, when it leads its
        // own group) and a signal number; no memory effects.
        let rc = unsafe { libc::killpg(self.0.get(), sig) };
        if rc == 0 {
            return SignalResult::Sent;
        }
        let err = std::io::Error::last_os_error();
        match err.raw_os_error() {
            Some(e) if e == libc::ESRCH => SignalResult::AlreadyGone,
            _ => SignalResult::Failed(err),
        }
    }

    /// True when `kill(pid, 0)` succeeds: the process exists AND this uid may
    /// signal it. EPERM reads false here - an unsignalable pid is never a
    /// same-uid worker.
    pub fn probe(self) -> bool {
        matches!(self.signal(0), SignalResult::Sent)
    }

    /// True when the process positively exists: `kill(pid, 0)` succeeds or
    /// fails with EPERM (there, just not ours to signal). ESRCH is the only
    /// absence.
    pub fn exists(self) -> bool {
        match self.signal(0) {
            SignalResult::Sent => true,
            SignalResult::Failed(e) => e.raw_os_error() == Some(libc::EPERM),
            SignalResult::AlreadyGone => false,
        }
    }

    /// Process start time in this OS's own units: macOS folds the BSD start
    /// to microseconds, Linux keeps the raw `/proc/<pid>/stat` starttime
    /// ticks. A per-host, per-boot quantity compared only for equality
    /// against a value captured for the SAME pid, never a wall clock.
    /// `None` when the process is gone or the read is unsupported.
    #[cfg(target_os = "macos")]
    pub fn start_time(self) -> Option<u64> {
        let info = self.bsd()?;
        Some(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
    }

    /// See the macOS arm.
    #[cfg(target_os = "linux")]
    pub fn start_time(self) -> Option<u64> {
        // /proc/<pid>/stat field 22 (1-based) is `starttime` in clock ticks
        // since boot. Split on the LAST ')' because comm can hold spaces and
        // parens.
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.0.get())).ok()?;
        let after = stat.rsplit_once(')')?.1;
        after.split_whitespace().nth(19)?.parse().ok()
    }

    /// See the macOS arm.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn start_time(self) -> Option<u64> {
        None
    }

    /// This process's start as epoch seconds, the reading psutil's
    /// `create_time` gives, so it compares against start times Python wrote.
    /// Its own method, not [`Pid::start_time`]: the token and the epoch read
    /// use different units on Linux and must never mix.
    #[cfg(target_os = "macos")]
    pub fn started_epoch(self) -> Option<f64> {
        self.start_time().map(|micros| micros as f64 / 1_000_000.0)
    }

    #[cfg(target_os = "linux")]
    pub fn started_epoch(self) -> Option<f64> {
        let ticks = self.start_time()? as f64;
        let stat = std::fs::read_to_string("/proc/stat").ok()?;
        let btime = stat
            .lines()
            .find_map(|line| line.strip_prefix("btime "))?
            .trim()
            .parse::<f64>()
            .ok()?;
        // SAFETY: sysconf reads a constant and has no preconditions.
        let hz = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        (hz > 0).then(|| btime + ticks / hz as f64)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn started_epoch(self) -> Option<f64> {
        None
    }

    /// The create-time probe: epoch milliseconds with the errno-aware
    /// Refused/Absent split the claims holder probe and the agents-view pid
    /// probe both need. A short read names its errno, so a live holder
    /// refusing inspection never reads as death.
    #[cfg(target_os = "macos")]
    pub fn created_ms(self) -> Creation {
        match self.bsd_checked() {
            Ok(info) => Creation::Created(
                (info.pbi_start_tvsec as i64) * 1000 + (info.pbi_start_tvusec as i64) / 1000,
            ),
            Err(e) => match e.raw_os_error() {
                Some(libc::EPERM) | Some(libc::EACCES) => Creation::Refused,
                _ => Creation::Absent,
            },
        }
    }

    #[cfg(target_os = "linux")]
    pub fn created_ms(self) -> Creation {
        let stat = match std::fs::read_to_string(format!("/proc/{}/stat", self.0.get())) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Creation::Refused,
            Err(_) => return Creation::Absent,
        };
        let Some(after) = stat.rsplit_once(')').map(|(_, tail)| tail) else {
            return Creation::Absent;
        };
        let Some(Ok(starttime)) = after.split_whitespace().nth(19).map(|v| v.parse::<i64>()) else {
            return Creation::Absent;
        };
        static BTIME: std::sync::OnceLock<Option<i64>> = std::sync::OnceLock::new();
        let Some(btime) = *BTIME.get_or_init(|| {
            let stat = std::fs::read_to_string("/proc/stat").ok()?;
            stat.lines()
                .find_map(|l| l.strip_prefix("btime ").and_then(|r| r.trim().parse().ok()))
        }) else {
            return Creation::Absent;
        };
        // SAFETY: sysconf reads a constant and has no preconditions.
        let tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if tck <= 0 {
            return Creation::Absent;
        }
        Creation::Created(btime * 1000 + starttime * 1000 / tck as i64)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn created_ms(self) -> Creation {
        Creation::Absent
    }

    /// True while `pid` is a zombie: dead but not yet reaped by its parent,
    /// so `kill(pid, 0)` keeps succeeding even though it holds no fds and
    /// serves nothing. An unreadable pid reads not-zombie: this read never
    /// invents a death.
    #[cfg(target_os = "macos")]
    pub fn zombie(self) -> bool {
        kinfo_p_stat(self.0.get()) == Some(libc::SZOMB as u8)
    }

    #[cfg(target_os = "linux")]
    pub fn zombie(self) -> bool {
        std::fs::read_to_string(format!("/proc/{}/stat", self.0.get()))
            .ok()
            .and_then(|s| Some(s.rsplit_once(')')?.1.trim_start().starts_with('Z')))
            .unwrap_or(false)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn zombie(self) -> bool {
        false
    }

    /// The parent pid: macOS through the BSD info, Linux through
    /// `/proc/<pid>/stat` (the ppid field after the last `)`), `None`
    /// where the read fails or the platform has no reader.
    #[cfg(target_os = "macos")]
    pub fn parent_pid(self) -> Option<u32> {
        Some(self.bsd()?.pbi_ppid)
    }

    #[cfg(target_os = "linux")]
    pub fn parent_pid(self) -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", self.0.get())).ok()?;
        // The command name may hold spaces and parens; fields resume after
        // the last `)`: state, then ppid.
        let rest = &stat[stat.rfind(')')? + 1..];
        rest.split_whitespace().nth(1)?.parse().ok()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn parent_pid(self) -> Option<u32> {
        None
    }

    /// The cwd of this pid through `PROC_PIDVNODEPATHINFO`, `None` when
    /// unreadable. A short read is a process that exited mid-read or a pid
    /// this uid cannot inspect: no cwd, never a verdict.
    #[cfg(target_os = "macos")]
    pub fn cwd(self) -> Option<String> {
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
        // SAFETY: `info` is a caller-owned zeroed buffer of exactly `size`
        // bytes; the kernel fills at most that.
        let written = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                libc::PROC_PIDVNODEPATHINFO,
                0,
                &mut info as *mut _ as *mut libc::c_void,
                size,
            )
        };
        if written != size {
            return None;
        }
        // `vip_path` is `[[c_char; 32]; 32]`, a libc workaround for
        // `[c_char; MAXPATHLEN]` (1024) that flattens identically since a 2D
        // fixed array has no inter-row padding.
        let bytes: &[libc::c_char] = unsafe {
            std::slice::from_raw_parts(
                info.pvi_cdir.vip_path.as_ptr().cast::<libc::c_char>(),
                32 * 32,
            )
        };
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        if end == 0 {
            return None;
        }
        let path_bytes: Vec<u8> = bytes[..end].iter().map(|&b| b as u8).collect();
        String::from_utf8(path_bytes).ok()
    }

    /// Linux: the `cwd(2)` symlink target under `/proc/<pid>/cwd`.
    #[cfg(target_os = "linux")]
    pub fn cwd(self) -> Option<String> {
        std::fs::read_link(format!("/proc/{}/cwd", self.0.get()))
            .ok()?
            .into_os_string()
            .into_string()
            .ok()
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn cwd(self) -> Option<String> {
        None
    }

    /// Every open file's path: macOS through `PROC_PIDLISTFDS` +
    /// `PROC_PIDFDVNODEINFO`, Linux through the `/proc/<pid>/fd` symlinks,
    /// empty where the process is gone or the platform has no reader.
    #[cfg(target_os = "macos")]
    pub fn open_file_paths(self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let fdinfo_size = std::mem::size_of::<libc::proc_fdinfo>();
        // SAFETY: null buffer, size 0: the call ANSWERS the needed buffer
        // size. errno is cleared first so a stale EPERM from an unrelated
        // earlier call cannot be honored.
        unsafe { *libc::__error() = 0 };
        let list_size = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                libc::PROC_PIDLISTFDS,
                0,
                std::ptr::null_mut(),
                0,
            )
        };
        if list_size <= 0 {
            return out;
        }
        let count = list_size as usize / fdinfo_size;
        let mut fds: Vec<libc::proc_fdinfo> = vec![unsafe { std::mem::zeroed() }; count];
        // SAFETY: `fds` is a caller-owned zeroed buffer of exactly
        // `list_size` bytes; the kernel fills at most that.
        let written = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr() as *mut libc::c_void,
                list_size,
            )
        };
        if written <= 0 {
            return out;
        }
        let filled = written as usize / fdinfo_size;
        for fd in &fds[..filled] {
            if fd.proc_fdtype != libc::PROX_FDTYPE_VNODE as libc::c_uint {
                continue;
            }
            // The per-fd read is `proc_pidfdinfo`, not `proc_pidinfo`: the
            // fd-level flavors share the process-level numbers (2 is
            // PROC_PIDFDVNODEPATHINFO there, PROC_PIDTASKALLINFO here), so
            // the old call asked for BSD/task info with an fd as the
            // flavor argument and every size check failed -
            // open_file_paths answered empty on every macOS (measured
            // 2026-11-30 against libc 0.2.189 and Darwin 25.3).
            const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;
            let mut info: VnodeFdInfoWithPath = unsafe { std::mem::zeroed() };
            let size = std::mem::size_of::<VnodeFdInfoWithPath>() as libc::c_int;
            // SAFETY: `info` is a caller-owned zeroed buffer of exactly
            // `size` bytes; `fd.proc_fd` names the fd this read describes.
            let got = unsafe {
                libc::proc_pidfdinfo(
                    self.0.get(),
                    fd.proc_fd,
                    PROC_PIDFDVNODEPATHINFO,
                    &mut info as *mut _ as *mut libc::c_void,
                    size,
                )
            };
            if got != size {
                continue;
            }
            // vip_path is [c_char; MAXPATHLEN] (libc models it [[c_char; 32];
            // 32]); the zeroed tail guarantees NUL termination.
            let path = unsafe {
                std::ffi::CStr::from_ptr(info.pvi.vip_path.as_ptr() as *const libc::c_char)
            };
            if let Ok(text) = path.to_str() {
                if !text.is_empty() {
                    out.push(PathBuf::from(text));
                }
            }
        }
        out
    }

    /// The established TCP peers of this pid: one `(remote address,
    /// remote port)` per open connection socket, read in-process through
    /// `proc_pidfdinfo` (`PROC_PIDFDSOCKETINFO`). The remote_control_watch
    /// arm reads it once per minute to see the Remote Control bridge
    /// connection, so the watch spawns no subprocess. Empty when the
    /// process is gone, unreadable, or holds no such socket: a refusal
    /// never invents a peer. Non-macOS answers empty: the read is Darwin
    /// ABI and no Linux fleet consumes the watch.
    #[cfg(target_os = "macos")]
    pub fn established_tcp_peers(self) -> Vec<(std::net::IpAddr, u16)> {
        let mut out = Vec::new();
        let fdinfo_size = std::mem::size_of::<libc::proc_fdinfo>();
        unsafe { *libc::__error() = 0 };
        // SAFETY: null buffer, size 0: the call ANSWERS the needed buffer
        // size; errno is cleared first so a stale error from an unrelated
        // earlier call cannot be honored.
        let list_size = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                libc::PROC_PIDLISTFDS,
                0,
                std::ptr::null_mut(),
                0,
            )
        };
        if list_size <= 0 {
            return out;
        }
        let count = list_size as usize / fdinfo_size;
        let mut fds: Vec<libc::proc_fdinfo> = vec![unsafe { std::mem::zeroed() }; count];
        // SAFETY: `fds` is a caller-owned zeroed buffer of exactly
        // `list_size` bytes; the kernel fills at most that.
        let written = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                libc::PROC_PIDLISTFDS,
                0,
                fds.as_mut_ptr() as *mut libc::c_void,
                list_size,
            )
        };
        if written <= 0 {
            return out;
        }
        let filled = written as usize / fdinfo_size;
        for fd in &fds[..filled] {
            if fd.proc_fdtype != libc::PROX_FDTYPE_SOCKET as libc::c_uint {
                continue;
            }
            // sys/proc_info.h fd-level selector; the libc crate names the
            // process-level constants only.
            const PROC_PIDFDSOCKETINFO: libc::c_int = 3;
            // tcp_sockinfo connection states: 4 is the established one.
            const TSI_S_ESTABLISHED: libc::c_int = 4;
            // The kernel's socket_fdinfo on this ABI is 792 bytes
            // (measured 2026-11-30, Darwin 25.3); 1024 leaves room. The
            // field offsets below follow sys/proc_info.h for LP64: the
            // fileinfo prefix is 24 bytes, socket_info runs
            // soi_type@152/soi_family@160, and soi_proto.pri_tcp starts at
            // 240 with insi_fport@240, insi_vflag@264, insi_faddr@272 and
            // tcpsi_state@320. A future Darwin that moves a field reads
            // family 0 and the row is skipped, never invented.
            let mut buf = [0u8; 1024];
            // SAFETY: `buf` is a caller-owned zeroed buffer of 1024 bytes;
            // the kernel writes at most `buf.len()`.
            let got = unsafe {
                libc::proc_pidfdinfo(
                    self.0.get(),
                    fd.proc_fd,
                    PROC_PIDFDSOCKETINFO,
                    buf.as_mut_ptr().cast::<libc::c_void>(),
                    buf.len() as libc::c_int,
                )
            };
            if got < 352 {
                continue;
            }
            let word = |off: usize| -> u32 {
                u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
            };
            if word(176) != libc::SOCK_STREAM as u32 || word(344) != TSI_S_ESTABLISHED as u32 {
                continue;
            }
            let port = u16::from_be_bytes([buf[264], buf[265]]);
            // insi_vflag: 1 is INI_IPV4, 2 is INI_IPV6. The IPv4 answer
            // sits in an in4in6_addr: three pad words, then the octets.
            let addr = match word(184) {
                x if x == libc::AF_INET as u32 => {
                    let octets = [buf[308], buf[309], buf[310], buf[311]];
                    Some(std::net::IpAddr::V4(std::net::Ipv4Addr::from(octets)))
                }
                x if x == libc::AF_INET6 as u32 => {
                    let octets: [u8; 16] = buf[296..312].try_into().unwrap_or([0; 16]);
                    Some(std::net::IpAddr::V6(std::net::Ipv6Addr::from(octets)))
                }
                _ => None,
            };
            if let Some(ip) = addr {
                out.push((ip, port));
            }
        }
        out
    }

    #[cfg(target_os = "linux")]
    pub fn open_file_paths(self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let entries = match std::fs::read_dir(format!("/proc/{}/fd", self.0.get())) {
            Ok(entries) => entries,
            Err(_) => return out,
        };
        for entry in entries.flatten() {
            if let Ok(target) = std::fs::read_link(entry.path()) {
                out.push(target);
            }
        }
        out
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    pub fn open_file_paths(self) -> Vec<PathBuf> {
        Vec::new()
    }

    /// See the macOS arm.
    #[cfg(not(target_os = "macos"))]
    pub fn established_tcp_peers(self) -> Vec<(std::net::IpAddr, u16)> {
        Vec::new()
    }

    /// Full-fill `PROC_PIDTBSDINFO` read; `None` on any short write (a pid
    /// that exited mid-read, a kernel task, another uid's process on some
    /// flavors). errno is NOT consulted here; readers that must tell a
    /// refusal from an absence use [`Pid::bsd_checked`].
    #[cfg(target_os = "macos")]
    pub fn bsd(self) -> Option<libc::proc_bsdinfo> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: `info` is a caller-owned zeroed buffer of exactly `size`
        // bytes; the kernel fills at most that.
        let written = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                libc::PROC_PIDTBSDINFO,
                0,
                &mut info as *mut _ as *mut libc::c_void,
                size,
            )
        };
        (written == size).then_some(info)
    }

    /// errno-aware [`Pid::bsd`]: errno is cleared before the call and read on
    /// ANY failed fill, because proc_pidinfo's failure return is not
    /// uniformly -1 (it can return 0 or a short fill) and a stale errno from
    /// an unrelated earlier call would otherwise be honored.
    #[cfg(target_os = "macos")]
    pub fn bsd_checked(self) -> Result<libc::proc_bsdinfo, std::io::Error> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        unsafe { *libc::__error() = 0 };
        // SAFETY: `info` is a caller-owned zeroed buffer of exactly `size`
        // bytes; the kernel fills at most that.
        let written = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                libc::PROC_PIDTBSDINFO,
                0,
                &mut info as *mut _ as *mut libc::c_void,
                size,
            )
        };
        if written == size {
            return Ok(info);
        }
        Err(std::io::Error::last_os_error())
    }

    /// Full-fill `PROC_PIDTASKINFO` read (resident size, thread count,
    /// lifetime CPU); `None` on any short write.
    #[cfg(target_os = "macos")]
    pub fn task(self) -> Option<libc::proc_taskinfo> {
        let mut task: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
        // SAFETY: `task` is a caller-owned zeroed buffer of exactly `size`
        // bytes; the kernel fills at most that.
        let got = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                libc::PROC_PIDTASKINFO,
                0,
                &mut task as *mut _ as *mut libc::c_void,
                size,
            )
        };
        (got == size).then_some(task)
    }

    /// Fill `handles` with thread handles through `PROC_PIDLISTTHREADS` and
    /// return how many entries were written (in entries, not bytes). A
    /// non-positive answer reads 0.
    #[cfg(target_os = "macos")]
    pub fn thread_handles(self, handles: &mut [u64]) -> usize {
        // libc has no PROC_PIDLISTTHREADS constant; the ABI value is stable
        // on Darwin.
        const PROC_PIDLISTTHREADS: libc::c_int = 6;
        // SAFETY: `handles` is a caller-owned buffer; the kernel writes at
        // most its byte length.
        let got = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                PROC_PIDLISTTHREADS,
                0,
                handles.as_mut_ptr().cast::<libc::c_void>(),
                (handles.len() * std::mem::size_of::<u64>()) as libc::c_int,
            )
        };
        if got <= 0 {
            return 0;
        }
        got as usize / std::mem::size_of::<u64>()
    }

    /// One thread's info through `PROC_PIDTHREADINFO`, addressed by the
    /// handle `Pid::thread_handles` wrote; `None` on any short write.
    #[cfg(target_os = "macos")]
    pub fn thread_info(self, handle: u64) -> Option<libc::proc_threadinfo> {
        let mut thread: libc::proc_threadinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_threadinfo>() as libc::c_int;
        // SAFETY: `thread` is a caller-owned zeroed buffer of exactly `size`
        // bytes; the kernel fills at most that.
        let written = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                libc::PROC_PIDTHREADINFO,
                handle,
                &mut thread as *mut _ as *mut libc::c_void,
                size,
            )
        };
        (written == size).then_some(thread)
    }

    /// The short BSD read (`PROC_PIDT_SHORTBSDINFO`): this pid's parent and
    /// command name, answered for any uid off macOS. A sandbox refuses it;
    /// a sandboxed caller reads `None`.
    #[cfg(target_os = "macos")]
    pub fn short_bsd(self) -> Option<(u32, String)> {
        // `<sys/proc_info.h>`: the libc crate carries neither the selector
        // nor the struct.
        const PROC_PIDT_SHORTBSDINFO: libc::c_int = 13;
        #[repr(C)]
        struct ProcBsdShortInfo {
            pbsi_pid: u32,
            pbsi_ppid: u32,
            pbsi_pgid: u32,
            pbsi_status: u32,
            pbsi_comm: [libc::c_char; 16],
            pbsi_rest: [u32; 8],
        }
        let mut info: ProcBsdShortInfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<ProcBsdShortInfo>() as libc::c_int;
        // SAFETY: `info` is a caller-owned zeroed buffer of exactly `size`
        // bytes; the kernel fills at most that.
        let written = unsafe {
            libc::proc_pidinfo(
                self.0.get(),
                PROC_PIDT_SHORTBSDINFO,
                0,
                &mut info as *mut _ as *mut libc::c_void,
                size,
            )
        };
        if written != size {
            return None;
        }
        let name: Vec<u8> = info
            .pbsi_comm
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| *c as u8)
            .collect();
        Some((info.pbsi_ppid, String::from_utf8_lossy(&name).into_owned()))
    }

    /// See the macOS arm.
    #[cfg(not(target_os = "macos"))]
    pub fn short_bsd(self) -> Option<(u32, String)> {
        None
    }
}

impl TryFrom<u64> for Pid {
    type Error = PidParseError;

    fn try_from(raw: u64) -> Result<Self, Self::Error> {
        let raw = i32::try_from(raw).map_err(|_| PidParseError)?;
        NonZeroI32::new(raw)
            .filter(|p| p.get() > 0)
            .map(Pid)
            .ok_or(PidParseError)
    }
}

impl TryFrom<i64> for Pid {
    type Error = PidParseError;

    fn try_from(raw: i64) -> Result<Self, Self::Error> {
        let raw = i32::try_from(raw).map_err(|_| PidParseError)?;
        NonZeroI32::new(raw)
            .filter(|p| p.get() > 0)
            .map(Pid)
            .ok_or(PidParseError)
    }
}

impl fmt::Display for Pid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.get())
    }
}

/// `struct proc_fileinfo` (sys/proc_info.h): the prefix of every fd-level
/// kernel fill. The libc crate names the process-level structs only, so
/// the fd-level reads declare the prefix here; 24 bytes on LP64.
#[cfg(target_os = "macos")]
#[repr(C)]
struct ProcFileinfo {
    fi_openflags: u32,
    fi_status: u32,
    fi_offset: i64,
    fi_type: i32,
    fi_guardflags: u32,
}

/// `struct vnode_fdinfowithpath`: what `proc_pidfdinfo` answers for
/// `PROC_PIDFDVNODEPATHINFO`. The libc crate carries the process-level
/// `proc_vnodepathinfo`, which embeds TWO `vnode_info_path`s; the fd-level
/// answer carries ONE after the fileinfo prefix.
#[cfg(target_os = "macos")]
#[repr(C)]
struct VnodeFdInfoWithPath {
    pfi: ProcFileinfo,
    pvi: libc::vnode_info_path,
}

#[cfg(target_os = "macos")]
const _: () = assert!(std::mem::size_of::<ProcFileinfo>() == 24);
#[cfg(target_os = "macos")]
const _: () = assert!(std::mem::size_of::<VnodeFdInfoWithPath>() == 1200);

/// libc does not export `kinfo_proc` on Apple targets, so the macOS zombie
/// read pins the one field it needs: the `extern_proc` prefix (p_un 16, two
/// pointers 16, p_flag 4) puts `p_stat` at byte 36 of the 648-byte record.
/// The ABI is stable on 64-bit Darwin. This is the crate pair's ONE
/// declaration; `proc_pidinfo`'s BSD-status read cannot answer a zombie
/// there (measured 2026-09-18: PROC_PIDTBSDINFO writes 0 bytes for a
/// `<defunct>` process).
#[cfg(target_os = "macos")]
#[repr(C, align(8))]
struct KinfoProcScratch {
    head: KinfoProcHead,
    tail: [u8; 768],
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct KinfoProcHead {
    p_un: [u8; 16],
    p_vmspace: u64,
    p_sigacts: u64,
    p_flag: libc::c_int,
    p_stat: u8,
}

/// The sysctl `KERN_PROC_PID` read behind [`Pid::zombie`] on macOS: the
/// `p_stat` byte, or `None` when the record cannot be read at all.
#[cfg(target_os = "macos")]
fn kinfo_p_stat(pid: libc::pid_t) -> Option<u8> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];
    let mut info: KinfoProcScratch = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of::<KinfoProcScratch>();
    // SAFETY: sysctl fills a caller-owned zeroed buffer; mib and size live
    // in this frame and are read only during the call.
    let done = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            4,
            &mut info as *mut _ as *mut libc::c_void,
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    (done == 0).then_some(info.head.p_stat)
}

#[cfg(test)]
mod tests {
    use super::{Creation, Pid, SignalResult};
    use std::process::Command;

    #[test]
    fn new_admits_only_real_pid_range() {
        // AC1-HP: 1..=i32::MAX round-trips as a pid_t.
        let lo = Pid::new(1).expect("1 is a real pid");
        assert_eq!(lo.as_raw(), 1);
        assert_eq!(lo.as_u32(), 1);
        // Display is the bare number, no wrapper.
        assert_eq!(lo.to_string(), "1");
        assert!(lo.is_init());
        let hi = Pid::new(i32::MAX as u32).expect("i32::MAX is the ceiling");
        assert_eq!(hi.as_raw(), i32::MAX);
        assert!(!hi.is_init());
        // AC2-EDGE: 0, u32::MAX and i32::MAX + 1 all refuse.
        assert!(Pid::new(0).is_none(), "pid 0 signals the caller's group");
        assert!(Pid::new(u32::MAX).is_none(), "u32::MAX wraps to -1");
        assert!(Pid::try_from((i32::MAX as u64) + 1).is_err());
        assert!(Pid::try_from(0u64).is_err());
        assert!(Pid::try_from(-1i64).is_err(), "negative pids refuse");
        assert!(Pid::try_from(0i64).is_err());
        assert!(Pid::try_from(i64::from(i32::MAX) + 1).is_err());
    }

    #[test]
    fn current_reads_own_pid() {
        let own = Pid::current();
        assert_eq!(own.as_u32(), std::process::id());
        assert!(own.probe(), "this process may signal itself");
        assert!(own.exists());
        assert!(!own.zombie());
        assert!(own.parent_pid().is_some_and(|pp| pp > 0));
    }

    #[test]
    fn start_time_reads_this_process_on_both_platforms() {
        // AC5-HP: the one start_time body answers on macOS and Linux. The
        // token is per-host, per-boot, compared only for equality, so the
        // assertion is presence, not a value.
        let own = Pid::current();
        assert!(own.start_time().is_some(), "own start time must read");
        assert!(own.started_epoch().is_some());
    }

    #[test]
    fn created_ms_answers_for_this_process() {
        assert!(matches!(Pid::current().created_ms(), Creation::Created(_)));
    }

    #[cfg(unix)]
    #[test]
    fn signal_reports_already_gone_for_reaped_child() {
        // AC3-HP: a reaped child's pid answers ESRCH, the success-shaped arm.
        let mut child = Command::new("sh")
            .args(["-c", "true"])
            .spawn()
            .expect("sh exists");
        let pid = Pid::from_child(&child);
        let status = child.wait().expect("wait");
        assert!(status.success());
        match pid.signal(libc::SIGTERM) {
            SignalResult::AlreadyGone => {}
            other => panic!("expected AlreadyGone, got {other:?}"),
        }
        assert!(!pid.exists());
        assert!(!pid.zombie(), "a reaped child is not a zombie");
    }

    #[cfg(unix)]
    #[test]
    fn signal_group_kills_the_childs_group_not_ours() {
        // AC4-HP: a child in its own group dies by killpg; the caller's own
        // group is untouched (this test still running proves it).
        use std::os::unix::process::{CommandExt, ExitStatusExt};
        let mut child = Command::new("sh")
            .args(["-c", "sleep 30"])
            .process_group(0)
            .spawn()
            .expect("sh exists");
        let pid = Pid::from_child(&child);
        assert!(pid.probe(), "the child is live");
        assert!(
            std::fs::read_link(format!("/proc/{}/cwd", pid.as_u32())).is_err()
                || cfg!(target_os = "macos")
                || Pid::current().cwd().is_some(),
            "cwd read must not misfire"
        );
        match pid.signal_group(libc::SIGKILL) {
            SignalResult::Sent => {}
            other => panic!("expected Sent, got {other:?}"),
        }
        let status = child.wait().expect("wait");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
    }

    /// The fd-level vnode read answers a real open file's path. This is
    /// the regression pin for the proc_pidinfo/proc_pidfdinfo mixup: the
    /// old call always answered an empty list.
    #[cfg(target_os = "macos")]
    #[test]
    fn open_file_paths_reads_an_open_file() {
        let dir = std::env::temp_dir().join(format!("pid-ofp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("marker.txt");
        std::fs::write(&file, b"x").unwrap();
        let f = std::fs::File::open(&file).unwrap();
        let paths = Pid::current().open_file_paths();
        assert!(
            paths.iter().any(|p| p == &file),
            "open file missing from the fd walk: {:?}",
            paths.first().map(|p| p.display().to_string())
        );
        drop(f);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The socket read answers a real loopback connection's peer. This
    /// pins the socket_fdinfo offset decode end to end.
    #[cfg(target_os = "macos")]
    #[test]
    fn established_tcp_peers_sees_a_loopback_connection() {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let conn = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        let peers = Pid::current().established_tcp_peers();
        assert!(
            peers.contains(&(std::net::IpAddr::from([127, 0, 0, 1]), port)),
            "loopback peer missing: {peers:?}"
        );
        drop(conn);
        drop(listener);
    }
}
