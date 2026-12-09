//! The console's sound through SDL, as it is made: the emulation thread pushes the AICA's
//! samples into a [`Queue`] after each slice it runs ([`crate::live::Live::sound`]), and
//! SDL's audio thread pulls them from there.
//!
//! The queue is kept short: the console runs in slices of at most a field, so a field and a
//! bit of samples is all a steady run needs. Past [`MOST`] the oldest are dropped (the
//! emulation got ahead, after a pause say), so the sound never lags the picture by more
//! than that; with too few (the host fell behind) SDL is given silence for the rest, and
//! the sound has a gap rather than slowing down.

use crate::live::SoundQueue;
use anyhow::{Result, anyhow};
use sdl3::audio::{AudioCallback, AudioFormat, AudioSpec, AudioStream, AudioStreamWithCallback};

/// The DAC's rate.
const RATE: i32 = 44_100;
/// The most samples kept: 100 ms.
const MOST: usize = RATE as usize / 10;

/// What SDL's audio thread runs: samples from the queue, silence when it has none.
struct Feed(SoundQueue);

impl AudioCallback<i16> for Feed {
    fn callback(&mut self, stream: &mut AudioStream, requested: i32) {
        // (`requested` is in values: two to a stereo sample.)
        let want = requested.max(0) as usize / 2;
        let mut out = Vec::with_capacity(2 * want);
        {
            let mut q = self.0.lock().unwrap();
            let excess = q.len().saturating_sub(MOST);
            q.drain(..excess);
            let n = want.min(q.len());
            out.extend(q.drain(..n).flatten());
        }
        out.resize(2 * want, 0);
        let _ = stream.put_data_i16(&out);
    }
}

/// The sound output while it is kept: SDL plays the queue's samples.
pub struct Speaker {
    _stream: AudioStreamWithCallback<Feed>,
    pub queue: SoundQueue,
}

impl Speaker {
    pub fn open(sdl: &sdl3::Sdl) -> Result<Self> {
        let audio = sdl.audio().map_err(|e| anyhow!("SDL's audio: {e}"))?;
        let queue = SoundQueue::default();
        let spec = AudioSpec { freq: Some(RATE), channels: Some(2), format: Some(AudioFormat::s16_sys()) };
        let stream = audio.open_playback_stream(&spec, Feed(queue.clone())).map_err(|e| anyhow!("opening the sound output: {e}"))?;
        stream.resume().map_err(|e| anyhow!("starting the sound output: {e}"))?;
        Ok(Self { _stream: stream, queue })
    }
}
