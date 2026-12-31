//! The Linux self-lock that PROTOCOL.md's "The process" promises, applied
//! before `hello`.
//!
//! - Landlock: the pack folder, read-only, and no other file. The ruleset
//!   handles every filesystem right of ABI V1 and allows only reading files and
//!   listing folders beneath the pack. V1 is a hard requirement: a kernel that
//!   cannot enforce all of it is a refusal.
//! - seccomp: what Landlock V1 leaves open. No socket or other IPC endpoint, no
//!   `exec`, no reaching into another process (its memory, its file
//!   descriptors, a signal to it, its limits), no change to any file's length,
//!   mode, owner, times or extended attributes (V1 checks none of these), and
//!   no typing into a terminal. Every other call is allowed. A refused call
//!   fails with `EPERM`, so it can be told apart from Landlock's `EACCES`.
//!
//! Both bind the calling thread and every thread and process it starts later,
//! so `main` calls [`apply`] before any other thread exists. There is one path:
//! either part failing is an error, and the caller exits 4 before `hello`.
//!
//! What the sidecar opens once locked was found by tracing every call it makes
//! through the real-speech tests, on x86_64 and aarch64: the two pack files,
//! and on aarch64 `/proc/cpuinfo` (see `CPUINFO`). TinyASR runs on one thread,
//! so the CPU topology it reads from `/proc` and `/sys` for a thread pool is
//! never read. The same traces show none of the calls refused here once
//! locked: no signal, no `ioctl`, no `ftruncate`, and `prlimit64` only on
//! itself, at start.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::Path;

use landlock::{
    ABI, Access, AccessFs, BitFlags, CompatLevel, Compatible, PathBeneath, PathFd, PathFdError,
    Ruleset, RulesetAttr, RulesetCreated, RulesetCreatedAttr, RulesetStatus, make_bitflags,
};
use seccompiler::{
    BackendError, BpfProgram, SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition,
    SeccompFilter, SeccompRule, TargetArch,
};

/// What the pack folder allows: reading its files and listing it. Not
/// `Execute`, which `AccessFs::from_read` would add.
const PACK_ACCESS: BitFlags<AccessFs> = make_bitflags!(AccessFs::{ReadFile | ReadDir});

/// aarch64 only, read-only. libopus reads the CPU's features from this file
/// each time it makes a decoder (`celt/arm/armcpu.c`); unread, it reports none,
/// as if the CPU were ARMv4, and its run-time dispatch picks code for that CPU.
/// x86_64 libopus asks `cpuid` instead and reads no file.
#[cfg(target_arch = "aarch64")]
const CPUINFO: &str = "/proc/cpuinfo";

/// The errno a refused call returns: Landlock refuses with `EACCES`, so a
/// probe can tell which part refused it.
const REFUSED: u32 = libc::EPERM as u32;

/// Calls newer than the libc crate's table (Linux 6.13 and 6.17), by the
/// kernel's numbers, the same on x86_64 and aarch64 (`syscall_64.tbl`,
/// `scripts/syscall.tbl`). An older kernel has none of them.
const SYS_SETXATTRAT: i64 = 463;
const SYS_REMOVEXATTRAT: i64 = 466;
const SYS_FILE_SETATTR: i64 = 469;

/// The calls the filter refuses whatever their arguments, by the build
/// target's numbers.
const DENIED: [i64; 41] = [
    // Network and IPC endpoints. Without `socket` and `socketpair` no socket
    // can exist; the rest refuse one handed down at spawn.
    libc::SYS_socket,
    libc::SYS_socketpair,
    libc::SYS_connect,
    libc::SYS_bind,
    libc::SYS_listen,
    libc::SYS_accept,
    libc::SYS_accept4,
    libc::SYS_mq_open,
    libc::SYS_msgget,
    libc::SYS_semget,
    libc::SYS_shmget,
    // io_uring opens and connects sockets without the calls above.
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    // Running a program.
    libc::SYS_execve,
    libc::SYS_execveat,
    // Reading or writing another process, or taking its file descriptors.
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_pidfd_getfd,
    // A signal to any process, the daemon's say. The sidecar's own abort
    // signals through `tgkill`, which `rules` allows for this process.
    libc::SYS_kill,
    libc::SYS_tkill,
    libc::SYS_pidfd_send_signal,
    libc::SYS_rt_sigqueueinfo,
    // A file's length, mode, owner, times and extended attributes: Landlock V1
    // checks none of them, so a file outside the pack could be zeroed (the
    // daemon's config or database). The sidecar's own descriptors are the pack,
    // read-only, and its stdio pipes, so `ftruncate` goes too.
    libc::SYS_truncate,
    libc::SYS_ftruncate,
    libc::SYS_fchmod,
    libc::SYS_fchmodat,
    libc::SYS_fchmodat2,
    libc::SYS_fchown,
    libc::SYS_fchownat,
    libc::SYS_utimensat,
    libc::SYS_setxattr,
    libc::SYS_lsetxattr,
    libc::SYS_fsetxattr,
    libc::SYS_removexattr,
    libc::SYS_lremovexattr,
    libc::SYS_fremovexattr,
    SYS_SETXATTRAT,
    SYS_REMOVEXATTRAT,
    SYS_FILE_SETATTR,
];

/// x86_64 only: the older path calls for mode, owner and times, which aarch64
/// has no numbers for (it has only the `*at` calls above).
#[cfg(target_arch = "x86_64")]
const DENIED_X86_64: [i64; 6] = [
    libc::SYS_chmod,
    libc::SYS_chown,
    libc::SYS_lchown,
    libc::SYS_utime,
    libc::SYS_utimes,
    libc::SYS_futimesat,
];

/// x86_64 only. The x32 ABI enters the same kernel under the same audit arch,
/// so the filter's arch check lets it through. It numbers a call as its x86_64
/// number with this bit set, so each refused call is refused under that number
/// too, with the same rules.
#[cfg(target_arch = "x86_64")]
const X32_SYSCALL_BIT: i64 = 0x4000_0000;

/// x86_64 only: the refused calls that x32 numbers on its own (the kernel's
/// `syscall_64.tbl`, 512 and up), each with the x86_64 call whose rules it
/// takes. They also take `X32_SYSCALL_BIT`.
#[cfg(target_arch = "x86_64")]
const X32_OWN: [(i64, i64); 8] = [
    (514, libc::SYS_ioctl),
    (520, libc::SYS_execve),
    (521, libc::SYS_ptrace),
    (524, libc::SYS_rt_sigqueueinfo),
    (536, libc::SYS_rt_tgsigqueueinfo),
    (539, libc::SYS_process_vm_readv),
    (540, libc::SYS_process_vm_writev),
    (545, libc::SYS_execveat),
];

/// Each refused call and when: with no rule it is refused whatever its
/// arguments, with rules when any one of them matches.
type Rules = BTreeMap<i64, Vec<SeccompRule>>;

/// Why the process could not lock itself.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// The Landlock ruleset could not be built or enforced.
    #[error("landlock: {0}")]
    Landlock(#[from] landlock::RulesetError),
    /// A path to allow could not be opened to name it in the ruleset.
    #[error("landlock: {0}")]
    Path(#[from] PathFdError),
    /// The kernel enforced less than the whole ruleset.
    #[error("landlock: the kernel enforced the ruleset as {0:?}, not fully")]
    NotEnforced(RulesetStatus),
    /// The seccomp filter could not be compiled or installed.
    #[error("seccomp: {0}")]
    Seccomp(#[from] seccompiler::Error),
}

/// Locks this process to reading `pack`, with no socket, no `exec`, no signal
/// to another process and no change to any file. Call it before any other
/// thread exists.
pub fn apply(pack: &Path) -> Result<(), LockError> {
    restrict_files(pack)?;
    deny_syscalls(std::process::id())
}

fn restrict_files(pack: &Path) -> Result<(), LockError> {
    let ruleset = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessFs::from_all(ABI::V1))?
        .create()?;
    let ruleset = allow(ruleset, pack, PACK_ACCESS)?;
    #[cfg(target_arch = "aarch64")]
    let ruleset = allow(ruleset, Path::new(CPUINFO), AccessFs::ReadFile.into())?;
    match ruleset.restrict_self()?.ruleset {
        RulesetStatus::FullyEnforced => Ok(()),
        status => Err(LockError::NotEnforced(status)),
    }
}

/// Adds a rule allowing `access` beneath `path`. A path that does not exist has
/// nothing to allow, so the ruleset comes back as it was: with no pack folder
/// the lock holds with no file open to it, and each request fails
/// `model_load_failed`, as it would unlocked.
fn allow(
    ruleset: RulesetCreated,
    path: &Path,
    access: BitFlags<AccessFs>,
) -> Result<RulesetCreated, LockError> {
    match PathFd::new(path) {
        Ok(fd) => Ok(ruleset.add_rule(PathBeneath::new(fd, access))?),
        Err(PathFdError::OpenCall { source, .. }) if source.kind() == ErrorKind::NotFound => {
            Ok(ruleset)
        }
        Err(e) => Err(e.into()),
    }
}

fn deny_syscalls(pid: u32) -> Result<(), LockError> {
    let program = filter(pid).map_err(seccompiler::Error::from)?;
    seccompiler::apply_filter(&program)?;
    Ok(())
}

/// Allows every call but the refused ones, which fail with `REFUSED`. A call
/// made under another arch (i386 on x86_64, AArch32 on aarch64) kills the
/// process: seccompiler checks the arch first.
fn filter(pid: u32) -> Result<BpfProgram, BackendError> {
    let arch = TargetArch::try_from(std::env::consts::ARCH)?;
    SeccompFilter::new(
        with_x32(rules(pid)?),
        SeccompAction::Allow,
        SeccompAction::Errno(REFUSED),
        arch,
    )?
    .try_into()
}

/// The refused calls by the build target's numbers: `DENIED` whatever their
/// arguments, and four more only for some:
///
/// - `tgkill` and `rt_tgsigqueueinfo`, unless to a thread of this process
///   (`pid`, taken at [`apply`]): Rust's abort raises `SIGABRT` through
///   glibc's `tgkill(getpid(), gettid(), SIGABRT)`.
/// - `prlimit64`, unless on this process (0 or `pid`): lowering the daemon's
///   CPU limit would have the kernel kill it.
/// - `ioctl` with `TIOCSTI`, which types into a terminal; a dev run's stdio
///   may be one.
///
/// Each compares the argument's low 32 bits, all the kernel reads of a pid or
/// an `ioctl` request: a request with high bits set is still `TIOCSTI`.
fn rules(pid: u32) -> Result<Rules, BackendError> {
    let mut rules: Rules = denied().into_iter().map(|nr| (nr, Vec::new())).collect();
    let pid = u64::from(pid);
    let to_another = || SeccompRule::new(vec![low32(0, SeccompCmpOp::Ne, pid)?]);
    rules.insert(libc::SYS_tgkill, vec![to_another()?]);
    rules.insert(libc::SYS_rt_tgsigqueueinfo, vec![to_another()?]);
    let not_self = vec![
        low32(0, SeccompCmpOp::Ne, 0)?,
        low32(0, SeccompCmpOp::Ne, pid)?,
    ];
    rules.insert(libc::SYS_prlimit64, vec![SeccompRule::new(not_self)?]);
    let typing = low32(1, SeccompCmpOp::Eq, libc::TIOCSTI)?;
    rules.insert(libc::SYS_ioctl, vec![SeccompRule::new(vec![typing])?]);
    Ok(rules)
}

/// A condition on the low 32 bits of argument `index`.
fn low32(index: u8, op: SeccompCmpOp, value: u64) -> Result<SeccompCondition, BackendError> {
    SeccompCondition::new(index, SeccompCmpArgLen::Dword, op, value)
}

#[cfg(target_arch = "x86_64")]
fn denied() -> Vec<i64> {
    DENIED.iter().chain(&DENIED_X86_64).copied().collect()
}

#[cfg(not(target_arch = "x86_64"))]
fn denied() -> Vec<i64> {
    DENIED.to_vec()
}

/// Every rule again under its x32 number, and the x32 ABI's own numbers with
/// the rules of the call each one is.
#[cfg(target_arch = "x86_64")]
fn with_x32(native: Rules) -> Rules {
    let own = X32_OWN.iter().map(|(nr, call)| (*nr, native[call].clone()));
    let x32: Vec<(i64, Vec<SeccompRule>)> = native
        .iter()
        .map(|(nr, rules)| (*nr, rules.clone()))
        .chain(own)
        .map(|(nr, rules)| (nr | X32_SYSCALL_BIT, rules))
        .collect();
    native.into_iter().chain(x32).collect()
}

#[cfg(not(target_arch = "x86_64"))]
fn with_x32(native: Rules) -> Rules {
    native
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_filter_compiles_for_this_target() {
        assert!(!filter(std::process::id()).expect("it compiles").is_empty());
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn every_x32_number_takes_the_rules_of_the_call_it_is() {
        let native = rules(1234).expect("the rules build");
        for (nr, call) in X32_OWN {
            assert!(
                native.contains_key(&call),
                "x32's {nr} is {call}, not refused"
            );
        }
        let all = with_x32(native.clone());
        for (nr, rules) in &native {
            assert_eq!(all.get(&(nr | X32_SYSCALL_BIT)), Some(rules), "{nr}");
        }
        assert_eq!(all.len(), 2 * native.len() + X32_OWN.len());
    }
}
