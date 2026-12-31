//! The shipped binary, spawned the way the daemon spawns it.
//!
//! The plain tests prove arguments, framing, ordering and exit status with no
//! pack. The ignored ones recognize real speech with the en-ru-uk pack in
//! `models/en-ru-uk/`, which `scripts/fetch-test-pack.sh` downloads and checks;
//! CI runs them with `--include-ignored`.

mod support;

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use fermix_stt::decode::decode_bytes;
use fermix_stt::protocol::{ENGINE, ErrorCode, Event, PROTOCOL_VERSION};
use support::{SHUTDOWN, audio_op, fixture, recording, stream_end, stream_start, wav_fixture};

/// A folder that is certainly no pack.
const NO_PACK: &str = "/nonexistent/fermix-stt/pack";

/// Feed `input` to a sidecar spawned with `args` and collect (events, exit code).
fn spawn(args: &[&str], input: &str) -> (Vec<Event>, i32) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_fermix-stt"))
        .args(args)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the sidecar");

    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write ops");
    // Closing stdin is the daemon's EOF signal.
    drop(child.stdin.take());

    let output = child.wait_with_output().expect("wait for the sidecar");
    let code = output
        .status
        .code()
        .expect("the sidecar must exit, not be signalled");
    (support::events(&output.stdout), code)
}

fn exit_code(args: &[&str]) -> Option<i32> {
    Command::new(env!("CARGO_BIN_EXE_fermix-stt"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .expect("run the sidecar")
        .status
        .code()
}

#[test]
fn hello_arrives_before_anything_else_and_eof_exits_zero() {
    let (events, code) = spawn(&["--pack", NO_PACK], "");
    assert_eq!(code, 0);
    assert_eq!(
        events,
        vec![Event::Hello {
            protocol_version: PROTOCOL_VERSION,
            engine: ENGINE.to_string(),
            stt_version: env!("CARGO_PKG_VERSION").to_string(),
        }]
    );
}

#[test]
fn shutdown_exits_zero() {
    let (events, code) = spawn(&["--pack", NO_PACK], SHUTDOWN);
    assert_eq!(code, 0);
    assert_eq!(events.len(), 1, "{events:?}");
}

#[test]
fn a_missing_pack_fails_each_request_and_the_process_stays() {
    let input = format!(
        "{}{}{SHUTDOWN}",
        recording("b1", "en", &wav_fixture()),
        stream_start("s1", "en", true)
    );
    let (events, code) = spawn(&["--pack", NO_PACK], &input);
    assert_eq!(code, 0);
    for (event, expected) in events[1..].iter().zip(["b1", "s1"]) {
        assert!(
            matches!(event, Event::Error { id, code, .. }
                if id == expected && *code == ErrorCode::ModelLoadFailed),
            "{event:?}"
        );
    }
    assert_eq!(events.len(), 3, "{events:?}");
}

#[test]
fn the_binary_reports_its_version() {
    let output = Command::new(env!("CARGO_BIN_EXE_fermix-stt"))
        .arg("--version")
        .output()
        .expect("run --version");
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        format!("fermix-stt {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn any_other_argument_list_exits_two() {
    for args in [
        &[][..],
        &["--pack"][..],
        &["--pack", "relative/pack"][..],
        &["--pack", NO_PACK, "--extra"][..],
        &["--model-dir", NO_PACK][..],
    ] {
        assert_eq!(exit_code(args), Some(2), "{args:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_lock_that_cannot_be_applied_exits_four_before_hello() {
    // A file where the pack folder should be: Landlock cannot allow listing a
    // file, so the lock fails before anything reaches stdout.
    let file = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/speech_pangram.mp3");
    let output = Command::new(env!("CARGO_BIN_EXE_fermix-stt"))
        .args(["--pack", file.to_str().expect("a UTF-8 path")])
        .env_clear()
        .stdin(Stdio::null())
        .output()
        .expect("run the sidecar");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(4), "{stderr}");
    assert!(output.stdout.is_empty(), "{:?}", output.stdout);
    assert!(
        stderr
            .lines()
            .any(|l| l.starts_with("fermix-stt: cannot lock the process") && l.contains("landlock")),
        "{stderr}"
    );
}

// Real speech, with the pack.

fn pack() -> String {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("models/en-ru-uk");
    assert!(
        dir.join("model.tzf").is_file() && dir.join("silero_vad.onnx").is_file(),
        "{} holds no pack: run scripts/fetch-test-pack.sh",
        dir.display()
    );
    dir.display().to_string()
}

/// The pangram the engine's transcription eval speaks, as an MP3.
fn pangram() -> Vec<u8> {
    fixture("speech_pangram.mp3")
}

fn words_of(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase()
        })
        .collect()
}

#[test]
#[ignore = "needs models/en-ru-uk (scripts/fetch-test-pack.sh)"]
fn a_recording_of_speech_is_recognized() {
    let input = format!("{}{SHUTDOWN}", recording("b1", "en", &pangram()));
    let (events, code) = spawn(&["--pack", &pack()], &input);
    assert_eq!(code, 0);
    let Event::Result { id, text, .. } = &events[1] else {
        panic!("expected a result, got {:?}", events[1]);
    };
    assert_eq!(id, "b1");
    let words = words_of(text);
    for expected in ["quick", "brown", "fox", "jumps", "lazy", "dog"] {
        assert!(
            words.iter().any(|w| w == expected),
            "{expected} missing from {text:?}"
        );
    }
}

#[test]
#[ignore = "needs models/en-ru-uk (scripts/fetch-test-pack.sh)"]
fn an_opus_voice_note_is_recognized() {
    let input = recording("b1", "en", &fixture("voice_note_pangram.ogg"));
    let (events, code) = spawn(&["--pack", &pack()], &input);
    assert_eq!(code, 0);
    let Event::Result {
        text, duration_ms, ..
    } = &events[1]
    else {
        panic!("expected a result, got {:?}", events[1]);
    };
    assert_eq!(*duration_ms, 2592);
    let words = words_of(text);
    for expected in ["quick", "brown", "fox", "jumps", "lazy", "dog"] {
        assert!(
            words.iter().any(|w| w == expected),
            "{expected} missing from {text:?}"
        );
    }
}

#[test]
#[ignore = "needs models/en-ru-uk (scripts/fetch-test-pack.sh)"]
fn a_live_stream_of_speech_guesses_then_settles_every_word() {
    let pcm = decode_bytes(pangram()).expect("the pangram decodes");
    let mut input = stream_start("s1", "en", true);
    // A tenth of a second a frame, as a dictation sends it; then a second of
    // silence, so the last words settle on their own.
    for chunk in pcm.samples().chunks(1600) {
        input.push_str(&audio_op("s1", chunk));
    }
    for _ in 0..10 {
        input.push_str(&audio_op("s1", &[0; 1600]));
    }
    input.push_str(&stream_end("s1"));

    let (events, code) = spawn(&["--pack", &pack()], &input);
    assert_eq!(code, 0);
    assert_eq!(
        events[1],
        Event::StreamStarted {
            id: "s1".to_string()
        }
    );
    let Some(Event::StreamDone { segments, .. }) = events.last() else {
        panic!("expected stream_done last, got {:?}", events.last());
    };
    assert_eq!(*segments as usize, events.len() - 3);

    let mut settled_to = 0;
    let mut said = String::new();
    let mut guesses = 0;
    for event in &events[2..events.len() - 1] {
        let Event::Segment {
            text,
            t0_ms,
            t1_ms,
            settled,
            ..
        } = event
        else {
            panic!("expected a segment, got {event:?}");
        };
        assert!(t0_ms <= t1_ms, "{event:?}");
        assert!(
            *t0_ms >= settled_to,
            "a stretch starts before the last settled end: {event:?}"
        );
        if *settled {
            settled_to = *t1_ms;
            said.push(' ');
            said.push_str(text);
        } else {
            guesses += 1;
        }
    }
    assert!(
        guesses > 0,
        "a live stream shows words before they settle: {events:?}"
    );
    let words = words_of(&said);
    for expected in ["quick", "brown", "fox", "jumps", "lazy", "dog"] {
        assert!(
            words.iter().any(|w| w == expected),
            "{expected} missing from {said:?}"
        );
    }
}

/// A voice note that stops mid-sentence, "I think we should send the draft to
/// Marta before we": TinyASR's end-of-turn head hears the speaker cut off and
/// writes "..." after "we". The recording and the stream's last settled words
/// both end at "we".
#[test]
#[ignore = "needs models/en-ru-uk (scripts/fetch-test-pack.sh)"]
fn speech_cut_off_mid_sentence_ends_without_the_dots() {
    let note = fixture("voice_note_cut_off.ogg");
    let pcm = decode_bytes(note.clone()).expect("the voice note decodes");
    let mut input = recording("b1", "en", &note);
    input.push_str(&stream_start("s1", "en", true));
    for chunk in pcm.samples().chunks(1600) {
        input.push_str(&audio_op("s1", chunk));
    }
    input.push_str(&stream_end("s1"));

    let (events, code) = spawn(&["--pack", &pack()], &input);
    assert_eq!(code, 0);
    let Event::Result { text, .. } = &events[1] else {
        panic!("expected a result, got {:?}", events[1]);
    };
    let last_settled = events.iter().rev().find_map(|event| match event {
        Event::Segment {
            text,
            settled: true,
            ..
        } => Some(text),
        _ => None,
    });
    for said in [Some(text), last_settled] {
        let said = said.expect("words were settled");
        assert!(said.ends_with(" before we"), "{said:?}");
    }
}

#[test]
#[ignore = "needs models/en-ru-uk (scripts/fetch-test-pack.sh)"]
fn a_language_the_pack_lacks_is_refused_with_the_ones_it_has() {
    let (events, _) = spawn(&["--pack", &pack()], &stream_start("s1", "fr", true));
    let Event::Error { id, code, message } = &events[1] else {
        panic!("expected an error, got {:?}", events[1]);
    };
    assert_eq!((id.as_str(), *code), ("s1", ErrorCode::BadRequest));
    for language in ["en", "ru", "uk"] {
        assert!(message.contains(language), "{message}");
    }
}
