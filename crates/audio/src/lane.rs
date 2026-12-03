//! Puts captured audio on one shared timeline.
//!
//! Every device has its own clock, so 48000 samples never take exactly a second. Samples are placed
//! by their capture time instead: gaps become silence, and small drift is removed by stretching the
//! audio by at most 0.5%, which can't be heard.

use std::collections::VecDeque;

pub const RATE: i64 = 48_000;
/// Left and right.
pub type Sample = [f32; 2];

/// Larger errors are real gaps or restarts, not drift. 40 ms.
const JUMP: f64 = 1_920.0;
/// Smaller errors are left alone, 0.5 ms.
const TOLERANCE: f64 = 24.0;
/// Strongest stretch.
const MAX_STRETCH: f64 = 0.005;
/// How much unread audio is kept if nobody reads.
const MAX_KEPT: usize = RATE as usize * 5;

/// Converts a time in 100 ns units to a position on the timeline, in samples.
pub fn position(time: i64) -> i64 {
    (i128::from(time) * i128::from(RATE) / 10_000_000) as i64
}

#[derive(Default)]
pub struct Lane {
    samples: VecDeque<Sample>,
    /// Timeline position of `samples[0]`.
    start: i64,
    running: bool,
    /// Smoothed difference between where audio should be and where it is.
    error: f64,
    /// The last four input samples, for interpolation.
    recent: [Sample; 4],
    /// Where the next output sample lies between `recent[1]` and `recent[2]`.
    phase: f64,
    /// Loudest sample since the last `take_peak`.
    peak: f32,
}

impl Lane {
    fn end(&self) -> i64 {
        self.start + self.samples.len() as i64
    }

    /// Adds audio whose first sample was captured at `time`.
    pub fn push(&mut self, time: i64, mut input: &[Sample]) {
        for s in input {
            self.peak = self.peak.max(s[0].abs()).max(s[1].abs());
        }
        let wanted = position(time);
        let difference = (wanted - self.end()) as f64;
        if !self.running || difference > JUMP {
            if self.running && wanted - self.end() <= MAX_KEPT as i64 {
                self.samples.resize(
                    self.samples.len() + (wanted - self.end()) as usize,
                    [0.0; 2],
                );
            } else {
                self.samples.clear();
                self.start = wanted;
            }
            self.restart();
        } else if difference < -JUMP {
            // Overlaps what is already there, so only the new part is used.
            let skip = (-difference) as usize;
            let Some(rest) = input.get(skip..) else {
                return;
            };
            input = rest;
            self.restart();
        } else {
            self.error += (difference - self.error) * 0.02;
        }
        let stretch = if self.error.abs() < TOLERANCE {
            0.0
        } else {
            // Corrects the error within about two seconds.
            (self.error / (RATE as f64 * 2.0)).clamp(-MAX_STRETCH, MAX_STRETCH)
        };
        let step = 1.0 / (1.0 + stretch);
        for &sample in input {
            self.recent.rotate_left(1);
            self.recent[3] = sample;
            while self.phase < 1.0 {
                self.samples
                    .push_back(interpolate(&self.recent, self.phase));
                self.phase += step;
            }
            self.phase -= 1.0;
        }
        if self.samples.len() > MAX_KEPT {
            let extra = self.samples.len() - MAX_KEPT;
            self.samples.drain(..extra);
            self.start += extra as i64;
        }
    }

    fn restart(&mut self) {
        self.running = true;
        self.error = 0.0;
        self.phase = 0.0;
        self.recent = Default::default();
    }

    /// Adds `gain` times the audio from `from` on to `out`, and forgets everything before its end.
    /// Parts without audio add nothing, which is silence.
    pub fn add_to(&mut self, from: i64, gain: f32, out: &mut [Sample]) {
        let to = from + out.len() as i64;
        let first = self.start.max(from);
        for at in first..self.end().min(to) {
            let sample = self.samples[(at - self.start) as usize];
            let target = &mut out[(at - from) as usize];
            target[0] += sample[0] * gain;
            target[1] += sample[1] * gain;
        }
        let done = (to - self.start).clamp(0, self.samples.len() as i64);
        self.samples.drain(..done as usize);
        self.start += done;
    }

    pub fn take_peak(&mut self) -> f32 {
        std::mem::take(&mut self.peak)
    }
}

/// Cubic Hermite interpolation between the two middle samples.
fn interpolate(s: &[Sample; 4], t: f64) -> Sample {
    if t == 0.0 {
        return s[1];
    }
    let t = t as f32;
    std::array::from_fn(|c| {
        let (a, b, d, e) = (s[0][c], s[1][c], s[2][c], s[3][c]);
        let (slope_b, slope_d) = ((d - a) / 2.0, (e - b) / 2.0);
        let (t2, t3) = (t * t, t * t * t);
        b * (2.0 * t3 - 3.0 * t2 + 1.0)
            + slope_b * (t3 - 2.0 * t2 + t)
            + d * (3.0 * t2 - 2.0 * t3)
            + slope_d * (t3 - t2)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 10_000;

    fn read(lane: &mut Lane, from: i64, count: usize) -> Vec<f32> {
        let mut out = vec![[0.0; 2]; count];
        lane.add_to(from, 1.0, &mut out);
        out.iter().map(|s| s[0]).collect()
    }

    #[test]
    fn gaps_become_silence() {
        let mut lane = Lane::default();
        lane.push(0, &[[0.5; 2]; 480]);
        lane.push(1_000 * MS, &[[0.5; 2]; 480]);
        let heard = read(&mut lane, 0, 48_480);
        assert!(heard[10..480].iter().all(|s| *s == 0.5));
        assert!(heard[490..48_000].iter().all(|s| *s == 0.0));
        assert!(heard[48_010..].iter().all(|s| *s == 0.5));
    }

    #[test]
    fn reading_where_nothing_was_captured_is_silent() {
        let mut lane = Lane::default();
        assert!(read(&mut lane, 5, 100).iter().all(|s| *s == 0.0));
        lane.push(0, &[[1.0; 2]; 100]);
        assert!(read(&mut lane, 1_000, 100).iter().all(|s| *s == 0.0));
    }

    /// A clock that is wrong by `parts` per million must not move audio by more than a few ms.
    fn drift(parts: f64) -> f64 {
        let mut lane = Lane::default();
        let mut worst: f64 = 0.0;
        for block in 0..12_000_i64 {
            let time = (block as f64 * 100_000.0 * (1.0 + parts / 1e6)) as i64;
            lane.push(time, &[[0.1; 2]; 480]);
            worst = worst.max((lane.end() - 480 - position(time)).abs() as f64);
            let _ = lane.samples.len() > 4_800 && {
                let mut out = [[0.0; 2]; 1024];
                lane.add_to(lane.start, 1.0, &mut out);
                true
            };
        }
        worst / RATE as f64 * 1000.0
    }

    #[test]
    fn clock_drift_is_corrected() {
        for parts in [0.0, 500.0, -500.0] {
            let worst = drift(parts);
            assert!(worst < 5.0, "{parts} ppm: {worst} ms");
        }
    }

    #[test]
    fn overlapping_audio_is_not_repeated() {
        let mut lane = Lane::default();
        lane.push(0, &[[0.5; 2]; 9_600]);
        lane.push(100 * MS, &[[0.25; 2]; 9_600]);
        assert_eq!(lane.end(), 14_400);
    }

    #[test]
    fn a_stretched_tone_stays_smooth() {
        let mut lane = Lane {
            error: 480.0,
            running: true,
            ..Default::default()
        };
        let tone: Vec<Sample> = (0..4_800).map(|i| [(i as f32 * 0.05).sin(); 2]).collect();
        lane.push(0, &tone);
        assert_ne!(lane.end(), 4_800);
        let heard = read(&mut lane, 0, 4_700);
        assert!(heard.windows(2).all(|w| (w[0] - w[1]).abs() < 0.06));
    }
}
