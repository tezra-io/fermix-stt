//! The dispatch loop: one request in flight, one reply per request.
//!
//! Every obligation of PROTOCOL.md lives here: hello first, `bad_request` for
//! anything unexpected (never silence) ending what was in flight, a terminal
//! event per request, `pong` for every `ping`, and exit 0 on `shutdown` or
//! stdin EOF.
//!
//! A recording and a stream are each a scope of their own: the loop reads the
//! lines that belong to it until it is over, so nothing else can interleave,
//! and a stream's listener borrows the pack it loaded for exactly that long.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

use crate::asr::{Engine, Listener};
use crate::decode;
use crate::live::{self, Stretches};
use crate::ndjson::{EventWriter, Line, LineReader};
use crate::pcm;
use crate::protocol::{
    ErrorCode, Event, MAX_FRAME_BYTES, MAX_RECORDING_BYTES, Op, STREAM_CHANNELS, STREAM_FORMAT,
    STREAM_SAMPLE_RATE,
};

/// Whether the loop should keep reading.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Flow {
    /// Read the next line.
    Continue,
    /// Exit 0.
    Stop,
}

/// The next line, read.
enum Next {
    /// An op.
    Op(Op),
    /// stdin closed.
    Eof,
    /// A line that is no op: refused, and it ends what is in flight.
    Bad {
        /// The line's `id`, when one could be read.
        id: String,
        /// Why it was refused.
        detail: String,
    },
}

/// What `stream_start` asks for.
struct StreamRequest {
    id: String,
    language: String,
    live: bool,
}

/// One sidecar process's protocol state.
pub struct Session<R: BufRead, W: Write> {
    engine: Box<dyn Engine>,
    pack: PathBuf,
    lines: LineReader<R>,
    out: EventWriter<W>,
}

/// Announce, then dispatch until `shutdown` or EOF. `pack` is the one folder
/// this process recognizes with.
pub fn run<R: BufRead, W: Write>(
    engine: Box<dyn Engine>,
    pack: &Path,
    reader: R,
    writer: W,
    stt_version: &str,
) -> std::io::Result<()> {
    let mut session = Session {
        engine,
        pack: pack.to_path_buf(),
        lines: LineReader::new(reader),
        out: EventWriter::new(writer),
    };
    session.out.write(&Event::hello(stt_version))?;
    while session.idle()? == Flow::Continue {}
    Ok(())
}

impl<R: BufRead, W: Write> Session<R, W> {
    /// Read one op with nothing in flight and do what it asks.
    fn idle(&mut self) -> std::io::Result<Flow> {
        let op = match self.next()? {
            Next::Eof => return Ok(Flow::Stop),
            Next::Bad { id, detail } => return self.refuse(&id, detail),
            Next::Op(op) => op,
        };
        match op {
            Op::Shutdown => Ok(Flow::Stop),
            Op::Ping { id } => self.pong(id),
            Op::Transcribe {
                id,
                language,
                bytes,
            } => self.recording(&id, &language, bytes),
            Op::StreamStart {
                id,
                language,
                live,
                sample_rate,
                format,
                channels,
            } => {
                if sample_rate != STREAM_SAMPLE_RATE
                    || format != STREAM_FORMAT
                    || channels != STREAM_CHANNELS
                {
                    let detail = format!(
                        "stream must be {STREAM_SAMPLE_RATE} Hz {STREAM_FORMAT} x{STREAM_CHANNELS}, \
                         got {sample_rate} Hz {format} x{channels}"
                    );
                    return self.refuse(&id, detail);
                }
                self.stream(StreamRequest { id, language, live })
            }
            Op::Recording { id, .. } | Op::Audio { id, .. } | Op::StreamEnd { id } => {
                self.refuse(&id, "nothing with that id is in flight")
            }
        }
    }

    fn next(&mut self) -> std::io::Result<Next> {
        let text = match self.lines.next_line()? {
            Line::Eof => return Ok(Next::Eof),
            Line::Oversize => return Ok(bad("", "line exceeds the 8 MiB protocol ceiling")),
            Line::NotUtf8 => return Ok(bad("", "line is not valid UTF-8")),
            Line::Text(text) => text,
        };
        Ok(match serde_json::from_str(&text) {
            Ok(op) => Next::Op(op),
            Err(e) => bad(&id_hint(&text), &format!("unhandled op: {e}")),
        })
    }

    // A recording.

    fn recording(&mut self, id: &str, language: &str, bytes: u64) -> std::io::Result<Flow> {
        if !(1..=MAX_RECORDING_BYTES).contains(&bytes) {
            let detail = format!("a recording is 1 to {MAX_RECORDING_BYTES} bytes, not {bytes}");
            return self.refuse(id, detail);
        }
        let mut received: Vec<u8> = Vec::new();
        while (received.len() as u64) < bytes {
            match self.next()? {
                Next::Eof | Next::Op(Op::Shutdown) => return Ok(Flow::Stop),
                Next::Bad { detail, .. } => return self.refuse(id, detail),
                Next::Op(Op::Ping { id }) => {
                    self.pong(id)?;
                }
                Next::Op(Op::Recording { id: piece, data }) if piece == id => {
                    match frame(&data).and_then(|data| fits(&received, data, bytes)) {
                        Ok(data) => received.extend(data),
                        Err(detail) => return self.refuse(id, detail),
                    }
                }
                Next::Op(_other) => {
                    return self.refuse(id, "only the recording's pieces may follow it");
                }
            }
        }
        self.transcribe(id, language, received)?;
        Ok(Flow::Continue)
    }

    fn transcribe(&mut self, id: &str, language: &str, bytes: Vec<u8>) -> std::io::Result<()> {
        let decoded = match decode::decode_bytes(bytes) {
            Ok(decoded) => decoded,
            Err(e) => return self.fail(id, ErrorCode::DecodeFailed, e.to_string()),
        };
        let words = self
            .engine
            .load(&self.pack)
            .and_then(|pack| pack.transcribe(language, &pcm::to_f32(decoded.samples())));
        match words {
            Ok(words) => self.out.write(&Event::Result {
                id: id.to_string(),
                text: live::text(&live::uncut(words)),
                duration_ms: decoded.duration_ms(),
            }),
            Err(e) => self.fail(id, e.code(), e.to_string()),
        }
    }

    // A stream.

    fn stream(&mut self, request: StreamRequest) -> std::io::Result<Flow> {
        let id = request.id.as_str();
        let pack = match self.engine.load(&self.pack) {
            Ok(pack) => pack,
            Err(e) => {
                return self
                    .fail(id, e.code(), e.to_string())
                    .map(|()| Flow::Continue);
            }
        };
        let mut listener = match pack.listen(&request.language) {
            Ok(listener) => listener,
            Err(e) => {
                return self
                    .fail(id, e.code(), e.to_string())
                    .map(|()| Flow::Continue);
            }
        };
        self.out
            .write(&Event::StreamStarted { id: id.to_string() })?;
        let mut stretches = Stretches::new(request.live);
        let mut sent: u64 = 0;
        loop {
            match self.next()? {
                Next::Eof | Next::Op(Op::Shutdown) => return Ok(Flow::Stop),
                Next::Bad { detail, .. } => return self.refuse(id, detail),
                Next::Op(Op::Ping { id }) => {
                    self.pong(id)?;
                }
                Next::Op(Op::Audio { id: of, pcm }) if of == id => {
                    let samples = match frame(&pcm).and_then(samples) {
                        Ok(samples) => samples,
                        Err(detail) => return self.refuse(id, detail),
                    };
                    let events = listener.push(&samples);
                    if !self.send(id, &mut stretches, events, &mut sent)? {
                        return Ok(Flow::Continue);
                    }
                }
                Next::Op(Op::StreamEnd { id: of }) if of == id => {
                    return self.settle(id, listener.as_mut(), &mut stretches, sent);
                }
                Next::Op(_other) => {
                    return self.refuse(id, "only the stream's own ops may follow it");
                }
            }
        }
    }

    fn settle(
        &mut self,
        id: &str,
        listener: &mut dyn Listener,
        stretches: &mut Stretches,
        mut sent: u64,
    ) -> std::io::Result<Flow> {
        let events = live::finished(listener.finish());
        if self.send(id, stretches, events, &mut sent)? {
            self.out.write(&Event::StreamDone {
                id: id.to_string(),
                segments: sent,
            })?;
        }
        Ok(Flow::Continue)
    }

    /// Sends the segments `events` make. `false` once the stream failed, its
    /// error sent.
    fn send(
        &mut self,
        id: &str,
        stretches: &mut Stretches,
        events: Vec<tinyasr::Event>,
        sent: &mut u64,
    ) -> std::io::Result<bool> {
        for event in events {
            match stretches.take(event) {
                Ok(None) => {}
                Ok(Some(segment)) => {
                    *sent += 1;
                    self.out.write(&Event::Segment {
                        id: id.to_string(),
                        text: segment.text,
                        t0_ms: segment.t0_ms,
                        t1_ms: segment.t1_ms,
                        settled: segment.settled,
                        join: segment.join,
                    })?;
                }
                Err(e) => {
                    self.fail(id, e.code(), e.to_string())?;
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    // Replies.

    fn pong(&mut self, id: String) -> std::io::Result<Flow> {
        self.out.write(&Event::Pong { id })?;
        Ok(Flow::Continue)
    }

    fn fail(&mut self, id: &str, code: ErrorCode, message: String) -> std::io::Result<()> {
        self.out.write(&Event::error(id, code, message))
    }

    fn refuse(&mut self, id: &str, message: impl Into<String>) -> std::io::Result<Flow> {
        self.out
            .write(&Event::error(id, ErrorCode::BadRequest, message))?;
        Ok(Flow::Continue)
    }
}

/// One frame's base64 payload, within the frame budget.
fn frame(payload: &str) -> Result<Vec<u8>, String> {
    let bytes = BASE64
        .decode(payload)
        .map_err(|e| format!("frame is not valid base64: {e}"))?;
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(format!(
            "frame is {} bytes, over the {MAX_FRAME_BYTES}-byte ceiling",
            bytes.len()
        ));
    }
    Ok(bytes)
}

/// A recording's piece, if it does not take the recording past what was announced.
fn fits(received: &[u8], data: Vec<u8>, bytes: u64) -> Result<Vec<u8>, String> {
    if (received.len() + data.len()) as u64 > bytes {
        return Err(format!(
            "the recording's pieces exceed the {bytes} bytes announced"
        ));
    }
    Ok(data)
}

/// s16le bytes as normalized samples.
fn samples(bytes: Vec<u8>) -> Result<Vec<f32>, String> {
    pcm::from_le_bytes(&bytes)
        .map(|samples| pcm::to_f32(&samples))
        .map_err(|e| e.to_string())
}

fn bad(id: &str, detail: &str) -> Next {
    Next::Bad {
        id: id.to_string(),
        detail: detail.to_string(),
    }
}

/// Best-effort correlation id for a line that did not parse as an `Op`.
fn id_hint(text: &str) -> String {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|value| {
            value
                .get("id")
                .and_then(|id| id.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default()
}
