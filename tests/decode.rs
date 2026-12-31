//! Container decode against committed fixtures. No network, no large assets.

mod support;

use fermix_stt::decode::{DecodeError, decode_bytes};
use support::{junk_fixture, wav_fixture};

#[test]
fn a_wav_fixture_decodes_to_16k_mono_pcm() {
    let pcm = decode_bytes(wav_fixture()).expect("the WAV fixture must decode");

    // 300 ms at 44.1 kHz resampled to 16 kHz is 4800 samples.
    assert_eq!(pcm.samples().len(), 4800);
    assert_eq!(pcm.duration_ms(), 300);
}

#[test]
fn the_decoded_tone_keeps_its_amplitude() {
    let pcm = decode_bytes(wav_fixture()).unwrap();
    // Skip the filter's settling region, then check the 440 Hz tone survived.
    let peak = pcm.samples()[1000..]
        .iter()
        .map(|s| s.unsigned_abs())
        .max()
        .expect("non-empty");
    assert!(peak > 12_000, "peak was {peak}");
    assert!(peak < 20_000, "peak was {peak}");
}

#[test]
fn bytes_that_are_no_container_are_refused() {
    let err = decode_bytes(junk_fixture()).unwrap_err();
    assert!(
        matches!(
            err,
            DecodeError::Unsupported { .. } | DecodeError::Failed { .. }
        ),
        "{err}"
    );
}

#[test]
fn a_recording_cut_short_is_refused_or_shorter_never_invented() {
    let mut wav = wav_fixture();
    wav.truncate(wav.len() / 2);
    // A WAV cut in half either decodes its first half or is refused; it never
    // comes back longer than what was sent.
    match decode_bytes(wav) {
        Ok(pcm) => assert!(pcm.duration_ms() <= 150, "{}", pcm.duration_ms()),
        Err(err) => assert!(
            matches!(
                err,
                DecodeError::Unsupported { .. } | DecodeError::Failed { .. }
            ),
            "{err}"
        ),
    }
}

#[test]
fn an_ogg_opus_voice_note_decodes_at_its_true_length() {
    // Android and Telegram voice notes: Ogg/Opus, mono. 2.592 s, as opusinfo
    // reads its granule positions, after the encoder's 312-sample pre-skip.
    let pcm = decode_bytes(support::fixture("voice_note_pangram.ogg"))
        .expect("an Ogg/Opus voice note must decode");
    assert_eq!(pcm.samples().len(), 41_472);
    assert_eq!(pcm.duration_ms(), 2592);
}

#[test]
fn a_stereo_opus_recording_is_mixed_to_mono_and_keeps_its_tone() {
    let pcm = decode_bytes(support::fixture("sine_440_stereo.opus"))
        .expect("a stereo Opus recording must decode");
    assert_eq!(pcm.duration_ms(), 300);
    let peak = pcm.samples()[1000..]
        .iter()
        .map(|s| s.unsigned_abs())
        .max()
        .expect("non-empty");
    assert!(peak > 12_000, "peak was {peak}");
    assert!(peak < 20_000, "peak was {peak}");
}
