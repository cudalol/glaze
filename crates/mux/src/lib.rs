//! Recording output on its own thread, so a slow disk never blocks capture directly.

use glaze_encode::{Container, FileWriter, Packet, Result, Streams};
use std::{
    path::Path,
    sync::mpsc::{SyncSender, sync_channel},
    thread::{self, JoinHandle},
};

/// More than two seconds at 240 FPS with six audio tracks.
const QUEUE: usize = 1024;

#[derive(Clone, Copy, Debug, Default)]
pub struct Written {
    pub packets: u64,
    pub bytes: u64,
}

/// Starts the writer. Drop the sender to finish the file, then join the thread.
/// If writing fails the thread ends and sends start to fail; the join returns the reason.
pub fn spawn(
    path: &Path,
    streams: Streams,
    container: Container,
) -> Result<(SyncSender<Packet>, JoinHandle<Result<Written>>)> {
    let mut writer = FileWriter::create(path, streams, container)?;
    let (sender, packets) = sync_channel::<Packet>(QUEUE);
    let thread = thread::spawn(move || {
        let mut written = Written::default();
        for packet in packets {
            let size = packet.size() as u64;
            writer.write(packet)?;
            written.packets += 1;
            written.bytes += size;
        }
        writer.finish()?;
        Ok(written)
    });
    Ok((sender, thread))
}
