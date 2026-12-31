//! Entry point. Reads NDJSON ops on stdin, writes NDJSON events on stdout.
//!
//! stdout carries the protocol and nothing else; diagnostics go to stderr,
//! which the daemon does not read.

use std::io::{self, BufReader};
use std::path::PathBuf;
use std::process::ExitCode;

use fermix_stt::{VERSION, engine, session};

/// Exit code for a usage error. Protocol errors are reported on the wire, not
/// through the exit status.
const EXIT_USAGE: u8 = 2;
/// Exit code for a failed stdin/stdout pipe.
const EXIT_IO: u8 = 3;
/// Exit code for a lock the kernel cannot hold: PROTOCOL.md's refusal before
/// `hello`.
#[cfg(target_os = "linux")]
const EXIT_LOCK: u8 = 4;

fn main() -> ExitCode {
    match parse_args(std::env::args().skip(1)) {
        Ok(Mode::Serve { pack }) => serve(pack),
        Ok(Mode::Version) => {
            println!("fermix-stt {VERSION}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("fermix-stt: {message}");
            eprintln!("usage: fermix-stt --pack <absolute dir> | --version");
            ExitCode::from(EXIT_USAGE)
        }
    }
}

/// What this invocation should do.
enum Mode {
    /// Speak the protocol on stdio, recognizing with the pack in `pack`.
    Serve {
        /// The one pack folder this process reads.
        pack: PathBuf,
    },
    /// Print the version and exit.
    Version,
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Mode, String> {
    let args: Vec<String> = args.collect();
    match args.as_slice() {
        [flag] if flag == "--version" || flag == "-V" => Ok(Mode::Version),
        [flag, dir] if flag == "--pack" => {
            let pack = PathBuf::from(dir);
            if pack.is_absolute() {
                Ok(Mode::Serve { pack })
            } else {
                Err(format!(
                    "the pack folder must be an absolute path, not {dir}"
                ))
            }
        }
        _ => Err(format!("unexpected arguments: {}", args.join(" "))),
    }
}

fn serve(pack: PathBuf) -> ExitCode {
    eprintln!("fermix-stt {VERSION} starting, pack={}", pack.display());

    // On macOS the daemon confines the process with Seatbelt instead.
    #[cfg(target_os = "linux")]
    if let Err(e) = fermix_stt::lock::apply(&pack) {
        eprintln!("fermix-stt: cannot lock the process, refusing: {e}");
        return ExitCode::from(EXIT_LOCK);
    }

    let stdin = BufReader::new(io::stdin().lock());
    let stdout = io::stdout().lock();

    match session::run(engine::compiled_in(), &pack, stdin, stdout, VERSION) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fermix-stt: pipe failed: {e}");
            ExitCode::from(EXIT_IO)
        }
    }
}
