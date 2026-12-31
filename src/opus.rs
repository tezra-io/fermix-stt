//! Opus, which symphonia demuxes from Ogg but does not decode: libopus, built
//! from source into the binary (the `opus` crate over `opusic-sys`, bundled).
//!
//! Android and Telegram voice notes are Ogg/Opus, so this is the codec most
//! recordings arrive in. Ogg says how many decoded frames to drop: the
//! encoder's pre-skip at the start, which symphonia reports as the track's
//! delay, and the last page's padding at the end, which it carries on the
//! last packet as its end trim.

use symphonia::core::packet::Packet;

/// Opus always decodes at 48 kHz, and Ogg counts its trims at that rate.
pub const RATE: u32 = 48_000;

/// The longest Opus packet: 120 ms at 48 kHz.
const MAX_PACKET_FRAMES: usize = 5760;

/// Decodes one Ogg/Opus stream, packet by packet, to mono.
pub struct OpusDecoder {
    decoder: opus::Decoder,
    out: Vec<f32>,
    /// Frames of the pre-skip still to drop.
    skip: usize,
}

impl OpusDecoder {
    /// A decoder for a stream of `channels` channels whose first `pre_skip`
    /// frames are the encoder's warm-up. Only one or two channels: more is a
    /// multistream recording (surround), which no voice note is.
    pub fn new(channels: usize, pre_skip: u32) -> Result<Self, String> {
        if !(1..=2).contains(&channels) {
            return Err(format!(
                "Opus with {channels} channels; only mono and stereo are read"
            ));
        }
        // libopus mixes a stereo stream down itself when asked for mono.
        let decoder = opus::Decoder::new(RATE, opus::Channels::Mono)
            .map_err(|e| format!("cannot start the Opus decoder: {e}"))?;
        Ok(Self {
            decoder,
            out: vec![0.0; MAX_PACKET_FRAMES],
            skip: pre_skip as usize,
        })
    }

    /// One packet as mono samples at [`RATE`], with what is left of the
    /// pre-skip and the packet's own trims dropped.
    pub fn decode(&mut self, packet: &Packet) -> Result<&[f32], String> {
        let frames = self
            .decoder
            .decode_float(&packet.data, &mut self.out, false)
            .map_err(|e| format!("Opus packet: {e}"))?;
        let skipped = self.skip.min(frames);
        self.skip -= skipped;
        let start = (skipped + packet.trim_start.get() as usize).min(frames);
        let end = frames
            .saturating_sub(packet.trim_end.get() as usize)
            .max(start);
        Ok(&self.out[start..end])
    }
}
