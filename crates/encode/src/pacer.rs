//! Maps captured frames onto constant-rate output slots by capture time.

use std::collections::VecDeque;

const SECOND: i64 = 10_000_000;

/// What one output slot contains.
#[derive(Debug, PartialEq)]
pub enum Pick<T> {
    /// A new frame, and how many older frames from the same slot were left out.
    New { frame: T, skipped: u64 },
    /// Nothing new was captured; the previous frame has to be repeated.
    Repeat,
}

pub struct Pacer<T> {
    fps: i64,
    origin: i64,
    slot: i64,
    pending: VecDeque<(i64, T)>,
}

impl<T> Pacer<T> {
    /// `first` is the first frame's capture time. It lands mid-slot, which absorbs jitter.
    pub fn new(fps: u32, first: i64) -> Self {
        let fps = i64::from(fps);
        Self {
            fps,
            origin: first - SECOND / fps / 2,
            slot: 0,
            pending: VecDeque::new(),
        }
    }

    pub fn push(&mut self, time: i64, frame: T) {
        self.pending.push_back((time, frame));
    }

    /// Index of the slot `take` fills next; also its timestamp in frames.
    pub fn slot(&self) -> i64 {
        self.slot
    }

    /// When the current slot ends, in 100 ns units.
    pub fn slot_end(&self) -> i64 {
        self.origin + (self.slot + 1) * SECOND / self.fps
    }

    /// If more than `limit` slots behind `now`, jumps ahead and returns the number lost.
    pub fn catch_up(&mut self, now: i64, limit: i64) -> u64 {
        let behind = (now - self.slot_end()) * self.fps / SECOND;
        if behind <= limit {
            return 0;
        }
        self.slot += behind;
        behind as u64
    }

    /// Fills the current slot and moves to the next.
    pub fn take(&mut self) -> Pick<T> {
        let end = self.slot_end();
        self.slot += 1;
        let mut newest = None;
        let mut taken = 0;
        while self.pending.front().is_some_and(|(time, _)| *time < end) {
            newest = self.pending.pop_front();
            taken += 1;
        }
        match newest {
            Some((_, frame)) => Pick::New {
                frame,
                skipped: taken - 1,
            },
            None => Pick::Repeat,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(source_fps: i64, jitter: i64) -> (u64, u64, u64) {
        let mut pacer = Pacer::new(60, 0);
        for i in 0..source_fps {
            let wobble = if i % 2 == 0 { jitter } else { -jitter };
            pacer.push(i * SECOND / source_fps + if i == 0 { 0 } else { wobble }, i);
        }
        let (mut new, mut repeated, mut skipped) = (0, 0, 0);
        for _ in 0..60 {
            match pacer.take() {
                Pick::New { skipped: s, .. } => {
                    new += 1;
                    skipped += s;
                }
                Pick::Repeat => repeated += 1,
            }
        }
        (new, repeated, skipped)
    }

    #[test]
    fn matching_rate_survives_jitter() {
        assert_eq!(run(60, 0), (60, 0, 0));
        assert_eq!(run(60, 50_000), (60, 0, 0));
    }

    #[test]
    fn slower_source_repeats_and_faster_source_skips() {
        assert_eq!(run(48, 0), (48, 12, 0));
        let (new, repeated, skipped) = run(144, 0);
        assert_eq!((new, repeated), (60, 0));
        assert!(skipped > 80);
    }

    #[test]
    fn falling_behind_is_counted() {
        let mut pacer = Pacer::<()>::new(60, 0);
        assert_eq!(pacer.catch_up(pacer.slot_end() + SECOND / 30, 8), 0);
        assert_eq!(pacer.catch_up(pacer.slot_end() + SECOND, 8), 60);
        assert_eq!(pacer.slot(), 60);
    }
}
