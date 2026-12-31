//! The Linux self-lock, proven in a child process so the harness itself stays
//! unlocked: the test runs its own binary again, selecting only itself, with
//! `CHILD` naming the pack folder. In the child it locks itself and probes
//! what the lock allows and refuses. macOS compiles none of this: there the
//! daemon confines the sidecar with Seatbelt.

#![cfg(target_os = "linux")]

use std::ffi::CString;
use std::fmt::Debug;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::net::UdpSocket;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Set only for the child, to the pack folder it locks itself to.
const CHILD: &str = "FERMIX_STT_LOCK_CHILD";
/// This test's name, which the child run selects exactly.
const NAME: &str = "the_lock_allows_the_pack_folder_and_nothing_else";
/// The abort test's name, which its child run selects exactly.
const ABORT_NAME: &str = "a_locked_process_can_still_abort_itself";
/// What the pack's one file holds, so a read proves it reached the file.
const MODEL: &[u8] = b"not a model, only bytes to read back";
/// What the file beside the pack holds, which the child must leave as it is.
const OUTSIDE: &[u8] = b"outside";
/// The extended attribute set on the file beside the pack.
const XATTR: &str = "user.fermix-stt-probe";

#[test]
fn the_lock_allows_the_pack_folder_and_nothing_else() {
    match std::env::var_os(CHILD) {
        Some(pack) => probe(Path::new(&pack)),
        None => run_child(),
    }
}

// The locked child aborts as a panic does in the release binary (`panic =
// "abort"`): glibc's abort signals its own process through `tgkill`, so the
// process ends by SIGABRT. With that refused, abort ends it some other way.
#[test]
fn a_locked_process_can_still_abort_itself() {
    match std::env::var_os(CHILD) {
        Some(pack) => abort_locked(Path::new(&pack)),
        None => {
            let output = child(ABORT_NAME, Path::new("/nonexistent/fermix-stt/pack"));
            let report = report(&output);
            assert!(report.contains("locked, aborting"), "{report}");
            assert_eq!(output.status.signal(), Some(libc::SIGABRT), "{report}");
        }
    }
}

// The parent: a pack folder, a file beside it, and the child that locks itself.

fn run_child() {
    let root =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("lock-{}", std::process::id()));
    let pack = root.join("pack");
    let outside = outside(&pack);
    fs::create_dir_all(&pack).expect("create the pack folder");
    fs::write(pack.join("model.tzf"), MODEL).expect("write the pack file");
    fs::write(&outside, OUTSIDE).expect("write the file beside the pack");
    // Readable, changeable and let through unlocked, so a refusal in the child
    // is the lock's doing.
    assert_eq!(fs::read(&outside).expect("read it unlocked"), OUTSIDE);
    let mode = fs::metadata(&outside)
        .expect("its mode")
        .permissions()
        .mode();
    allowed("truncate() unlocked", truncate(&outside, OUTSIDE.len()));
    allowed("chmod() unlocked", chmod(&outside, mode));
    allowed("utimensat() unlocked", touch(&outside));
    allowed("setxattr() unlocked", set_xattr(&outside));
    let_through("io_uring_setup()", io_uring_setup());
    let_through("ioctl(TIOCSTI)", ioctl(-1, typing()));
    let_through("setxattrat()", setxattrat());
    #[cfg(target_arch = "x86_64")]
    x32::let_through_unlocked();

    let output = child(NAME, &pack);
    let report = report(&output);
    assert!(
        output.status.success(),
        "the locked child failed:\n{report}"
    );
    // A filter that matched nothing would pass too, so the child must say it ran.
    assert!(
        report.contains("test result: ok. 1 passed"),
        "the child ran no test:\n{report}"
    );
    // Nothing the child tried changed the file.
    assert_eq!(fs::read(&outside).expect("read it again"), OUTSIDE);
    let after = fs::metadata(&outside).expect("its mode again");
    assert_eq!(after.permissions().mode(), mode);

    // Only what this test made, now that the child proved it made nothing else.
    fs::remove_file(pack.join("model.tzf")).expect("remove the pack file");
    fs::remove_file(&outside).expect("remove the file beside the pack");
    fs::remove_dir(&pack).expect("remove the pack folder");
    fs::remove_dir(&root).expect("remove the test folder");
}

/// Runs this binary again, selecting only the test `name`, locked to `pack`.
fn child(name: &str, pack: &Path) -> Output {
    Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(CHILD, pack)
        .output()
        .expect("run the child")
}

fn report(output: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

/// A file beside the pack folder, outside it.
fn outside(pack: &Path) -> PathBuf {
    pack.with_file_name("outside.txt")
}

/// The file the child tries to create in /tmp, named for this run's folder.
fn tmp_probe(pack: &Path) -> PathBuf {
    let run = pack
        .parent()
        .and_then(Path::file_name)
        .expect("the pack sits in a run folder");
    Path::new("/tmp").join(format!("fermix-stt-{}", run.to_string_lossy()))
}

// The child, locked.

fn probe(pack: &Path) {
    // Unlocked, this process may signal its parent and read its limits.
    let parent = parent_pid();
    allowed("kill(parent, 0) unlocked", kill(parent));
    allowed("tgkill(parent) unlocked", tgkill(parent, parent));
    allowed("prlimit64(parent) unlocked", limits(parent));

    fermix_stt::lock::apply(pack).expect("the lock applies");

    // Allowed: reading the pack.
    assert_eq!(
        fs::read(pack.join("model.tzf")).expect("read a pack file"),
        MODEL
    );
    assert_eq!(fs::read_dir(pack).expect("list the pack").count(), 1);

    landlock_refuses(pack);
    seccomp_refuses(pack, parent);
}

/// Landlock refuses every other file, and any write.
fn landlock_refuses(pack: &Path) {
    let landlock = libc::EACCES;
    let parent = pack.parent().expect("the pack has a parent");
    let write = OpenOptions::new().write(true).open(pack.join("model.tzf"));
    refused(
        "reading a file outside the pack",
        landlock,
        fs::read(outside(pack)),
    );
    refused(
        "listing a folder outside the pack",
        landlock,
        fs::read_dir(parent),
    );
    refused("reading /etc/passwd", landlock, fs::read("/etc/passwd"));
    refused(
        "reading /proc/self/status",
        landlock,
        fs::read("/proc/self/status"),
    );
    // aarch64 only, for libopus: /proc/cpuinfo, and nothing else in /proc.
    #[cfg(target_arch = "aarch64")]
    assert!(
        !fs::read("/proc/cpuinfo")
            .expect("read /proc/cpuinfo")
            .is_empty()
    );
    #[cfg(not(target_arch = "aarch64"))]
    refused("reading /proc/cpuinfo", landlock, fs::read("/proc/cpuinfo"));
    refused("writing a pack file", landlock, write);
    refused(
        "creating a file in the pack",
        landlock,
        File::create(pack.join("new.tzf")),
    );
    refused(
        "creating a file in /tmp",
        landlock,
        File::create(tmp_probe(pack)),
    );
}

/// seccomp refuses sockets, io_uring, running a program, changing a file,
/// signalling or limiting another process, and typing into a terminal.
fn seccomp_refuses(pack: &Path, parent: libc::pid_t) {
    let seccomp = libc::EPERM;
    refused("socket()", seccomp, UdpSocket::bind("127.0.0.1:0"));
    refused("socketpair()", seccomp, UnixStream::pair());
    refused("io_uring_setup()", seccomp, io_uring_setup());
    refused(
        "spawning a process",
        seccomp,
        Command::new("/bin/true").status(),
    );

    // A file outside the pack, which Landlock V1 lets these calls reach.
    let outside = outside(pack);
    refused("truncate()", seccomp, truncate(&outside, 0));
    refused("chmod()", seccomp, chmod(&outside, 0o600));
    refused("utimensat()", seccomp, touch(&outside));
    refused("setxattr()", seccomp, set_xattr(&outside));
    refused("setxattrat()", seccomp, setxattrat());
    let model = File::open(pack.join("model.tzf")).expect("open a pack file");
    refused("ftruncate()", seccomp, ftruncate(&model));

    // Another process's signals and limits; this process's own stay allowed.
    refused("kill(parent, 0)", seccomp, kill(parent));
    refused("tgkill(parent)", seccomp, tgkill(parent, parent));
    refused("prlimit64(parent)", seccomp, limits(parent));
    let me = libc::pid_t::try_from(std::process::id()).expect("a pid");
    allowed("tgkill(self)", tgkill(me, thread_id()));
    allowed("prlimit64(0)", limits(0));
    allowed("prlimit64(self)", limits(me));

    // TIOCSTI by its low 32 bits, all the kernel reads; another request passes
    // and fails on the fd of -1 instead.
    refused("ioctl(TIOCSTI)", seccomp, ioctl(-1, typing()));
    refused(
        "ioctl(TIOCSTI) with high bits set",
        seccomp,
        ioctl(-1, (1 << 32) | typing()),
    );
    let_through("ioctl(TCGETS)", ioctl(-1, libc::TCGETS as libc::c_long));

    #[cfg(target_arch = "x86_64")]
    x32::refused_locked(parent);
}

fn abort_locked(pack: &Path) {
    fermix_stt::lock::apply(pack).expect("the lock applies");
    // No core file: a limit on this process itself, which the lock allows.
    let none = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: a valid rlimit that the kernel only reads.
    let rc = unsafe { libc::setrlimit(libc::RLIMIT_CORE, &none) };
    allowed("setrlimit(RLIMIT_CORE)", check(rc));
    eprintln!("locked, aborting");
    std::process::abort();
}

/// Asserts `result` failed with `errno`, the mark of the part meant to refuse it.
fn refused<T: Debug>(what: &str, errno: i32, result: io::Result<T>) {
    match result {
        Ok(value) => panic!("{what} was allowed: {value:?}"),
        Err(e) => assert_eq!(e.raw_os_error(), Some(errno), "{what}: {e}"),
    }
}

/// Asserts the kernel, unlocked, does not refuse a probe the way the filter does.
fn let_through<T: Debug>(what: &str, result: io::Result<T>) {
    if let Err(e) = result {
        assert_ne!(
            e.raw_os_error(),
            Some(libc::EPERM),
            "{what} is refused unlocked: {e}"
        );
    }
}

/// Asserts `result` succeeded.
fn allowed<T: Debug>(what: &str, result: io::Result<T>) {
    if let Err(e) = result {
        panic!("{what} failed: {e}");
    }
}

// Calls through libc. Each pointer passed is to memory this process owns for
// the length of the call.

fn parent_pid() -> libc::pid_t {
    // SAFETY: no argument.
    unsafe { libc::getppid() }
}

fn thread_id() -> libc::pid_t {
    // SAFETY: no argument.
    unsafe { libc::gettid() }
}

fn c_path(path: &Path) -> CString {
    CString::new(path.as_os_str().as_bytes()).expect("a path with no NUL")
}

fn truncate(path: &Path, len: usize) -> io::Result<()> {
    let path = c_path(path);
    let len = libc::off_t::try_from(len).expect("a small length");
    // SAFETY: a NUL-terminated path that outlives the call.
    check(unsafe { libc::truncate(path.as_ptr(), len) })
}

fn ftruncate(file: &File) -> io::Result<()> {
    // SAFETY: an open descriptor this process owns.
    check(unsafe { libc::ftruncate(file.as_raw_fd(), 0) })
}

fn chmod(path: &Path, mode: u32) -> io::Result<()> {
    let path = c_path(path);
    // SAFETY: a NUL-terminated path that outlives the call.
    check(unsafe { libc::chmod(path.as_ptr(), mode) })
}

/// Sets the file's times to now.
fn touch(path: &Path) -> io::Result<()> {
    let path = c_path(path);
    // SAFETY: a NUL-terminated path; no times, so the kernel reads none.
    check(unsafe { libc::utimensat(libc::AT_FDCWD, path.as_ptr(), std::ptr::null(), 0) })
}

fn set_xattr(path: &Path) -> io::Result<()> {
    let (path, name, value) = (c_path(path), CString::new(XATTR).unwrap(), b"set");
    // SAFETY: a NUL-terminated path and name, and a value of the length given.
    check(unsafe {
        libc::setxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
        )
    })
}

/// Signal 0 to `pid`: the right to signal it is checked, and nothing is sent.
fn kill(pid: libc::pid_t) -> io::Result<()> {
    // SAFETY: no pointer.
    check(unsafe { libc::kill(pid, 0) })
}

/// Reads `pid`'s open-file limit (0 is this process).
fn limits(pid: libc::pid_t) -> io::Result<libc::rlimit64> {
    let mut old = libc::rlimit64 {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: no new limit; `old` is written by the kernel and outlives the call.
    let rc = unsafe { libc::prlimit64(pid, libc::RLIMIT_NOFILE, std::ptr::null(), &mut old) };
    check(rc).map(|()| old)
}

fn check(rc: libc::c_int) -> io::Result<()> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn typing() -> libc::c_long {
    libc::TIOCSTI as libc::c_long
}

// Calls made raw, by number. They pass no pointer (a null one where the call
// takes one), so the kernel touches none of this process's memory: the filter
// refuses them with `EPERM` before any argument is read, and one let through
// fails with `EFAULT`, `EBADF`, `EINVAL` or `ENOSYS` instead.

fn io_uring_setup() -> io::Result<libc::c_long> {
    raw(libc::SYS_io_uring_setup, [1, 0, 0])
}

/// Signal 0 to thread `tid` of `pid`.
fn tgkill(pid: libc::pid_t, tid: libc::pid_t) -> io::Result<libc::c_long> {
    raw(libc::SYS_tgkill, [pid.into(), tid.into(), 0])
}

/// `ioctl(fd, request, NULL)`.
fn ioctl(fd: libc::c_long, request: libc::c_long) -> io::Result<libc::c_long> {
    raw(libc::SYS_ioctl, [fd, request, 0])
}

/// `setxattrat(-1, NULL, 0, NULL, NULL, 0)`, Linux 6.13, the same number on
/// x86_64 and aarch64; an older kernel answers `ENOSYS`.
fn setxattrat() -> io::Result<libc::c_long> {
    raw(463, [-1, 0, 0])
}

/// The call `nr` with `args`, and zero for any argument after them.
fn raw(nr: libc::c_long, args: [libc::c_long; 3]) -> io::Result<libc::c_long> {
    let zero: libc::c_long = 0;
    // SAFETY: no argument is a pointer the kernel could write through.
    let rc = unsafe { libc::syscall(nr, args[0], args[1], args[2], zero, zero, zero) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}

/// x86_64 only: the calls under the x32 ABI, the x86_64 number with bit 30
/// set, or x32's own number (512 and up). A kernel built without x32 answers
/// `ENOSYS` unlocked; the filter refuses them either way.
#[cfg(target_arch = "x86_64")]
mod x32 {
    use super::{let_through, parent_pid, raw, refused, typing};
    use std::io;

    const BIT: libc::c_long = 0x4000_0000;

    pub fn let_through_unlocked() {
        let parent = parent_pid();
        let_through("socket() through x32", socket());
        let_through("truncate() through x32", truncate());
        let_through("kill() through x32", kill(parent));
        let_through("ioctl(TIOCSTI) through x32", ioctl());
        let_through("rt_sigqueueinfo() through x32", rt_sigqueueinfo(parent));
    }

    pub fn refused_locked(parent: libc::pid_t) {
        let seccomp = libc::EPERM;
        refused("socket() through x32", seccomp, socket());
        refused("truncate() through x32", seccomp, truncate());
        refused("kill() through x32", seccomp, kill(parent));
        refused("ioctl(TIOCSTI) through x32", seccomp, ioctl());
        refused(
            "rt_sigqueueinfo() through x32",
            seccomp,
            rt_sigqueueinfo(parent),
        );
    }

    /// `socket(AF_UNIX, SOCK_STREAM, 0)`.
    fn socket() -> io::Result<libc::c_long> {
        let args = [libc::AF_UNIX.into(), libc::SOCK_STREAM.into(), 0];
        raw(BIT | libc::SYS_socket, args)
    }

    /// `truncate(NULL, 0)`.
    fn truncate() -> io::Result<libc::c_long> {
        raw(BIT | libc::SYS_truncate, [0, 0, 0])
    }

    /// `kill(pid, 0)`.
    fn kill(pid: libc::pid_t) -> io::Result<libc::c_long> {
        raw(BIT | libc::SYS_kill, [pid.into(), 0, 0])
    }

    /// x32's own `ioctl` (514): `ioctl(-1, TIOCSTI, NULL)`.
    fn ioctl() -> io::Result<libc::c_long> {
        raw(BIT | 514, [-1, typing(), 0])
    }

    /// x32's own `rt_sigqueueinfo` (524): `rt_sigqueueinfo(pid, 0, NULL)`.
    fn rt_sigqueueinfo(pid: libc::pid_t) -> io::Result<libc::c_long> {
        raw(BIT | 524, [pid.into(), 0, 0])
    }
}
