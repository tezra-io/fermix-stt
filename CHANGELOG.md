# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[semantic versioning](https://semver.org/spec/v2.0.0.html).

The wire `protocol_version` is versioned separately from this crate; see
`protocol/PROTOCOL.md`.

## [Unreleased]

## [0.2.0] - 2026-12-31

Implements `protocol_version` 2. Recognition is TinyASR in place of
sherpa-onnx and Parakeet, and a live stream now shows words while they are
spoken.

### Changed

- **Recognizer:** TinyASR (Apache-2.0, vendored at commit `c2e03f2`) with its
  Silero VAD, in place of sherpa-onnx, NeMo Parakeet TDT 0.6B v3 and the VAD
  that was compiled in. The binary embeds no model and links no prebuilt native
  library.
- **One pack per process:** `fermix-stt --pack <dir>`, an absolute path to a
  folder holding `model.tzf` and `silero_vad.onnx`. Requests no longer carry a
  `model_dir`. A language the pack lacks is `bad_request`, naming the codes it
  has.
- **Recordings arrive on the wire:** `transcribe` announces a recording's size
  and `recording` frames carry its bytes (at most 100 MiB). The sidecar opens
  no file but its pack.
- **Live streams:** `stream_start` takes `language` and `live`. A live stream
  sends each stretch of speech as it is recognized (`final: false`), then
  settled (`final: true`), all with the stretch's start; `join` says whether a
  stretch is written straight after the text before it. A stream that is not
  live sends settled stretches only.
- A recording, or a stream's last settled words, that stops mid-thought ends
  at the last word: the "..." TinyASR writes after it is taken off.
- `ping` is answered with `pong` at any time, including inside a recording or a
  stream.
- An op that does not fit what is in flight ends it with an error carrying the
  in-flight request's id.

### Added

- Ogg/Opus decoding (Android and Telegram voice notes) through libopus 1.6,
  built from source into the binary. Building needs cmake.
- `scripts/fetch-test-pack.sh` and tests that recognize real speech with the
  en-ru-uk pack; CI and every release build run them.
- Release packages carry TinyASR's and libopus's licenses.
- `protocol.source` and `scripts/verify-protocol.sh`: CI checks that `protocol/`
  is byte for byte the daemon's export at the engine commit the file names. It
  replaces a check that refused any change under `protocol/`, a correct
  re-vendor included.
- On Linux the sidecar locks itself before `hello`: Landlock lets it read the
  pack folder and no other file (on aarch64, also `/proc/cpuinfo` for libopus),
  and seccomp refuses sockets and other IPC endpoints, io_uring, `exec`,
  reaching into another process (a signal to it included), truncating a file
  or changing its mode, owner, times or extended attributes, and typing into a
  terminal. A kernel that cannot hold the lock is a refusal, exit code 4,
  before `hello`.

### Removed

- The null engine, the energy segmenter, `build.rs`, the embedded VAD model, the
  `sherpa` feature and the scripts that fetched sherpa-onnx and Silero.

## [0.1.1] - 2026-09-22

Implements `protocol_version` 1, unchanged. The recognizer is the one 0.1.0
shipped; this release is about which binaries get published.

### Changed

- Releases publish the two Linux binaries, linux-x86_64 and linux-aarch64,
  beside macos-aarch64, all three built by `release.yml`. The v0.1.0 run built
  both Linux binaries and published none of its builds: its Intel Mac job never
  started, and the publish step waits for every build. The macos-aarch64 binary
  on the v0.1.0 release was uploaded by hand before that run started. It is
  ad-hoc signed, never went through the workflow's sign and notarize step, and
  is not byte-identical to the one the run built.
- No macos-x86_64 binary. GitHub retired its Intel macOS runners, so the release
  no longer asks for one (the same choice fermix-meetbot made).

## [0.1.0] - 2026-08-18

First release. Implements `protocol_version` 1.

### Added

- NDJSON sidecar over stdin/stdout: `hello`, `result`, `stream_started`,
  `segment`, `stream_done`, `error` out; `transcribe`, `stream_start`, `audio`,
  `stream_end`, `shutdown` in.
- Batch transcription: container decode plus one-shot recognition, replying with
  one `result` carrying the recognized audio duration.
- Streaming transcription: VAD-segmented recognition, one `segment` per
  utterance with times measured from stream start, then `stream_done`.
- In-process container decode via symphonia (ogg, mp3, m4a, mp4, wav) down-mixed
  to mono and resampled to 16 kHz through an anti-aliased path. No ffmpeg.
- sherpa-onnx engine behind the `sherpa` cargo feature: NeMo Parakeet TDT
  0.6B v3 int8 for recognition, Silero VAD embedded in the binary by `build.rs`.
- Hermetic default build with a null recognizer and an energy segmenter, so
  `cargo build` and `cargo test` need no native library, model, or network.
- Codec tests that round-trip every vendored `protocol/fixtures/*.json` to the
  same bytes, and pin `PROTOCOL_VERSION` to `protocol/PROTOCOL.md`.
- Conformance tests covering the daemon's fake-sidecar scenarios: batch success,
  decode failure, model-load failure, stream lifecycle, duplicate
  `stream_start`, unknown op, malformed and oversize lines, long transcripts,
  and exit 0 on `shutdown` or EOF.
- `scripts/fetch-silero-vad.sh` — checksum-pinned fetch of the embedded VAD
  model for `--features sherpa` builds.
- CI (fmt, clippy, test on macOS arm64 and Linux) and a tagged release workflow
  building `fermix-stt` for macos-aarch64, macos-x86_64, linux-x86_64 and
  linux-aarch64 with per-target checksums. Only the macos-aarch64 binary was
  published; see 0.1.1.
