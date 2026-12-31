//! Whole NDJSON sessions driven in-process against a scripted engine: the
//! protocol's obligations, with no pack and no process.

mod support;

use fermix_stt::protocol::{ENGINE, ErrorCode, Event, MAX_RECORDING_BYTES, PROTOCOL_VERSION};
use support::{
    PACK, SHUTDOWN, Scripted, audio_op, drive, drive_raw, guess, joined, junk_fixture, ping,
    recording, recording_in, recording_op, stream_end, stream_start, tenth, wav_fixture, word,
};
use tinyasr::Event as Heard;

fn assert_hello(event: &Event) {
    let Event::Hello {
        protocol_version,
        engine,
        stt_version,
    } = event
    else {
        panic!("the first event must be hello, got {event:?}");
    };
    assert_eq!(*protocol_version, PROTOCOL_VERSION);
    assert_eq!(engine, ENGINE);
    assert_eq!(stt_version, "9.9.9");
}

/// The error `event` must be, as (id, code).
fn error_of(event: &Event) -> (&str, ErrorCode) {
    let Event::Error { id, code, message } = event else {
        panic!("expected an error, got {event:?}");
    };
    assert!(!message.is_empty(), "an error always says why: {event:?}");
    (id, *code)
}

/// The segments of `events`, as (text, t0, t1, final, join).
fn segments(events: &[Event]) -> Vec<(String, u64, u64, bool, bool)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Segment {
                id,
                text,
                t0_ms,
                t1_ms,
                settled,
                join,
            } => {
                assert_eq!(id, "s1");
                Some((text.clone(), *t0_ms, *t1_ms, *settled, *join))
            }
            _ => None,
        })
        .collect()
}

fn seg(text: &str, t0: u64, t1: u64, settled: bool) -> (String, u64, u64, bool, bool) {
    (text.to_string(), t0, t1, settled, false)
}

// The process.

#[test]
fn hello_is_the_first_line_even_with_no_input() {
    let events = drive(Scripted::new(), "");
    assert_eq!(events.len(), 1);
    assert_hello(&events[0]);
}

#[test]
fn hello_goes_out_before_the_pack_is_read() {
    let engine = Scripted::new();
    let asked = engine.asked();
    drive(engine, SHUTDOWN);
    assert!(asked.borrow().loads.is_empty(), "{:?}", asked.borrow());
}

#[test]
fn shutdown_stops_reading_at_once() {
    let input = format!("{SHUTDOWN}{}", recording("b1", "en", &wav_fixture()));
    let events = drive(Scripted::new(), &input);
    assert_eq!(events.len(), 1, "nothing after shutdown: {events:?}");
}

#[test]
fn a_ping_is_answered_with_its_id() {
    let events = drive(Scripted::new(), &ping("p7"));
    assert_eq!(
        events[1],
        Event::Pong {
            id: "p7".to_string()
        }
    );
}

// A recording.

#[test]
fn a_recording_is_recognized_whole_in_its_language() {
    let engine = Scripted::new().saying(vec![
        word("The", 0.1, 0.2),
        word("quick", 0.2, 0.4),
        word("brown", 0.4, 0.6),
        word("fox.", 0.6, 0.8),
    ]);
    let asked = engine.asked();
    let events = drive(
        engine,
        &format!("{}{SHUTDOWN}", recording("b1", "ru", &wav_fixture())),
    );

    assert_eq!(events.len(), 2, "{events:?}");
    assert_hello(&events[0]);
    let Event::Result {
        id,
        text,
        duration_ms,
    } = &events[1]
    else {
        panic!("expected a result, got {:?}", events[1]);
    };
    assert_eq!(id, "b1");
    assert_eq!(text, "The quick brown fox.");
    // The fixture is 300 ms of 44.1 kHz audio, resampled to 16 kHz.
    assert_eq!(*duration_ms, 300);

    let asked = asked.borrow();
    assert_eq!(asked.loads, vec![std::path::PathBuf::from(PACK)]);
    assert_eq!(asked.languages, vec!["ru"]);
    assert_eq!(asked.recordings, vec![4800]);
}

#[test]
fn a_recording_in_many_frames_is_the_same_recording() {
    let engine = Scripted::new().saying(vec![word("hello", 0.0, 0.3)]);
    let asked = engine.asked();
    let events = drive(engine, &recording_in("b1", "en", &wav_fixture(), 1000));

    assert!(
        matches!(
            &events[1],
            Event::Result {
                duration_ms: 300,
                ..
            }
        ),
        "{events:?}"
    );
    assert_eq!(asked.borrow().recordings, vec![4800]);
}

#[test]
fn words_that_join_are_written_with_no_space() {
    let engine = Scripted::new().saying(vec![
        word("今日", 0.0, 0.2),
        joined("は", 0.2, 0.3),
        joined("晴れ", 0.3, 0.6),
    ]);
    let events = drive(engine, &recording("b1", "en", &wav_fixture()));
    assert!(
        matches!(&events[1], Event::Result { text, .. } if text == "今日は晴れ"),
        "{events:?}"
    );
}

#[test]
fn a_ping_inside_a_recording_is_answered_and_the_recording_goes_on() {
    let wav = wav_fixture();
    let (first, rest) = wav.split_at(5000);
    let input = format!(
        "{{\"op\":\"transcribe\",\"id\":\"b1\",\"language\":\"en\",\"bytes\":{}}}\n{}{}{}",
        wav.len(),
        recording_op("b1", first),
        ping("b1"),
        recording_op("b1", rest)
    );
    let events = drive(Scripted::new(), &input);
    assert_eq!(
        events[1],
        Event::Pong {
            id: "b1".to_string()
        }
    );
    assert!(
        matches!(&events[2], Event::Result { id, .. } if id == "b1"),
        "{events:?}"
    );
}

#[test]
fn bytes_that_are_no_container_are_a_decode_failure() {
    let events = drive(Scripted::new(), &recording("b1", "en", &junk_fixture()));
    assert_eq!(error_of(&events[1]), ("b1", ErrorCode::DecodeFailed));
}

#[test]
fn a_pack_that_will_not_load_is_a_model_load_failure() {
    let events = drive(
        Scripted::new().unloadable(),
        &recording("b1", "en", &wav_fixture()),
    );
    assert_eq!(error_of(&events[1]), ("b1", ErrorCode::ModelLoadFailed));
}

#[test]
fn a_language_the_pack_lacks_is_refused_and_names_the_ones_it_has() {
    let events = drive(Scripted::new(), &recording("b1", "fr", &wav_fixture()));
    assert_eq!(error_of(&events[1]), ("b1", ErrorCode::BadRequest));
    let Event::Error { message, .. } = &events[1] else {
        unreachable!()
    };
    assert!(message.contains("en, ru, uk"), "{message}");
}

#[test]
fn a_recording_of_no_bytes_or_too_many_is_refused_before_any_frame() {
    for bytes in [0, MAX_RECORDING_BYTES + 1] {
        let input = format!(
            "{{\"op\":\"transcribe\",\"id\":\"b1\",\"language\":\"en\",\"bytes\":{bytes}}}\n"
        );
        let events = drive(Scripted::new(), &input);
        assert_eq!(
            error_of(&events[1]),
            ("b1", ErrorCode::BadRequest),
            "{bytes}"
        );
    }
}

#[test]
fn frames_past_the_announced_size_are_refused() {
    let input = format!(
        "{{\"op\":\"transcribe\",\"id\":\"b1\",\"language\":\"en\",\"bytes\":4}}\n{}",
        recording_op("b1", b"RIFF0")
    );
    let events = drive(Scripted::new(), &input);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(error_of(&events[1]), ("b1", ErrorCode::BadRequest));
}

#[test]
fn another_op_inside_a_recording_ends_it_with_its_own_id() {
    let input = format!(
        "{{\"op\":\"transcribe\",\"id\":\"b1\",\"language\":\"en\",\"bytes\":100}}\n{}{}",
        stream_start("s1", "en", true),
        recording("b2", "en", &wav_fixture()),
    );
    let events = drive(Scripted::new(), &input);
    assert_eq!(error_of(&events[1]), ("b1", ErrorCode::BadRequest));
    // The recording is over: the next request is answered on its own.
    assert!(
        matches!(&events[2], Event::Result { id, .. } if id == "b2"),
        "{events:?}"
    );
}

#[test]
fn an_oversize_frame_inside_a_recording_is_refused() {
    let input = format!(
        "{{\"op\":\"transcribe\",\"id\":\"b1\",\"language\":\"en\",\"bytes\":70000}}\n{}",
        recording_op("b1", &[0u8; 66_000])
    );
    let events = drive(Scripted::new(), &input);
    assert_eq!(error_of(&events[1]), ("b1", ErrorCode::BadRequest));
}

#[test]
fn eof_inside_a_recording_ends_the_session_with_no_reply() {
    let input = "{\"op\":\"transcribe\",\"id\":\"b1\",\"language\":\"en\",\"bytes\":100}\n";
    let events = drive(Scripted::new(), input);
    assert_eq!(events.len(), 1, "{events:?}");
}

/// The daemon's 8 MiB reassembly budget holds for a realistic long
/// transcript: one compact object, one trailing newline, no interior newline.
#[test]
fn a_long_transcript_is_delivered_as_one_line() {
    let words = (0..60_000)
        .map(|k| word("supercalifragilistic", k as f32, k as f32 + 0.5))
        .collect();
    let raw = drive_raw(
        Scripted::new().saying(words),
        &recording("b1", "en", &wav_fixture()),
    );

    let lines: Vec<&[u8]> = raw.split(|b| *b == b'\n').collect();
    // hello, result, and the empty tail after the final newline.
    assert_eq!(lines.len(), 3);
    assert!(lines[2].is_empty());
    assert!(
        lines[1].len() > 1_000_000,
        "line was {} bytes",
        lines[1].len()
    );
    assert!(lines[1].len() < 8 * 1024 * 1024);
    let event: Event = serde_json::from_slice(lines[1]).expect("the long line must be valid JSON");
    assert!(matches!(event, Event::Result { .. }));
}

#[test]
fn two_recordings_in_a_row_each_get_one_reply() {
    let input = format!(
        "{}{}",
        recording("b1", "en", &wav_fixture()),
        recording("b2", "en", &wav_fixture())
    );
    let events = drive(Scripted::new(), &input);
    assert_eq!(events.len(), 3, "{events:?}");
    assert!(matches!(&events[1], Event::Result { id, .. } if id == "b1"));
    assert!(matches!(&events[2], Event::Result { id, .. } if id == "b2"));
}

// A stream.

/// A stream of `pushes` tenths of a second, then its end.
fn stream(live: bool, pushes: usize) -> String {
    let mut ops = stream_start("s1", "en", live);
    for _ in 0..pushes {
        ops.push_str(&audio_op("s1", &tenth()));
    }
    ops.push_str(&stream_end("s1"));
    ops
}

#[test]
fn a_stream_shows_its_guesses_then_settles_each_stretch() {
    let engine = Scripted::new()
        .hearing(vec![
            vec![guess(vec![], vec![word("The", 0.28, 0.4)])],
            vec![guess(
                vec![word("The", 0.28, 0.4)],
                vec![word("quick", 0.4, 0.7)],
            )],
            // A re-check drops the first word: the stretch keeps its start.
            vec![guess(
                vec![word("quick", 0.42, 0.7), word("brown", 0.7, 1.2)],
                vec![],
            )],
            vec![Heard::Commit(vec![
                word("The", 0.28, 0.4),
                word("quick", 0.4, 0.7),
                word("brown", 0.7, 1.2),
            ])],
            vec![guess(vec![], vec![word("fox", 1.5, 1.8)])],
        ])
        .finishing(vec![Heard::Commit(vec![word("fox.", 1.5, 1.9)])]);
    let asked = engine.asked();
    let events = drive(engine, &format!("{}{SHUTDOWN}", stream(true, 5)));

    assert_hello(&events[0]);
    assert_eq!(
        events[1],
        Event::StreamStarted {
            id: "s1".to_string()
        }
    );
    assert_eq!(
        segments(&events),
        vec![
            seg("The", 280, 400, false),
            seg("The quick", 280, 700, false),
            seg("quick brown", 280, 1200, false),
            seg("The quick brown", 280, 1200, true),
            seg("fox", 1500, 1800, false),
            seg("fox.", 1500, 1900, true),
        ]
    );
    assert_eq!(
        events.last(),
        Some(&Event::StreamDone {
            id: "s1".to_string(),
            segments: 6
        })
    );
    assert_eq!(asked.borrow().pushed, 5 * 1600);
}

#[test]
fn a_stretch_that_starts_earlier_moves_its_start_back_but_never_before_the_last_settled_end() {
    let engine = Scripted::new().hearing(vec![
        vec![Heard::Commit(vec![word("One", 0.1, 0.5)])],
        vec![guess(vec![], vec![word("two", 0.9, 1.1)])],
        vec![guess(
            vec![word("and", 0.4, 0.9), word("two", 0.9, 1.1)],
            vec![],
        )],
    ]);
    let events = drive(engine, &stream(true, 3));
    assert_eq!(
        segments(&events),
        vec![
            seg("One", 100, 500, true),
            seg("two", 900, 1100, false),
            seg("and two", 500, 1100, false),
        ]
    );
}

#[test]
fn a_guess_with_no_words_takes_back_the_one_standing() {
    let engine = Scripted::new().hearing(vec![
        vec![guess(vec![], vec![word("um", 0.2, 0.3)])],
        vec![guess(vec![], vec![])],
        vec![guess(vec![], vec![])],
    ]);
    let events = drive(engine, &stream(true, 3));
    assert_eq!(
        segments(&events),
        vec![seg("um", 200, 300, false), seg("", 200, 200, false)]
    );
    assert!(matches!(
        events.last(),
        Some(Event::StreamDone { segments: 2, .. })
    ));
}

#[test]
fn a_stretch_that_joins_the_text_before_it_says_so() {
    let engine = Scripted::new().hearing(vec![
        vec![Heard::Commit(vec![word("今日", 0.1, 0.3)])],
        vec![Heard::Commit(vec![
            joined("は", 0.3, 0.4),
            joined("晴れ", 0.4, 0.7),
        ])],
    ]);
    let events = drive(engine, &stream(true, 2));
    assert_eq!(
        segments(&events),
        vec![
            ("今日".to_string(), 100, 300, true, false),
            ("は晴れ".to_string(), 300, 700, true, true),
        ]
    );
}

#[test]
fn a_stream_that_is_not_live_sends_settled_stretches_only() {
    let engine = Scripted::new()
        .hearing(vec![
            vec![guess(vec![], vec![word("The", 0.28, 0.4)])],
            vec![Heard::Commit(vec![
                word("The", 0.28, 0.4),
                word("end.", 0.4, 0.8),
            ])],
        ])
        .finishing(vec![Heard::Eou { at: 0.9, p: 0.97 }]);
    let events = drive(engine, &stream(false, 2));
    assert_eq!(segments(&events), vec![seg("The end.", 280, 800, true)]);
    assert!(matches!(
        events.last(),
        Some(Event::StreamDone { segments: 1, .. })
    ));
}

#[test]
fn a_silent_stream_completes_with_no_segments() {
    let events = drive(Scripted::new(), &stream(true, 20));
    assert_eq!(events.len(), 3, "{events:?}");
    assert!(matches!(events[2], Event::StreamDone { segments: 0, .. }));
}

// TinyASR writes "..." after the audio's last word when its end-of-turn head
// hears the speaker stop mid-thought. The words end where the speaker stopped.

#[test]
fn a_stream_cut_off_mid_thought_settles_without_the_dots() {
    let engine = Scripted::new()
        .hearing(vec![vec![Heard::Commit(vec![word("So...", 0.1, 0.5)])]])
        .finishing(vec![
            Heard::Eou { at: 1.4, p: 0.1 },
            Heard::Commit(vec![word("before", 0.6, 0.9), word("we...", 0.9, 1.2)]),
            guess(vec![], vec![]),
        ]);
    let events = drive(engine, &stream(true, 1));
    assert_eq!(
        segments(&events),
        vec![
            seg("So...", 100, 500, true),
            seg("before we", 600, 1200, true)
        ]
    );
}

#[test]
fn a_recording_cut_off_mid_thought_ends_without_the_dots() {
    let engine = Scripted::new().saying(vec![
        word("Call", 0.1, 0.3),
        word("the", 0.3, 0.4),
        word("client...", 0.4, 0.9),
    ]);
    let events = drive(engine, &recording("b1", "en", &wav_fixture()));
    assert!(
        matches!(&events[1], Event::Result { text, .. } if text == "Call the client"),
        "{events:?}"
    );
}

#[test]
fn settled_words_rewritten_end_the_stream_with_an_internal_error() {
    let engine = Scripted::new().hearing(vec![vec![Heard::Replace(vec![word("x", 0.0, 0.1)])]]);
    let events = drive(
        engine,
        &format!(
            "{}{}",
            stream(true, 2),
            recording("b1", "en", &wav_fixture())
        ),
    );

    assert_eq!(error_of(&events[2]), ("s1", ErrorCode::Internal));
    // The stream is gone: what the daemon still sent for it is refused,
    // loudly, and no stream_done ever appears.
    assert!(
        !events.iter().any(|e| matches!(e, Event::StreamDone { .. })),
        "{events:?}"
    );
    assert_eq!(error_of(&events[3]), ("s1", ErrorCode::BadRequest));
    assert_eq!(error_of(&events[4]), ("s1", ErrorCode::BadRequest));
    assert!(
        matches!(events.last(), Some(Event::Result { id, .. }) if id == "b1"),
        "{events:?}"
    );
}

#[test]
fn a_ping_inside_a_stream_is_answered_and_the_stream_goes_on() {
    let input = format!(
        "{}{}{}{}",
        stream_start("s1", "en", true),
        ping("s1"),
        audio_op("s1", &tenth()),
        stream_end("s1")
    );
    let events = drive(Scripted::new(), &input);
    assert_eq!(
        events[2],
        Event::Pong {
            id: "s1".to_string()
        }
    );
    assert!(
        matches!(events.last(), Some(Event::StreamDone { .. })),
        "{events:?}"
    );
}

#[test]
fn a_stream_in_a_language_the_pack_lacks_never_starts() {
    let events = drive(Scripted::new(), &stream_start("s1", "de", true));
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(error_of(&events[1]), ("s1", ErrorCode::BadRequest));
}

#[test]
fn a_stream_whose_pack_will_not_load_never_starts() {
    let events = drive(
        Scripted::new().unloadable(),
        &stream_start("s1", "en", true),
    );
    assert_eq!(error_of(&events[1]), ("s1", ErrorCode::ModelLoadFailed));
}

#[test]
fn a_stream_start_with_another_audio_shape_is_refused() {
    let input = "{\"op\":\"stream_start\",\"id\":\"s1\",\"language\":\"en\",\"live\":true,\
                 \"sample_rate\":48000,\"format\":\"s16le\",\"channels\":1}\n";
    let events = drive(Scripted::new(), input);
    assert_eq!(error_of(&events[1]), ("s1", ErrorCode::BadRequest));
}

#[test]
fn another_request_inside_a_stream_ends_it_with_the_streams_id() {
    for intruder in [
        stream_start("s2", "en", true),
        recording("b1", "en", &wav_fixture()),
    ] {
        let input = format!("{}{intruder}", stream_start("s1", "en", true));
        let events = drive(Scripted::new(), &input);
        assert!(matches!(&events[1], Event::StreamStarted { .. }));
        assert_eq!(
            error_of(&events[2]),
            ("s1", ErrorCode::BadRequest),
            "{intruder}"
        );
    }
}

#[test]
fn audio_with_no_stream_is_refused_with_its_own_id() {
    let events = drive(Scripted::new(), &audio_op("s1", &tenth()));
    assert_eq!(error_of(&events[1]), ("s1", ErrorCode::BadRequest));
}

#[test]
fn audio_for_another_stream_ends_the_one_in_flight() {
    let input = format!(
        "{}{}",
        stream_start("s1", "en", true),
        audio_op("s9", &tenth())
    );
    let events = drive(Scripted::new(), &input);
    assert_eq!(error_of(&events[2]), ("s1", ErrorCode::BadRequest));
}

#[test]
fn audio_that_is_no_whole_frame_of_samples_is_refused() {
    let odd = "{\"op\":\"audio\",\"id\":\"s1\",\"pcm\":\"AAEC\"}\n";
    let not_base64 = "{\"op\":\"audio\",\"id\":\"s1\",\"pcm\":\"not base64!!\"}\n";
    // 33_000 samples is 66_000 bytes, past the 65_536-byte frame ceiling.
    let oversize = audio_op("s1", &vec![0i16; 33_000]);
    for frame in [odd.to_string(), not_base64.to_string(), oversize] {
        let input = format!("{}{frame}", stream_start("s1", "en", true));
        let events = drive(Scripted::new(), &input);
        assert_eq!(error_of(&events[2]), ("s1", ErrorCode::BadRequest));
    }
}

#[test]
fn eof_inside_a_stream_ends_the_session_with_no_reply() {
    let input = format!(
        "{}{}",
        stream_start("s1", "en", true),
        audio_op("s1", &tenth())
    );
    let events = drive(Scripted::new(), &input);
    assert_eq!(events.len(), 2, "{events:?}");
}

#[test]
fn a_stream_can_be_followed_by_a_recording() {
    let input = format!(
        "{}{}",
        stream(true, 2),
        recording("b1", "en", &wav_fixture())
    );
    let events = drive(Scripted::new(), &input);
    assert!(
        matches!(events.last(), Some(Event::Result { id, .. }) if id == "b1"),
        "{events:?}"
    );
}

// Lines that are no op.

#[test]
fn an_unknown_op_is_refused_and_never_silent() {
    let events = drive(Scripted::new(), "{\"op\":\"teleport\",\"id\":\"z9\"}\n");
    assert_eq!(error_of(&events[1]), ("z9", ErrorCode::BadRequest));
}

#[test]
fn a_line_that_is_no_json_is_refused() {
    let events = drive(Scripted::new(), "this is not json\n\n");
    assert_eq!(events.len(), 3, "{events:?}");
    for event in &events[1..] {
        assert_eq!(error_of(event).1, ErrorCode::BadRequest);
    }
}

#[test]
fn an_oversize_line_is_refused_and_the_session_goes_on() {
    let huge = "a".repeat(9 * 1024 * 1024);
    let input = format!(
        "{{\"op\":\"audio\",\"id\":\"s1\",\"pcm\":\"{huge}\"}}\n{}",
        ping("p1")
    );
    let events = drive(Scripted::new(), &input);

    assert_eq!(events.len(), 3, "{events:?}");
    let Event::Error { code, message, .. } = &events[1] else {
        panic!("expected an error, got {:?}", events[1]);
    };
    assert_eq!(*code, ErrorCode::BadRequest);
    assert!(message.contains("8 MiB"), "{message}");
    assert_eq!(
        events[2],
        Event::Pong {
            id: "p1".to_string()
        }
    );
}
