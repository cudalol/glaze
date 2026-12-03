//! The last N seconds of encoded video in memory, and saving them without re-encoding.
//!
//! Eviction follows `replay_buffer_purge` in OBS Studio's `plugins/obs-ffmpeg/obs-ffmpeg-mux.c`
//! (GPL-2.0-or-later): whole keyframe groups are dropped, so the buffer always starts on one.

use glaze_encode::{Container, FileWriter, Packet, Result, Streams};
use std::{collections::VecDeque, path::Path};

struct Entry<T> {
    item: T,
    pts: i64,
    size: usize,
    key: bool,
}

/// Packets in encoding order. `T` is the packet; timestamps are in frames.
pub struct Ring<T> {
    entries: VecDeque<Entry<T>>,
    frames: i64,
    max_bytes: usize,
    bytes: usize,
}

impl<T> Ring<T> {
    pub fn new(seconds: u32, fps: u32, max_bytes: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            frames: i64::from(seconds) * i64::from(fps),
            max_bytes,
            bytes: 0,
        }
    }

    pub fn push(&mut self, item: T, pts: i64, size: usize, key: bool) {
        if self.entries.is_empty() && !key {
            return; // nothing before the first keyframe can be decoded
        }
        self.bytes += size;
        self.entries.push_back(Entry {
            item,
            pts,
            size,
            key,
        });
        // Drop the oldest group while the rest still covers the full length, or memory is over
        // the limit. The newest group always stays.
        while let Some(next) = self.entries.iter().skip(1).position(|e| e.key) {
            let next = next + 1;
            if pts + 1 - self.entries[next].pts < self.frames && self.bytes <= self.max_bytes {
                break;
            }
            for dropped in self.entries.drain(..next) {
                self.bytes -= dropped.size;
            }
        }
    }

    /// Bytes of each keyframe group, oldest first; a group is one second.
    pub fn group_sizes(&self) -> Vec<u32> {
        let mut sizes = Vec::new();
        for entry in &self.entries {
            if entry.key {
                sizes.push(0);
            }
            if let Some(last) = sizes.last_mut() {
                *last += entry.size as u32;
            }
        }
        sizes
    }

    /// Timestamp of the oldest packet.
    pub fn first(&self) -> Option<i64> {
        self.entries.front().map(|e| e.pts)
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// How many frames the buffer spans.
    pub fn span(&self) -> i64 {
        match (self.entries.front(), self.entries.back()) {
            (Some(first), Some(last)) => last.pts + 1 - first.pts,
            _ => 0,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.entries.iter().map(|e| &e.item)
    }
}

/// Writes a clip from packets in the order of their times. It only gets its real name once it is complete.
pub fn save(
    path: &Path,
    packets: Vec<Packet>,
    streams: Streams,
    container: Container,
) -> std::result::Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut partial = path.as_os_str().to_owned();
    partial.push(".part");
    let partial = Path::new(&partial);
    let write = || -> Result<()> {
        let mut writer = FileWriter::create(partial, streams, container)?;
        for packet in packets {
            writer.write(packet)?;
        }
        writer.finish()
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(partial);
        return Err(e.into());
    }
    std::fs::rename(partial, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 10 FPS with a keyframe every second; each packet is 100 bytes.
    fn fill(ring: &mut Ring<i64>, frames: i64) {
        for pts in 0..frames {
            ring.push(pts, pts, 100, pts % 10 == 0);
        }
    }

    #[test]
    fn keeps_at_least_the_length_and_starts_on_a_keyframe() {
        for frames in 150..200 {
            let mut ring = Ring::new(15, 10, usize::MAX);
            fill(&mut ring, frames);
            assert_eq!(ring.iter().next().unwrap() % 10, 0);
            assert!((150..160).contains(&ring.span()), "{}", ring.span());
            assert_eq!(ring.bytes() as i64, ring.span() * 100);
        }
    }

    #[test]
    fn memory_limit_wins_but_keeps_the_newest_group() {
        let mut ring = Ring::new(15, 10, 3_000);
        fill(&mut ring, 100);
        assert!(ring.bytes() <= 3_000 && ring.span() >= 20);
        let mut tiny = Ring::new(15, 10, 1);
        fill(&mut tiny, 25);
        assert_eq!(
            tiny.iter().copied().collect::<Vec<_>>(),
            [20, 21, 22, 23, 24]
        );
    }

    #[test]
    fn ignores_packets_before_the_first_keyframe() {
        let mut ring = Ring::new(15, 10, usize::MAX);
        ring.push(1, 1, 100, false);
        assert_eq!((ring.span(), ring.bytes()), (0, 0));
    }
}
