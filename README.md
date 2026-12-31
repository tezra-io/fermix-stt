# fermix-stt

Local speech-to-text sidecar for the [Fermix](https://github.com/tezra-io/fermix)
daemon. Fermix spawns it as a child process and speaks NDJSON over stdin/stdout.
`fermix-stt` decodes a recording in-process and recognizes speech with
[TinyASR](https://github.com/dkaraush/tinyasr): a whole recording at once, or a
live stream whose words are shown while they are spoken and settle as the
speaker goes on.

It listens on nothing, opens no socket and downloads nothing. One process holds
one language pack for its life, a folder the daemon installed and checked,
named at spawn: `fermix-stt --pack <dir>`.

| | |
|---|---|
| Wire | NDJSON on stdio, `protocol_version` 2 |
| Decode | [symphonia](https://github.com/pdeljanov/Symphonia) for Ogg/Vorbis, MP3, M4A/MP4/AAC and WAV; libopus for Ogg/Opus voice notes. Never ffmpeg. |
| Recognition | TinyASR (vendored, Apache-2.0) with Silero VAD |
| Languages | TinyASR's: one pack per group of languages (`en-ru-uk`, `fr-de`, `ja`, ...), exactly one language per request |

## The protocol is not ours

`protocol/` is the daemon's export, vendored verbatim: `PROTOCOL.md` plus
byte-exact `fixtures/*.json`. **Do not edit anything under `protocol/`.** Fermix
defines the wire; this repo implements it, and the daemon refuses a mismatched
`hello` and tears the process down.

`protocol.source` names the engine commit it was copied from, and
`scripts/verify-protocol.sh` (run by CI) checks that `protocol/` holds exactly
the files under `apps/fermix_core/priv/stt/` at that commit. To re-vendor, copy
that folder over `protocol/` and move the pin in the same change.

`src/protocol.rs` is tested against those fixtures: every one must decode into
this crate's types and re-encode to the *same bytes*, trailing newline included,
and `PROTOCOL_VERSION` is parsed back out of `PROTOCOL.md`. A rename or a type
change on either side fails CI before it ships.

## The pack

A pack folder holds exactly two files, by these names:

```
model.tzf          TinyASR's recognizer for a group of languages, unzipped
silero_vad.onnx    Silero VAD v5 or v6, unzipped
```

The daemon fetches both from Hugging Face (`TelegramMessenger/TinyASR`,
`models/<pack>.tzf.gz` and `models/silero_vad.onnx.gz`) at a pinned revision,
checks each against its pinned sha256, and unzips them. The sidecar reads the
pack at `transcribe` and at `stream_start`, never before `hello`; a missing or
unreadable file is `model_load_failed`. A language the pack does not have is
`bad_request`, and its message lists the pack's language codes.

**Linux lock.** On Linux the sidecar locks itself before `hello`. Landlock
handles every filesystem right of ABI V1 and allows only reading files and
listing folders beneath the pack folder, and on aarch64 reading `/proc/cpuinfo`,
where libopus looks up the CPU's features: no other file opens, and no file
opens for writing. seccomp refuses, with `EPERM`, the calls that open a socket or
another IPC endpoint, set up io_uring, run a program or reach into another
process (signal it, change its limits), the calls that change a file's length,
mode, owner, times or extended attributes, which Landlock V1 does not check,
and typing into a terminal (`TIOCSTI`). The sidecar may still signal itself, as
an abort does. A kernel that cannot hold either part is a refusal: one line on
stderr and exit code 4, before `hello`. A pack folder that does not exist is no
refusal: the lock then allows no file, and each request fails with
`model_load_failed`. On macOS the daemon starts the sidecar under a Seatbelt
profile instead.

## Build and test

```sh
cargo build
cargo test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
```

libopus is compiled from source into the binary, so a build needs cmake and a C
compiler. Nothing else is native.

The plain suite needs no pack: a scripted engine (`tests/support`) answers with
TinyASR's own events, so every protocol obligation is tested without a model.
The ignored tests recognize real speech (a recording, an Opus voice note and a
live stream) through the binary:

```sh
scripts/fetch-test-pack.sh        # once: models/en-ru-uk, checked against its sha256
cargo test --release -- --include-ignored
```

Real recognition is tested on the release build: a debug build on a small
machine is too slow for TinyASR to guess at a stretch before it settles. CI
runs both on macOS and Linux, and `release.yml` runs both again with each
target's release build before it is signed and published.

## Paired release with fermix

`fermix-stt` and `fermix` ship as a coupled pair, the same way the compux
sidecar does.

- The wire `protocol_version` pins them. There is no negotiation: the daemon
  refuses any other version and tears the sidecar down. Bump it only on a
  wire-incompatible change, in lockstep with the daemon's `@protocol_version`,
  and re-vendor `protocol/` here, with its `protocol.source`, in the same
  change.
- **Release order is sidecar first.** Tag `v<version>` here, let `release.yml`
  build the three targets (macos-aarch64, linux-x86_64, linux-aarch64), then pin
  that tag *and* the per-target `sha256` in fermix's downloader. Fermix pins a
  tag, not a range: an installed fermix keeps downloading the sidecar it was
  built against.
- **Never re-run a published tag's release.** The publish step replaces assets
  of the same name, and a rebuilt binary does not hash the same, so every fermix
  already pinning that tag would refuse the download. Cut a new version instead.
- Regenerating the pins is a normal PR in the fermix repo. Never hand-write a
  checksum: take it from the release artifacts.

## Architecture

```
src/
  main.rs         entry point: --pack <dir>; stdout is the protocol, stderr diagnostics
  lock.rs         Linux only: Landlock and seccomp, applied before hello
  session.rs      dispatch loop: one request in flight, one reply per request
  ndjson.rs       line framing both ways, with the 8 MiB ceiling
  protocol.rs     serde types for every event and op (+ the fixture round trip)
  live.rs         TinyASR's live events as the protocol's segments
  decode.rs       container bytes → 16 kHz mono PCM
  opus.rs         Ogg/Opus packets through libopus
  resample.rs     anti-aliased conversion to 16 kHz
  pcm.rs          s16le bytes ↔ i16 ↔ normalized f32
  asr.rs          the recognition seam: Engine → Pack → Listener
  engine/
    tinyasr.rs    TinyASR over a pack folder
vendor/tinyasr/   TinyASR's source at a pinned commit (SOURCE.md says why and what)
```

There is one engine and no runtime probing: if the pack will not load, the
request fails with `model_load_failed` and the daemon says so.

### Obligations the suite pins

- `hello` is the first line, before the pack touches disk.
- `transcribe` and its `recording` frames → decode and recognize → one
  `result`, or one `error`.
- `stream_start` → load → `stream_started`; each `audio` frame goes to TinyASR,
  and what it hears goes out as `segment`s; `stream_end` settles the rest →
  `stream_done{segments:N}`.
- Every segment of a stretch of speech carries the stretch's start, so a later
  guess replaces the one before it; a settled stretch is never replaced.
- Anything that does not fit what is in flight (an unknown op, a malformed or
  oversize line, a bad frame) gets an `error` with code `bad_request`, and it
  ends what was in flight. Nothing is ever ignored silently.
- A long transcript stays one compact JSON object plus one `\n`, well inside the
  daemon's 8 MiB line reassembly.
- `shutdown` or stdin EOF exits 0. A crash exits non-zero.

## License

MIT, see [LICENSE](LICENSE). The binary also carries TinyASR (Apache-2.0,
[vendor/tinyasr/LICENSE](vendor/tinyasr/LICENSE)) and libopus (BSD-3-Clause,
[licenses/libopus.txt](licenses/libopus.txt)); release packages include both
licenses.
