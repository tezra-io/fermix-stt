//! The Linux self-lock that PROTOCOL.md's "The process" promises, applied
//! before `hello`.
//!
//! - Landlock: the pack folder, read-only, and no other file. The ruleset
//!   handles every filesystem right of ABI V1 and allows only reading files and
//!   listing folders beneath the pack. V1 is a hard requirement: a kernel that
//!   cannot enforce all of it is a refusal.
//! - seccomp: no socket or other IPC endpoint, no `exec`, no reaching into
//!   another process. Every other call is allowed. A refused call fails with
//!   `EPERM`, so it can be told apart from Landlock's `EACCES`.
//!
//! Both bind the calling thread and every thread and process it starts later,
//! so `main` calls [`apply`] before any other thread exists. There is one path:
//! either part failing is an error, and the caller exits 4 before `hello`.
//!
//! What the sidecar opens once locked was found by tracing every call it makes
//! through the real-speech tests, on x86_64 and aarch64: the two pack files,
//! and on aarch64 `/proc/cpuinfo` (see `CPUINFO`). TinyASR runs on one thread,
//! so the CPU topology it reads from `/proc` and `/sys` for a thread pool is
//! never read.

use std::io::ErrorKind;
use std::path::Path;

use landlock::{
    ABI, Access, AccessFs, BitFlags, CompatLevel, Compatible, PathBeneath, PathFd, PathFdError,
    Ruleset, RulesetAttr, RulesetCreated, RulesetCreatedAttr, RulesetStatus, make_bitflags,
};
use seccompiler::{BpfProgram, SeccompAction, SeccompFilter, TargetArch};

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

/// The calls the filter refuses, by the build target's numbers.
const DENIED: [i64; 20] = [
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
];

/// x86_64 only. The x32 ABI enters the same kernel under the same audit arch,
/// so the filter's arch check lets it through. It numbers a call as its x86_64
/// number with this bit set, so each refused call is refused under that number
/// too.
#[cfg(target_arch = "x86_64")]
const X32_SYSCALL_BIT: i64 = 0x4000_0000;

/// x86_64 only: the calls above that x32 numbers on its own (the kernel's
/// `syscall_64.tbl`, 512 and up): execve, ptrace, process_vm_readv,
/// process_vm_writev, execveat. They also take `X32_SYSCALL_BIT`.
#[cfg(target_arch = "x86_64")]
const X32_OWN: [i64; 5] = [520, 521, 539, 540, 545];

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

/// Locks this process to reading `pack`, with no socket and no `exec`. Call it
/// before any other thread exists.
pub fn apply(pack: &Path) -> Result<(), LockError> {
    restrict_files(pack)?;
    deny_syscalls()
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

fn deny_syscalls() -> Result<(), LockError> {
    let program = filter().map_err(seccompiler::Error::from)?;
    seccompiler::apply_filter(&program)?;
    Ok(())
}

/// Allows every call but the denied ones, which fail with `REFUSED`. A call
/// made under another arch (i386 on x86_64, AArch32 on aarch64) kills the
/// process: seccompiler checks the arch first.
fn filter() -> Result<BpfProgram, seccompiler::BackendError> {
    let arch = TargetArch::try_from(std::env::consts::ARCH)?;
    let rules = denied().into_iter().map(|nr| (nr, Vec::new())).collect();
    SeccompFilter::new(
        rules,
        SeccompAction::Allow,
        SeccompAction::Errno(REFUSED),
        arch,
    )?
    .try_into()
}

#[cfg(target_arch = "x86_64")]
fn denied() -> Vec<i64> {
    let x32 = DENIED.iter().chain(&X32_OWN).map(|nr| nr | X32_SYSCALL_BIT);
    DENIED.iter().copied().chain(x32).collect()
}

#[cfg(not(target_arch = "x86_64"))]
fn denied() -> Vec<i64> {
    DENIED.to_vec()
}
