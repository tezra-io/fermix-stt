//! Shared helpers for the integration tests: a scripted engine and the op
//! lines the daemon sends. Nothing here touches the network or a pack.

#![allow(dead_code)]

use std::cell::RefCell;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use fermix_stt::asr::{Engine, EngineError, Listener, Pack};
use fermix_stt::protocol::{Event, MAX_FRAME_BYTES};
use fermix_stt::session;
use tinyasr::{Event as Heard, Word};

/// The pack folder every in-process session is given; the scripted engine
/// only records it.
pub const PACK: &str = "/packs/en-ru-uk";

/// What the scripted engine was asked to do.
#[derive(Debug, Default, Clone)]
pub struct Asked {
    /// Every folder `load` was given.
    pub loads: Vec<PathBuf>,
    /// Every language a recording or a stream asked for.
    pub languages: Vec<String>,
    /// The samples of each recording recognized.
    pub recordings: Vec<usize>,
    /// The samples pushed into streams, in all.
    pub pushed: usize,
}

/// An engine that says what it is scripted to: TinyASR's own events, with no
/// pack behind them.
#[derive(Clone)]
pub struct Scripted {
    languages: Vec<&'static str>,
    loads: bool,
    words: Vec<Word>,
    pushes: Vec<Vec<Heard>>,
    finish: Vec<Heard>,
    asked: Rc<RefCell<Asked>>,
}

impl Scripted {
    /// A pack with `en`, `ru` and `uk` that hears nothing.
    pub fn new() -> Self {
        Self {
            languages: vec!["en", "ru", "uk"],
            loads: true,
            words: Vec::new(),
            pushes: Vec::new(),
            finish: Vec::new(),
            asked: Rc::default(),
        }
    }

    /// Every recording is these words.
    pub fn saying(mut self, words: Vec<Word>) -> Self {
        self.words = words;
        self
    }

    /// The n-th push into a stream answers with `pushes[n]`, later ones with nothing.
    pub fn hearing(mut self, pushes: Vec<Vec<Heard>>) -> Self {
        self.pushes = pushes;
        self
    }

    /// `stream_end` answers with these.
    pub fn finishing(mut self, finish: Vec<Heard>) -> Self {
        self.finish = finish;
        self
    }

    /// The pack never loads.
    pub fn unloadable(mut self) -> Self {
        self.loads = false;
        self
    }

    /// What the engine was asked, shared with the session that owns it.
    pub fn asked(&self) -> Rc<RefCell<Asked>> {
        Rc::clone(&self.asked)
    }

    fn check(&self, language: &str) -> Result<(), EngineError> {
        self.asked.borrow_mut().languages.push(language.to_string());
        if self.languages.contains(&language) {
            return Ok(());
        }
        Err(EngineError::Language(format!(
            "this pack has no language {language:?}; it has {}",
            self.languages.join(", ")
        )))
    }
}

impl Engine for Scripted {
    fn load(&self, dir: &Path) -> Result<Box<dyn Pack>, EngineError> {
        self.asked.borrow_mut().loads.push(dir.to_path_buf());
        if !self.loads {
            return Err(EngineError::PackLoad {
                dir: dir.display().to_string(),
                detail: "the scripted pack never loads".to_string(),
            });
        }
        Ok(Box::new(self.clone()))
    }
}

impl Pack for Scripted {
    fn transcribe(&self, language: &str, pcm: &[f32]) -> Result<Vec<Word>, EngineError> {
        self.check(language)?;
        self.asked.borrow_mut().recordings.push(pcm.len());
        Ok(self.words.clone())
    }

    fn listen<'p>(&'p self, language: &str) -> Result<Box<dyn Listener + 'p>, EngineError> {
        self.check(language)?;
        Ok(Box::new(ScriptedListener {
            script: self,
            next: 0,
        }))
    }
}

struct ScriptedListener<'p> {
    script: &'p Scripted,
    next: usize,
}

impl Listener for ScriptedListener<'_> {
    fn push(&mut self, pcm: &[f32]) -> Vec<Heard> {
        self.script.asked.borrow_mut().pushed += pcm.len();
        let heard = self.script.pushes.get(self.next).cloned();
        self.next += 1;
        heard.unwrap_or_default()
    }

    fn finish(&mut self) -> Vec<Heard> {
        self.script.finish.clone()
    }
}

/// A word heard from `start` to `end` seconds, written after a space.
pub fn word(text: &str, start: f32, end: f32) -> Word {
    Word {
        text: text.to_string(),
        start,
        end,
        join: false,
    }
}

/// A word written straight after the one before it.
pub fn joined(text: &str, start: f32, end: f32) -> Word {
    Word {
        join: true,
        ..word(text, start, end)
    }
}

/// A guess: `open` words, then the streaming pass's `tail`.
pub fn guess(open: Vec<Word>, tail: Vec<Word>) -> Heard {
    Heard::Partial { open, tail }
}

/// Run a whole session in-process against `input` and return the raw stdout.
pub fn drive_raw(engine: Scripted, input: &str) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    session::run(
        Box::new(engine),
        Path::new(PACK),
        BufReader::new(input.as_bytes()),
        &mut out,
        "9.9.9",
    )
    .expect("the session must not fail on a healthy pipe");
    out
}

/// Run a whole session in-process and decode every event it sent.
pub fn drive(engine: Scripted, input: &str) -> Vec<Event> {
    events(&drive_raw(engine, input))
}

/// Every line of `raw` as an event.
pub fn events(raw: &[u8]) -> Vec<Event> {
    std::str::from_utf8(raw)
        .expect("stdout must be UTF-8")
        .lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|e| panic!("undecodable event {line}: {e}"))
        })
        .collect()
}

/// A recording as the daemon sends it: `transcribe`, then its bytes in
/// frames of at most `frame` bytes.
pub fn recording_in(id: &str, language: &str, bytes: &[u8], frame: usize) -> String {
    let mut ops = format!(
        "{{\"op\":\"transcribe\",\"id\":\"{id}\",\"language\":\"{language}\",\"bytes\":{}}}\n",
        bytes.len()
    );
    for piece in bytes.chunks(frame) {
        ops.push_str(&recording_op(id, piece));
    }
    ops
}

/// A recording in frames of the largest size the protocol allows.
pub fn recording(id: &str, language: &str, bytes: &[u8]) -> String {
    recording_in(id, language, bytes, MAX_FRAME_BYTES)
}

/// One `recording` frame.
pub fn recording_op(id: &str, data: &[u8]) -> String {
    format!(
        "{{\"op\":\"recording\",\"id\":\"{id}\",\"data\":\"{}\"}}\n",
        BASE64.encode(data)
    )
}

/// `stream_start` for a stream of the protocol's one audio shape.
pub fn stream_start(id: &str, language: &str, live: bool) -> String {
    format!(
        "{{\"op\":\"stream_start\",\"id\":\"{id}\",\"language\":\"{language}\",\"live\":{live},\
         \"sample_rate\":16000,\"format\":\"s16le\",\"channels\":1}}\n"
    )
}

/// One `audio` frame carrying `samples` as base64 s16le.
pub fn audio_op(id: &str, samples: &[i16]) -> String {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    format!(
        "{{\"op\":\"audio\",\"id\":\"{id}\",\"pcm\":\"{}\"}}\n",
        BASE64.encode(bytes)
    )
}

/// `stream_end` for `id`.
pub fn stream_end(id: &str) -> String {
    format!("{{\"op\":\"stream_end\",\"id\":\"{id}\"}}\n")
}

/// `ping` with `id`.
pub fn ping(id: &str) -> String {
    format!("{{\"op\":\"ping\",\"id\":\"{id}\"}}\n")
}

/// `shutdown`.
pub const SHUTDOWN: &str = "{\"op\":\"shutdown\"}\n";

/// 100 ms of silence at 16 kHz.
pub fn tenth() -> Vec<i16> {
    vec![0; 1600]
}

/// The committed WAV fixture's bytes: 300 ms of 440 Hz, mono, 44.1 kHz.
pub fn wav_fixture() -> Vec<u8> {
    fixture("sine_440_44k1_mono.wav")
}

/// Bytes that are no media container.
pub fn junk_fixture() -> Vec<u8> {
    fixture("not_audio.amr")
}

/// A committed fixture's bytes.
pub fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}
