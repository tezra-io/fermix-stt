//! TinyASR's live events as the protocol's segments (PROTOCOL.md, *Segments*).
//!
//! TinyASR sends the words not settled yet as a whole new guess each time
//! (`Partial`), and settled words once (`Commit`). A re-check can move a
//! guess's first word, or drop a word only one pass wrote, so a guess's own
//! first word is no steady start: a later guess that started later would leave
//! the earlier one standing beside it. So each stretch of speech holds one
//! start, the earliest seen since the stretch before it was settled, and every
//! guess and the settled words of the stretch carry it.
//!
//! At the end of the audio TinyASR may write "..." after the last word, which
//! the sidecar takes off ([`uncut`]).

use crate::asr::EngineError;

/// One `segment` event's content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// The stretch's words.
    pub text: String,
    /// The stretch's start, ms from the stream's first audio.
    pub t0_ms: u64,
    /// The end of the stretch's last word.
    pub t1_ms: u64,
    /// Settled, never to be replaced.
    pub settled: bool,
    /// The first word joins the text before the stretch with no space.
    pub join: bool,
}

/// The stream's stretches: what is settled so far and the one still open.
#[derive(Debug)]
pub struct Stretches {
    live: bool,
    /// The end of the stretch settled last.
    settled_to: u64,
    /// The open stretch's start, once a word of it was heard.
    start: Option<u64>,
    /// Whether a guess of the open stretch is standing.
    shown: bool,
}

impl Stretches {
    /// A stream's stretches; `live: false` sends settled ones only.
    pub fn new(live: bool) -> Self {
        Self {
            live,
            settled_to: 0,
            start: None,
            shown: false,
        }
    }

    /// The segment one TinyASR event makes, if any.
    pub fn take(&mut self, event: tinyasr::Event) -> Result<Option<Segment>, EngineError> {
        match event {
            tinyasr::Event::Commit(words) => Ok(self.settle(&words)),
            tinyasr::Event::Partial { open, tail } if self.live => {
                Ok(self.guess(&[open, tail].concat()))
            }
            tinyasr::Event::Partial { .. } | tinyasr::Event::Eou { .. } => Ok(None),
            // Only the paragraph model rewrites settled words, and it is never loaded.
            tinyasr::Event::Replace(_) => Err(EngineError::Recognition(
                "settled words were replaced, which this sidecar never asks for".to_string(),
            )),
        }
    }

    fn guess(&mut self, words: &[tinyasr::Word]) -> Option<Segment> {
        let Some((first, last)) = words.first().zip(words.last()) else {
            return self.take_back();
        };
        let t0_ms = self.start_with(ms(first.start));
        self.shown = true;
        Some(segment(words, t0_ms, ms(last.end), false, first.join))
    }

    // A guess with no words takes back the one standing, and keeps the start:
    // the next words of the stretch are the same stretch.
    fn take_back(&mut self) -> Option<Segment> {
        let t0_ms = self.start.filter(|_| self.shown)?;
        self.shown = false;
        Some(Segment {
            text: String::new(),
            t0_ms,
            t1_ms: t0_ms,
            settled: false,
            join: false,
        })
    }

    fn settle(&mut self, words: &[tinyasr::Word]) -> Option<Segment> {
        let Some((first, last)) = words.first().zip(words.last()) else {
            return self.take_back();
        };
        let t0_ms = self.start_with(ms(first.start));
        let settled = segment(words, t0_ms, ms(last.end), true, first.join);
        self.settled_to = settled.t1_ms;
        self.start = None;
        self.shown = false;
        Some(settled)
    }

    /// The open stretch's start once a word starting at `heard` is in it: never
    /// later than before, never before the stretch settled last.
    fn start_with(&mut self, heard: u64) -> u64 {
        let start = self.start.map_or(heard, |start| start.min(heard));
        let start = start.max(self.settled_to);
        self.start = Some(start);
        start
    }
}

fn segment(words: &[tinyasr::Word], t0_ms: u64, end: u64, settled: bool, join: bool) -> Segment {
    Segment {
        text: text(words),
        t0_ms,
        t1_ms: end.max(t0_ms),
        settled,
        join,
    }
}

/// Words written out: a space before each, unless it joins the one before.
pub fn text(words: &[tinyasr::Word]) -> String {
    let mut out = String::new();
    for (k, word) in words.iter().enumerate() {
        if k > 0 && !word.join {
            out.push(' ');
        }
        out.push_str(&word.text);
    }
    out
}

/// What TinyASR writes after the audio's last word when its end-of-turn head
/// hears the speaker stop mid-thought, at a stream's `finish` (`close_last`)
/// and at a recording's end alike. The words end where the speaker stopped,
/// so the sidecar takes it off.
const CUT_OFF: &str = "...";

/// The audio's last words without a trailing `CUT_OFF` on the last one; a
/// last word that was only the dots goes. Nothing else changes.
pub fn uncut(mut words: Vec<tinyasr::Word>) -> Vec<tinyasr::Word> {
    let Some(last) = words.last_mut() else {
        return words;
    };
    let Some(kept) = last.text.strip_suffix(CUT_OFF).map(str::len) else {
        return words;
    };
    if kept == 0 {
        words.pop();
    } else {
        last.text.truncate(kept);
    }
    words
}

/// A stream's `finish` events, with its last settled words [`uncut`]: they
/// end the audio.
pub fn finished(mut events: Vec<tinyasr::Event>) -> Vec<tinyasr::Event> {
    let last = events.iter_mut().rev().find_map(|event| match event {
        tinyasr::Event::Commit(words) => Some(words),
        _ => None,
    });
    if let Some(words) = last {
        *words = uncut(std::mem::take(words));
    }
    events
}

/// Seconds from the first audio to whole milliseconds.
fn ms(seconds: f32) -> u64 {
    (seconds.max(0.0) * 1000.0).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use tinyasr::{Event, Word};

    fn word(text: &str, start: f32, end: f32) -> Word {
        Word {
            text: text.to_string(),
            start,
            end,
            join: false,
        }
    }

    fn joined(text: &str, start: f32, end: f32) -> Word {
        Word {
            join: true,
            ..word(text, start, end)
        }
    }

    fn partial(open: Vec<Word>) -> Event {
        Event::Partial { open, tail: vec![] }
    }

    fn take(stretches: &mut Stretches, event: Event) -> Option<Segment> {
        stretches.take(event).expect("no recognition error")
    }

    #[test]
    fn guesses_and_the_settled_words_of_a_stretch_share_its_start() {
        let mut s = Stretches::new(true);
        let a = take(&mut s, partial(vec![word("I", 0.28, 0.32)])).unwrap();
        let b = take(
            &mut s,
            partial(vec![word("I", 0.28, 0.32), word("think", 0.6, 0.64)]),
        )
        .unwrap();
        let c = take(
            &mut s,
            Event::Commit(vec![word("I", 0.28, 0.32), word("think.", 0.6, 0.7)]),
        )
        .unwrap();

        assert_eq!((a.t0_ms, a.text.as_str(), a.settled), (280, "I", false));
        assert_eq!((b.t0_ms, b.t1_ms, b.text.as_str()), (280, 640, "I think"));
        assert_eq!((c.t0_ms, c.t1_ms, c.settled), (280, 700, true));
    }

    // A re-check moved the first word later and dropped "The": the start stays
    // where the stretch began, so the new guess replaces the old one whole.
    #[test]
    fn a_start_that_moves_later_keeps_the_stretch_start() {
        let mut s = Stretches::new(true);
        take(
            &mut s,
            partial(vec![word("The", 3.8, 3.9), word("draft", 3.9, 4.16)]),
        );
        let moved = take(&mut s, partial(vec![word("Draft", 4.0, 4.16)])).unwrap();
        assert_eq!((moved.t0_ms, moved.text.as_str()), (3800, "Draft"));
    }

    #[test]
    fn a_start_that_moves_earlier_is_taken() {
        let mut s = Stretches::new(true);
        take(&mut s, partial(vec![word("draft", 3.9, 4.16)]));
        let earlier = take(
            &mut s,
            partial(vec![word("The", 3.8, 3.9), word("draft", 3.9, 4.16)]),
        )
        .unwrap();
        let settled = take(&mut s, Event::Commit(vec![word("draft", 3.9, 4.16)])).unwrap();
        assert_eq!(earlier.t0_ms, 3800);
        assert_eq!(settled.t0_ms, 3800, "the settled words replace every guess");
    }

    #[test]
    fn the_next_stretch_never_starts_before_the_last_settled_one_ends() {
        let mut s = Stretches::new(true);
        take(&mut s, Event::Commit(vec![word("afternoon.", 2.9, 3.4)]));
        let next = take(&mut s, partial(vec![word("The", 3.3, 3.9)])).unwrap();
        assert_eq!(next.t0_ms, 3400);
    }

    #[test]
    fn a_guess_with_no_words_takes_back_the_one_standing_once() {
        let mut s = Stretches::new(true);
        assert_eq!(take(&mut s, partial(vec![])), None, "nothing to take back");
        take(&mut s, partial(vec![word("l", 10.4, 10.41)]));
        let back = take(&mut s, partial(vec![])).unwrap();
        assert_eq!(
            back,
            Segment {
                text: String::new(),
                t0_ms: 10400,
                t1_ms: 10400,
                settled: false,
                join: false
            }
        );
        assert_eq!(take(&mut s, partial(vec![])), None);
    }

    #[test]
    fn the_tail_after_the_rechecked_words_is_part_of_the_guess() {
        let mut s = Stretches::new(true);
        let g = take(
            &mut s,
            Event::Partial {
                open: vec![word("Could", 8.92, 9.08), word("you", 9.08, 9.24)],
                tail: vec![word("send", 9.24, 9.5)],
            },
        )
        .unwrap();
        assert_eq!((g.text.as_str(), g.t1_ms), ("Could you send", 9500));
    }

    #[test]
    fn words_that_join_are_written_without_a_space_and_the_first_says_so() {
        let mut s = Stretches::new(true);
        take(&mut s, Event::Commit(vec![word("你好", 0.1, 0.4)]));
        let g = take(
            &mut s,
            partial(vec![joined("世", 0.5, 0.6), joined("界", 0.6, 0.7)]),
        )
        .unwrap();
        assert_eq!((g.text.as_str(), g.join), ("世界", true));
    }

    #[test]
    fn a_stream_that_is_not_live_sends_only_settled_stretches() {
        let mut s = Stretches::new(false);
        assert_eq!(take(&mut s, partial(vec![word("I", 0.2, 0.3)])), None);
        let c = take(&mut s, Event::Commit(vec![word("I", 0.2, 0.3)])).unwrap();
        assert_eq!((c.t0_ms, c.settled), (200, true));
    }

    #[test]
    fn an_empty_settle_takes_back_a_standing_guess() {
        let mut s = Stretches::new(true);
        take(&mut s, partial(vec![word("um", 1.0, 1.2)]));
        let back = take(&mut s, Event::Commit(vec![])).unwrap();
        assert_eq!((back.text.as_str(), back.settled), ("", false));
    }

    #[test]
    fn end_of_turn_diagnostics_make_no_segment() {
        let mut s = Stretches::new(true);
        assert_eq!(take(&mut s, Event::Eou { at: 1.0, p: 0.9 }), None);
    }

    #[test]
    fn replaced_settled_words_are_a_recognition_error() {
        let mut s = Stretches::new(true);
        let err = s.take(Event::Replace(vec![])).unwrap_err();
        assert!(matches!(err, EngineError::Recognition(_)), "{err}");
    }

    fn texts(words: &[Word]) -> Vec<&str> {
        words.iter().map(|w| w.text.as_str()).collect()
    }

    #[test]
    fn the_dots_after_the_last_word_are_taken_off() {
        let words = uncut(vec![word("before", 0.6, 0.9), word("we...", 0.9, 1.2)]);
        assert_eq!(texts(&words), ["before", "we"]);
        assert_eq!((words[1].start, words[1].end), (0.9, 1.2));
    }

    #[test]
    fn only_the_three_dots_on_the_last_word_are_taken_off() {
        for last in ["we", "we.", "we?", "we!", "we…", "we.."] {
            let words = uncut(vec![word("So...", 0.1, 0.5), word(last, 0.6, 0.9)]);
            assert_eq!(texts(&words), ["So...", last]);
        }
        assert!(uncut(vec![]).is_empty());
    }

    #[test]
    fn a_last_word_of_dots_alone_goes() {
        let words = uncut(vec![word("we", 0.9, 1.2), word("...", 1.2, 1.3)]);
        assert_eq!(texts(&words), ["we"]);
    }

    #[test]
    fn finish_takes_the_dots_off_its_last_settled_words_only() {
        let events = finished(vec![
            Event::Commit(vec![word("So...", 0.1, 0.5)]),
            Event::Eou { at: 1.4, p: 0.1 },
            Event::Commit(vec![word("before", 0.6, 0.9), word("we...", 0.9, 1.2)]),
            partial(vec![]),
        ]);
        assert_eq!(
            events,
            [
                Event::Commit(vec![word("So...", 0.1, 0.5)]),
                Event::Eou { at: 1.4, p: 0.1 },
                Event::Commit(vec![word("before", 0.6, 0.9), word("we", 0.9, 1.2)]),
                partial(vec![]),
            ]
        );
    }

    #[test]
    fn times_before_the_first_audio_are_zero() {
        assert_eq!(ms(-0.01), 0);
        assert_eq!(ms(1.2345), 1235);
    }
}
