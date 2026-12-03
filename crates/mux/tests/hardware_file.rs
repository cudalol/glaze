//! Encodes GPU frames with each GPU's hardware encoder, writes a file and checks it with ffprobe.

use glaze_capture::{Gpu, monitors};
use glaze_encode::{
    AUDIO_BLOCK, AudioEncoder, Backend, Codec, Container, EncoderConfig, RateControl, StreamInfo,
    VideoEncoder, frames_to_samples, try_encoder,
};
use std::{path::Path, process::Command, sync::Arc};

const FRAMES: i64 = 90;

#[test]
fn file_has_every_frame() {
    let monitors = monitors().unwrap();
    for backend in [
        Backend::QuickSync,
        Backend::Nvenc,
        Backend::Amf,
        Backend::Software,
    ] {
        let gpu = monitors
            .iter()
            .map(|m| Gpu::for_monitor(m).unwrap())
            .find(|g| {
                backend == Backend::Software
                    || Backend::for_device(&g.device).unwrap() == Some(backend)
            });
        match gpu {
            Some(gpu) => check(backend, &gpu),
            None => eprintln!("SKIPPED: no monitor is on a GPU with {}", backend.label()),
        }
    }
}

fn check(backend: Backend, gpu: &Gpu) {
    for (codec, name, container, extension) in [
        (Codec::H264, "h264", Container::Mp4, "mp4"),
        (Codec::Hevc, "hevc", Container::Mp4, "mp4"),
        (Codec::H264, "h264", Container::Mkv, "mkv"),
        (Codec::Hevc, "hevc", Container::Mov, "mov"),
        (Codec::Av1, "av1", Container::Mp4, "mp4"),
        (Codec::Av1, "av1", Container::Mkv, "mkv"),
    ] {
        for rate_control in [RateControl::Vbr, RateControl::Cbr, RateControl::Quality(23)] {
            let config = EncoderConfig {
                codec,
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate: 8_000_000,
                rate_control,
            };
            let path = std::env::temp_dir().join(format!(
                "glaze-{}-{backend:?}-{name}.{extension}",
                std::process::id()
            ));
            // Older GPUs have no AV1 encoder.
            if codec == Codec::Av1
                && backend != Backend::Software
                && let Err(e) = try_encoder(backend, &gpu.device, &config)
            {
                eprintln!("SKIPPED: AV1 with {}: {e}", backend.label());
                continue;
            }
            let (mut encoder, pool) = VideoEncoder::open(backend, &gpu.device, &config).unwrap();
            let (packets, writer) = glaze_mux::spawn(
                &path,
                Arc::new(vec![StreamInfo::of(&encoder).unwrap()]),
                container,
            )
            .unwrap();
            // Blank frames are enough: this checks counts, timing and the container.
            for pts in 0..FRAMES {
                let frame = pool.get().unwrap();
                encoder.send(&frame, pts).unwrap();
                while let Some(packet) = encoder.receive().unwrap() {
                    packets.send(packet).unwrap();
                }
            }
            encoder.finish().unwrap();
            while let Some(packet) = encoder.receive().unwrap() {
                packets.send(packet).unwrap();
            }
            drop(packets);
            assert_eq!(writer.join().unwrap().unwrap().packets, FRAMES as u64);

            let probe = Path::new(env!("FFMPEG_DIR")).join("bin/ffprobe.exe");
            let output = Command::new(probe)
                .args(["-v", "error", "-count_frames", "-show_entries"])
                .arg("stream=codec_name,width,height,avg_frame_rate,nb_read_frames")
                .args(["-of", "csv=p=0"])
                .arg(&path)
                .output()
                .unwrap();
            std::fs::remove_file(&path).unwrap();
            assert!(output.stderr.is_empty(), "{output:?}");
            assert_eq!(
                String::from_utf8_lossy(&output.stdout).trim(),
                format!("{name},1920,1080,60/1,{FRAMES}"),
                "{backend:?} {codec:?} {rate_control:?} {container:?}"
            );
        }
    }
}

/// Software encoding works everywhere, so this needs no particular GPU.
#[test]
fn audio_tracks_start_with_the_video() {
    let monitors = monitors().unwrap();
    let Some(monitor) = monitors.first() else {
        eprintln!("SKIPPED: no monitor is attached to the desktop");
        return;
    };
    let gpu = Gpu::for_monitor(monitor).unwrap();
    let config = EncoderConfig {
        codec: Codec::H264,
        width: 640,
        height: 360,
        fps: 60,
        bitrate: 2_000_000,
        rate_control: RateControl::Vbr,
    };
    for (container, extension) in [
        (Container::Mp4, "mp4"),
        (Container::Mkv, "mkv"),
        (Container::Mov, "mov"),
    ] {
        let (mut video, pool) =
            VideoEncoder::open(Backend::Software, &gpu.device, &config).unwrap();
        let mut audio = [1, 2].map(|track| AudioEncoder::open(192_000, track).unwrap());
        let streams = vec![
            StreamInfo::of(&video).unwrap(),
            StreamInfo::audio(&audio[0], "Mix").unwrap(),
            StreamInfo::audio(&audio[1], "Game").unwrap(),
        ];
        let path =
            std::env::temp_dir().join(format!("glaze-{}-audio.{extension}", std::process::id()));
        let (packets, writer) = glaze_mux::spawn(&path, Arc::new(streams), container).unwrap();
        let frame = pool.get().unwrap();
        // The file starts at frame 60, in the middle of the sound, like a clip does.
        let mut all = Vec::new();
        for pts in 60..180 {
            video.send(&frame, pts).unwrap();
            while let Some(packet) = video.receive().unwrap() {
                all.push(packet);
            }
        }
        video.finish().unwrap();
        while let Some(packet) = video.receive().unwrap() {
            all.push(packet);
        }
        for encoder in &mut audio {
            for block in 0..141 {
                let pts = block * AUDIO_BLOCK as i64;
                let tone: Vec<[f32; 2]> = (0..AUDIO_BLOCK as i64)
                    .map(|i| [((pts + i) as f32 * 0.06).sin() * 0.2; 2])
                    .collect();
                encoder.send(&tone, pts).unwrap();
                while let Some(packet) = encoder.receive().unwrap() {
                    all.push(packet);
                }
            }
        }
        all.sort_by_key(|p| match p.track() {
            0 => frames_to_samples(p.pts(), 60),
            _ => p.pts(),
        });
        for packet in all {
            packets.send(packet).unwrap();
        }
        drop(packets);
        writer.join().unwrap().unwrap();
        let probe = Path::new(env!("FFMPEG_DIR")).join("bin/ffprobe.exe");
        let output = Command::new(probe)
            .args(["-v", "error", "-show_entries"])
            .arg("stream=codec_type,start_time:packet=stream_index,pts_time")
            .args(["-of", "csv=p=0"])
            .arg(&path)
            .output()
            .unwrap();
        std::fs::remove_file(&path).unwrap();
        assert!(output.stderr.is_empty(), "{output:?}");
        let text = String::from_utf8_lossy(&output.stdout);
        for track in ["1", "2"] {
            let first: f64 = text
                .lines()
                .filter_map(|l| l.split_once(','))
                .find(|(index, _)| *index == track)
                .and_then(|(_, time)| time.trim_end_matches(',').parse().ok())
                .unwrap();
            // At most one AAC block of silence, never a shift.
            let expected = (48_000_f64 / 1024.0).ceil() * 1024.0 / 48_000.0 - 1.0;
            assert!(
                (first - expected).abs() < 0.002,
                "{extension} {first}: {text}"
            );
        }
    }
}
