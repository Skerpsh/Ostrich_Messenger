//! Call sounds, made here (no files), the same as the apps': two short
//! chirps every two seconds for a call coming in, and the ringback tone
//! (425 Hz, a second on, four off) while calling.

use std::num::NonZero;

use rodio::Source;

const RATE: u32 = 48_000;

/// Plays until dropped.
pub struct Tone {
    _sink: rodio::MixerDeviceSink,
    player: rodio::Player,
}

impl Drop for Tone {
    fn drop(&mut self) {
        self.player.stop();
    }
}

/// A call coming in.
pub fn ringing() -> Option<Tone> {
    play(&[659.0, 880.0], &[(0, 180), (280, 180)], 2000, 0.12)
}

/// Calling: the other side's phone rings.
pub fn calling() -> Option<Tone> {
    play(&[425.0], &[(0, 1000)], 5000, 0.08)
}

/// One period: the `frequencies` together during each beep (start and
/// length in ms), silence in between.
fn period(frequencies: &[f32], beeps: &[(u32, u32)], every_ms: u32, volume: f32) -> Vec<f32> {
    let len = (RATE * every_ms / 1000) as usize;
    let mut samples = vec![0f32; len];
    // Short fades, so a beep does not click.
    let fade = (RATE / 100) as usize;
    for &(start, length) in beeps {
        let from = (RATE * start / 1000) as usize;
        let n = (RATE * length / 1000) as usize;
        for i in 0..n.min(len.saturating_sub(from)) {
            let t = i as f32 / RATE as f32;
            let wave: f32 = frequencies.iter().map(|f| (t * f * std::f32::consts::TAU).sin()).sum::<f32>() / frequencies.len() as f32;
            let edge = (i.min(n - i) as f32 / fade as f32).min(1.0);
            samples[from + i] = wave * volume * edge;
        }
    }
    samples
}

fn play(frequencies: &[f32], beeps: &[(u32, u32)], every_ms: u32, volume: f32) -> Option<Tone> {
    let mut sink = rodio::DeviceSinkBuilder::open_default_sink().ok()?;
    sink.log_on_drop(false);
    let player = rodio::Player::connect_new(sink.mixer());
    let one = NonZero::new(1).expect("1");
    let rate = NonZero::new(RATE).expect("rate");
    let samples = period(frequencies, beeps, every_ms, volume);
    player.append(rodio::buffer::SamplesBuffer::new(one, rate, samples).repeat_infinite());
    player.play();
    Some(Tone { _sink: sink, player })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beeps_where_they_should() {
        let p = period(&[425.0], &[(0, 1000)], 5000, 0.08);
        assert_eq!(p.len(), 5 * RATE as usize);
        let loud = |range: std::ops::Range<usize>| p[range].iter().fold(0f32, |m, s| m.max(s.abs()));
        assert!(loud(1000..40_000) > 0.07);
        assert!(loud(49_000..p.len()) == 0.0);
    }
}
