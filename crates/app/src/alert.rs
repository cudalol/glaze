//! Glaze's own short sounds, at the volume from the settings.
//!
//! They are played by this process, so that system audio doesn't record them.

use glaze_settings::Sounds;
use std::{f32::consts::TAU, thread};
use windows::{
    Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT},
    core::PCWSTR,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Clip,
    Start,
    Stop,
    Error,
}

pub fn play(sounds: &Sounds, kind: Kind) {
    let wanted = match kind {
        Kind::Clip => sounds.on_clip,
        Kind::Start | Kind::Stop => sounds.on_record,
        Kind::Error => sounds.on_error,
    };
    if !sounds.enabled || !wanted || sounds.volume == 0 {
        return;
    }
    let data = wave(kind, sounds.volume as f32 / 100.0);
    thread::spawn(move || {
        // SAFETY: the data is a complete WAV file and outlives this call, which waits for the end.
        let _ = unsafe {
            PlaySoundW(
                PCWSTR(data.as_ptr().cast()),
                None,
                SND_MEMORY | SND_NODEFAULT,
            )
        };
    });
}

/// A drop of water for clips, and two-note relatives for the rest.
fn wave(kind: Kind, volume: f32) -> Vec<u8> {
    const RATE: usize = 48_000;
    let notes: &[(f32, f32, f32)] = match kind {
        // Start in seconds, frequency, and how far it glides.
        Kind::Clip => &[(0.0, 880.0, 1.5), (0.09, 1318.0, 1.12)],
        Kind::Start => &[(0.0, 587.0, 1.0), (0.10, 880.0, 1.0)],
        Kind::Stop => &[(0.0, 880.0, 1.0), (0.10, 587.0, 1.0)],
        Kind::Error => &[(0.0, 330.0, 1.0), (0.14, 262.0, 1.0)],
    };
    let mut samples = vec![0.0_f32; RATE * 45 / 100];
    for (start, pitch, glide) in notes {
        let mut phase = 0.0;
        for (i, sample) in samples.iter_mut().enumerate() {
            let t = i as f32 / RATE as f32 - start;
            if t >= 0.0 {
                let bend = 1.0 + (glide - 1.0) * (t / 0.06).min(1.0);
                phase += pitch * bend / RATE as f32;
                let loud = (t / 0.004).min(1.0) * (-t * 14.0).exp();
                *sample += ((phase * TAU).sin() + (phase * 2.0 * TAU).sin() * 0.18) * loud;
            }
        }
    }
    let scaled: Vec<f32> = samples.iter().map(|s| s * volume * 0.22).collect();
    file(&scaled)
}

/// Plays 48 kHz audio and waits for its end.
pub fn play_samples(samples: &[[f32; 2]]) {
    let mono: Vec<f32> = samples.iter().map(|s| (s[0] + s[1]) / 2.0).collect();
    let data = file(&mono);
    // SAFETY: the data is a complete WAV file and outlives this call, which waits for the end.
    let _ = unsafe {
        PlaySoundW(
            PCWSTR(data.as_ptr().cast()),
            None,
            SND_MEMORY | SND_NODEFAULT,
        )
    };
}

/// A mono WAV file of 48 kHz.
fn file(samples: &[f32]) -> Vec<u8> {
    const RATE: usize = 48_000;
    let size = samples.len() as u32 * 2;
    let mut out = Vec::with_capacity(44 + size as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + size).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    for half in [1_u16, 1] {
        out.extend_from_slice(&half.to_le_bytes());
    }
    out.extend_from_slice(&(RATE as u32).to_le_bytes());
    out.extend_from_slice(&(RATE as u32 * 2).to_le_bytes());
    for half in [2_u16, 16] {
        out.extend_from_slice(&half.to_le_bytes());
    }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    for sample in samples {
        let value = sample.clamp(-1.0, 1.0) * 32_767.0;
        out.extend_from_slice(&(value as i16).to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_valid_and_never_clip() {
        for kind in [Kind::Clip, Kind::Start, Kind::Stop, Kind::Error] {
            let data = wave(kind, 1.5);
            assert_eq!(&data[..4], b"RIFF");
            let peak = data[44..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|b| i16::from_le_bytes(*b).unsigned_abs())
                .max();
            assert!(
                (8_000..32_000).contains(&peak.unwrap()),
                "{kind:?} {peak:?}"
            );
        }
    }
}
