//! Finds out what an encoder can really do, by trying it.

use crate::{Backend, EncoderConfig, Error, HwFrame, Result, VideoEncoder};
use ffmpeg_sys_next as ff;
use std::time::{Duration, Instant};
use windows::Win32::Graphics::Direct3D11::ID3D11Device;

/// FFmpeg prints the reason whenever an encoder refuses something, which is expected here.
struct Quiet(i32);

impl Quiet {
    fn new() -> Self {
        crate::limit_log();
        // SAFETY: both calls only access an atomic.
        unsafe {
            let before = ff::av_log_get_level();
            ff::av_log_set_level(ff::AV_LOG_QUIET);
            Self(before)
        }
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        // SAFETY: as above.
        unsafe { ff::av_log_set_level(self.0) };
    }
}

/// Opens the encoder and encodes one frame. Some drivers only refuse at the first frame.
pub fn try_encoder(backend: Backend, device: &ID3D11Device, config: &EncoderConfig) -> Result<()> {
    let _quiet = Quiet::new();
    let (mut encoder, pool) = VideoEncoder::open(backend, device, config)?;
    let frame = pool.get()?;
    encoder.send(&frame, 0)?;
    encoder.finish()?;
    encoder
        .receive()?
        .map(|_| ())
        .ok_or_else(|| Error::new("encode a test frame", ff::AVERROR_EXTERNAL))
}

/// Frames per second when encoding a moving test pattern as fast as possible for about `length`.
pub fn throughput(
    backend: Backend,
    device: &ID3D11Device,
    config: &EncoderConfig,
    length: Duration,
) -> Result<f64> {
    let _quiet = Quiet::new();
    let (mut encoder, pool) = VideoEncoder::open(backend, device, config)?;
    let frames = (0..8)
        .map(|n| {
            let frame = pool.get()?;
            paint(device, &frame, n)?;
            Ok(frame)
        })
        .collect::<Result<Vec<_>>>()?;
    let mut encode = |pts: i64| -> Result<()> {
        encoder.send(&frames[pts as usize % frames.len()], pts)?;
        while encoder.receive()?.is_some() {}
        Ok(())
    };
    // Starting up is slower than running, so the first frames don't count.
    for pts in 0..16 {
        encode(pts)?;
    }
    let started = Instant::now();
    let mut pts = 16;
    while started.elapsed() < length {
        encode(pts)?;
        pts += 1;
    }
    Ok((pts - 16) as f64 / started.elapsed().as_secs_f64())
}

/// Fills an NV12 texture with diagonal stripes and some grain that move with `n`.
fn paint(device: &ID3D11Device, frame: &HwFrame, n: u32) -> Result<()> {
    let failed = || Error::new("fill a test frame", ff::AVERROR_EXTERNAL);
    let texture = frame.texture().ok_or_else(failed)?;
    let mut desc = Default::default();
    // SAFETY: desc is a valid out-pointer.
    unsafe { texture.GetDesc(&mut desc) };
    let mut data = vec![128_u8; (desc.Width * desc.Height * 3 / 2) as usize];
    let luma = data.chunks_exact_mut(desc.Width as usize);
    for (y, row) in (0..desc.Height).zip(luma) {
        for (x, pixel) in (0..desc.Width).zip(row) {
            let stripes = (x + y + n * 6) / 4 % 128;
            let grain = (x.wrapping_mul(374_761_393) ^ (y + n).wrapping_mul(668_265_263)) >> 28;
            *pixel = (48 + stripes + grain) as u8;
        }
    }
    // SAFETY: an NV12 texture is Width bytes per row and Height * 3 / 2 rows, which is exactly
    // the size of `data`. The device is multithread-protected.
    unsafe {
        let context = device.GetImmediateContext().map_err(|_| failed())?;
        context.UpdateSubresource(texture, 0, None, data.as_ptr().cast(), desc.Width, 0);
    }
    Ok(())
}
