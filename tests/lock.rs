//! The Linux self-lock, proven in a child process so the harness itself stays
//! unlocked: the test runs its own binary again, selecting only itself, with
//! `CHILD` naming the pack folder. In the child it locks itself and probes
//! what the lock allows and refuses. macOS compiles none of this: there the
//! daemon confines the sidecar with Seatbelt.

#![cfg(target_os = "linux")]

use std::fmt::Debug;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::net::UdpSocket;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Set only for the child, to the pack folder it locks itself to.
const CHILD: &str = "FERMIX_STT_LOCK_CHILD";
/// This test's name, which the child run selects exactly.
const NAME: &str = "the_lock_allows_the_pack_folder_and_nothing_else";
/// What the pack's one file holds, so a read proves it reached the file.
const MODEL: &[u8] = b"not a model, only bytes to read back";

#[test]
fn the_lock_allows_the_pack_folder_and_nothing_else() {
    match std::env::var_os(CHILD) {
        Some(pack) => probe(Path::new(&pack)),
        None => run_child(),
    }
}

// The parent: a pack folder, a file beside it, and the child that locks itself.

fn run_child() {
    let root =
        PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("lock-{}", std::process::id()));
    let pack = root.join("pack");
    fs::create_dir_all(&pack).expect("create the pack folder");
    fs::write(pack.join("model.tzf"), MODEL).expect("write the pack file");
    fs::write(outside(&pack), b"outside").expect("write the file beside the pack");
    // Readable and let through unlocked, so a refusal in the child is the
    // lock's doing.
    assert_eq!(
        fs::read(outside(&pack)).expect("read it unlocked"),
        b"outside"
    );
    let_through("io_uring_setup()", io_uring_setup());
    #[cfg(target_arch = "x86_64")]
    let_through("socket() through x32", x32_socket());

    let output = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
        .env(CHILD, &pack)
        .output()
        .expect("run the child");
    let report = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success(),
        "the locked child failed:\n{report}"
    );
    // A filter that matched nothing would pass too, so the child must say it ran.
    assert!(
        report.contains("test result: ok. 1 passed"),
        "the child ran no test:\n{report}"
    );

    // Only what this test made, now that the child proved it made nothing else.
    fs::remove_file(pack.join("model.tzf")).expect("remove the pack file");
    fs::remove_file(outside(&pack)).expect("remove the file beside the pack");
    fs::remove_dir(&pack).expect("remove the pack folder");
    fs::remove_dir(&root).expect("remove the test folder");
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
    fermix_stt::lock::apply(pack).expect("the lock applies");

    // Allowed: reading the pack.
    assert_eq!(
        fs::read(pack.join("model.tzf")).expect("read a pack file"),
        MODEL
    );
    assert_eq!(fs::read_dir(pack).expect("list the pack").count(), 1);

    // Landlock refuses every other file, and any write.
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

    // seccomp refuses sockets, io_uring and running a program.
    let seccomp = libc::EPERM;
    refused("socket()", seccomp, UdpSocket::bind("127.0.0.1:0"));
    refused("socketpair()", seccomp, UnixStream::pair());
    refused("io_uring_setup()", seccomp, io_uring_setup());
    refused(
        "spawning a process",
        seccomp,
        Command::new("/bin/true").status(),
    );
    #[cfg(target_arch = "x86_64")]
    refused("socket() through x32", seccomp, x32_socket());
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

// Calls std has no wrapper for, made raw. They pass no pointer (a null one for
// io_uring's parameters), so the kernel touches none of this process's memory:
// the filter refuses them with `EPERM` before any argument is read, and one let
// through fails with `EFAULT` or `ENOSYS` instead.

fn io_uring_setup() -> io::Result<libc::c_long> {
    raw(libc::SYS_io_uring_setup, [1, 0, 0])
}

/// `socket(AF_UNIX, SOCK_STREAM, 0)` under its x32 number: the x86_64 one with
/// bit 30 set.
#[cfg(target_arch = "x86_64")]
fn x32_socket() -> io::Result<libc::c_long> {
    let nr = 0x4000_0000 | libc::SYS_socket;
    raw(nr, [libc::AF_UNIX.into(), libc::SOCK_STREAM.into(), 0])
}

fn raw(nr: libc::c_long, args: [libc::c_long; 3]) -> io::Result<libc::c_long> {
    // SAFETY: no argument is a pointer the kernel could write through.
    let rc = unsafe { libc::syscall(nr, args[0], args[1], args[2]) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(rc)
    }
}
