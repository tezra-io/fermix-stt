//! Wire types for the Fermix STT sidecar protocol.
//!
//! The contract is defined by the daemon and vendored into this repo at
//! `protocol/PROTOCOL.md` with byte-exact samples in `protocol/fixtures/`.
//! Nothing in this module may drift from those files; the tests at the bottom
//! round-trip every fixture through these types and compare bytes.

use serde::{Deserialize, Serialize};

/// The single integer version carried in `hello`. Pinned to `protocol/PROTOCOL.md`.
pub const PROTOCOL_VERSION: u32 = 2;

/// The engine name the daemon expects in `hello`.
pub const ENGINE: &str = "tinyasr";

/// The daemon reassembles NDJSON lines up to this length; beyond it, a line is
/// a protocol error. Applies in both directions.
pub const MAX_LINE_BYTES: usize = 8 * 1024 * 1024;

/// Maximum raw bytes carried by one `audio` or `recording` frame, before base64.
pub const MAX_FRAME_BYTES: usize = 65536;

/// The largest recording `transcribe` may announce.
pub const MAX_RECORDING_BYTES: u64 = 100 * 1024 * 1024;

/// The sample rate, format and channel count the daemon streams at.
pub const STREAM_SAMPLE_RATE: u32 = 16000;
/// The only PCM format accepted on the stream.
pub const STREAM_FORMAT: &str = "s16le";
/// The only channel count accepted on the stream.
pub const STREAM_CHANNELS: u16 = 1;

/// Terminal error codes. The set is closed; the daemon rejects anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The language pack could not be loaded.
    ModelLoadFailed,
    /// The container could not be demuxed or decoded to PCM.
    DecodeFailed,
    /// A pipe operation failed.
    IoError,
    /// The daemon sent something this sidecar cannot honour.
    BadRequest,
    /// An unexpected failure inside the sidecar.
    Internal,
}

/// Frames the sidecar sends. Serialized as one compact JSON object per line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// First line after spawn, before the pack is read.
    Hello {
        /// The wire version this build speaks.
        protocol_version: u32,
        /// The recognition backend, `"tinyasr"`.
        engine: String,
        /// This sidecar's semver.
        stt_version: String,
    },
    /// A recording's transcript.
    Result {
        /// Echoes the request id.
        id: String,
        /// The full transcript.
        text: String,
        /// Duration of the audio that was recognized.
        duration_ms: u64,
    },
    /// The pack is loaded and the stream is ready for audio.
    StreamStarted {
        /// Echoes the `stream_start` id.
        id: String,
    },
    /// Words of one stretch of the live stream (PROTOCOL.md, *Segments*).
    Segment {
        /// Echoes the stream id.
        id: String,
        /// The stretch's words, as recognized so far or settled.
        text: String,
        /// The stretch's start, milliseconds from the stream's first audio.
        t0_ms: u64,
        /// The end of the stretch's last word.
        t1_ms: u64,
        /// Whether the stretch is settled and will never be replaced.
        #[serde(rename = "final")]
        settled: bool,
        /// Whether the stretch's first word joins the text before it with no space.
        join: bool,
    },
    /// Every word is settled and sent after `stream_end`.
    StreamDone {
        /// Echoes the stream id.
        id: String,
        /// How many `segment` events the stream sent.
        segments: u64,
    },
    /// Answers `ping`.
    Pong {
        /// Echoes the `ping` id.
        id: String,
    },
    /// Terminal for that request or stream.
    Error {
        /// Echoes the failing request's id, empty when none could be read.
        id: String,
        /// The closed-set error code.
        code: ErrorCode,
        /// Human-readable detail; the daemon surfaces it to operators.
        message: String,
    },
}

impl Event {
    /// The `hello` line for this build.
    pub fn hello(stt_version: &str) -> Self {
        Event::Hello {
            protocol_version: PROTOCOL_VERSION,
            engine: ENGINE.to_string(),
            stt_version: stt_version.to_string(),
        }
    }

    /// A terminal error for `id`.
    pub fn error(id: &str, code: ErrorCode, message: impl Into<String>) -> Self {
        Event::Error {
            id: id.to_string(),
            code,
            message: message.into(),
        }
    }
}

/// Frames the daemon sends. Deserialized from one JSON object per line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    /// A recording of `bytes` bytes follows in `recording` frames.
    Transcribe {
        /// Correlation id to echo.
        id: String,
        /// The one language to recognize in, a code of the pack's.
        language: String,
        /// The recording's size, 1 to [`MAX_RECORDING_BYTES`].
        bytes: u64,
    },
    /// A piece of the recording `transcribe` announced.
    Recording {
        /// The recording's id.
        id: String,
        /// Base64-encoded container bytes.
        data: String,
    },
    /// Open the live stream. Exactly one per process at a time.
    StreamStart {
        /// Correlation id to echo.
        id: String,
        /// The one language to recognize in, a code of the pack's.
        language: String,
        /// Whether to send words before they are settled.
        live: bool,
        /// Always 16000.
        sample_rate: u32,
        /// Always `"s16le"`.
        format: String,
        /// Always 1.
        channels: u16,
    },
    /// Base64 s16le PCM for the live stream.
    Audio {
        /// The live stream's id.
        id: String,
        /// Base64-encoded s16le PCM.
        pcm: String,
    },
    /// No more audio: settle what is open.
    StreamEnd {
        /// The live stream's id.
        id: String,
    },
    /// Answer `pong`.
    Ping {
        /// The id to echo.
        id: String,
    },
    /// Exit 0 promptly.
    Shutdown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn protocol_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("protocol")
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = protocol_dir().join("fixtures").join(name);
        std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
    }

    fn spec() -> String {
        std::fs::read_to_string(protocol_dir().join("PROTOCOL.md")).expect("PROTOCOL.md")
    }

    /// Every vendored fixture must decode into an `Event` and re-encode to the
    /// exact same bytes, trailing newline included. This is the anti-drift gate
    /// between this repo and the daemon's export.
    #[test]
    fn fixtures_round_trip_byte_for_byte() {
        let names = [
            "hello.json",
            "result.json",
            "stream_started.json",
            "segment.json",
            "stream_done.json",
            "pong.json",
            "error.json",
        ];

        for name in names {
            let raw = fixture(name);
            let event: Event = serde_json::from_slice(&raw)
                .unwrap_or_else(|e| panic!("{name} does not decode as an Event: {e}"));

            let mut encoded = serde_json::to_vec(&event).expect("serialize");
            encoded.push(b'\n');

            assert_eq!(
                String::from_utf8_lossy(&encoded),
                String::from_utf8_lossy(&raw),
                "{name} did not round-trip byte-for-byte"
            );
        }
    }

    #[test]
    fn every_fixture_in_the_export_is_covered() {
        let mut names: Vec<String> = std::fs::read_dir(protocol_dir().join("fixtures"))
            .expect("fixtures")
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "error.json",
                "hello.json",
                "pong.json",
                "result.json",
                "segment.json",
                "stream_done.json",
                "stream_started.json"
            ]
        );
    }

    #[test]
    fn fixture_variants_decode_to_the_expected_shapes() {
        let hello: Event = serde_json::from_slice(&fixture("hello.json")).unwrap();
        assert_eq!(
            hello,
            Event::Hello {
                protocol_version: PROTOCOL_VERSION,
                engine: ENGINE.to_string(),
                stt_version: "0.2.0".to_string(),
            }
        );

        let segment: Event = serde_json::from_slice(&fixture("segment.json")).unwrap();
        assert_eq!(
            segment,
            Event::Segment {
                id: "s1".to_string(),
                text: "The quick brown".to_string(),
                t0_ms: 280,
                t1_ms: 1200,
                settled: false,
                join: false,
            }
        );

        let error: Event = serde_json::from_slice(&fixture("error.json")).unwrap();
        let Event::Error { id, code, .. } = error else {
            panic!("error.json is not an Error event");
        };
        assert_eq!(id, "b1");
        assert_eq!(code, ErrorCode::DecodeFailed);
    }

    /// `PROTOCOL_VERSION` is pinned to the number the vendored spec declares.
    #[test]
    fn protocol_version_matches_the_vendored_spec() {
        let spec = spec();
        let marker = "A single integer, `protocol_version`, currently **";
        let start = spec
            .find(marker)
            .expect("PROTOCOL.md no longer states the protocol version in the expected sentence")
            + marker.len();
        let rest = &spec[start..];
        let end = rest.find("**").expect("unterminated version marker");
        let declared: u32 = rest[..end]
            .trim()
            .parse()
            .expect("declared protocol version is not an integer");

        assert_eq!(declared, PROTOCOL_VERSION);
    }

    /// The budgets and the engine name are load-bearing constants that the
    /// spec states in prose; keep them honest.
    #[test]
    fn budgets_and_engine_match_the_vendored_spec() {
        let spec = spec();
        assert!(spec.contains("**8 MiB**"));
        assert_eq!(MAX_LINE_BYTES, 8 * 1024 * 1024);
        assert!(spec.contains("`engine` is `\"tinyasr\"`"));
        assert!(spec.contains("≤ 65536 raw bytes per frame"));
        assert_eq!(MAX_FRAME_BYTES, 65536);
        assert!(spec.contains("`bytes` is 1 to 104857600 (100 MiB)"));
        assert_eq!(MAX_RECORDING_BYTES, 104_857_600);
    }

    #[test]
    fn ops_decode_from_the_shapes_the_spec_documents() {
        let cases: Vec<(&str, Op)> = vec![
            (
                r#"{"op":"transcribe","id":"b1","language":"en","bytes":61440}"#,
                Op::Transcribe {
                    id: "b1".into(),
                    language: "en".into(),
                    bytes: 61440,
                },
            ),
            (
                r#"{"op":"recording","id":"b1","data":"<base64 container bytes>"}"#,
                Op::Recording {
                    id: "b1".into(),
                    data: "<base64 container bytes>".into(),
                },
            ),
            (
                r#"{"op":"stream_start","id":"s1","language":"en","live":true,"sample_rate":16000,"format":"s16le","channels":1}"#,
                Op::StreamStart {
                    id: "s1".into(),
                    language: "en".into(),
                    live: true,
                    sample_rate: 16000,
                    format: "s16le".into(),
                    channels: 1,
                },
            ),
            (
                r#"{"op":"audio","id":"s1","pcm":"<base64 s16le>"}"#,
                Op::Audio {
                    id: "s1".into(),
                    pcm: "<base64 s16le>".into(),
                },
            ),
            (
                r#"{"op":"stream_end","id":"s1"}"#,
                Op::StreamEnd { id: "s1".into() },
            ),
            (r#"{"op":"ping","id":"s1"}"#, Op::Ping { id: "s1".into() }),
            (r#"{"op":"shutdown"}"#, Op::Shutdown),
        ];

        let spec = spec();
        for (line, expected) in cases {
            assert!(spec.contains(line), "PROTOCOL.md does not show {line}");
            let parsed: Op = serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!(parsed, expected);
            let reencoded = serde_json::to_string(&parsed).unwrap();
            assert_eq!(reencoded, line, "op re-encode drifted");
        }
    }

    #[test]
    fn a_field_the_spec_does_not_name_is_ignored() {
        let line = r#"{"op":"ping","id":"s1","phrases":["Marisol"]}"#;
        assert_eq!(
            serde_json::from_str::<Op>(line).unwrap(),
            Op::Ping { id: "s1".into() }
        );
    }

    #[test]
    fn an_unknown_op_fails_to_decode() {
        let err = serde_json::from_str::<Op>(r#"{"op":"teleport","id":"x"}"#).unwrap_err();
        assert!(err.to_string().contains("teleport"), "{err}");
    }

    /// A long transcript must serialize to exactly one line: no pretty-printing,
    /// no embedded newline, one trailing `\n`.
    #[test]
    fn a_long_result_is_one_line() {
        let event = Event::Result {
            id: "b1".into(),
            text: "word\n".repeat(200_000),
            duration_ms: 1_800_000,
        };

        let mut encoded = serde_json::to_vec(&event).unwrap();
        encoded.push(b'\n');

        assert!(encoded.len() > 1_000_000);
        assert!(encoded.len() < MAX_LINE_BYTES);
        assert_eq!(encoded.iter().filter(|b| **b == b'\n').count(), 1);
    }
}
