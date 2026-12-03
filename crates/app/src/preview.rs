//! A small live picture of the source for the window.
//!
//! It has its own capture, so nothing here can hold up a recording.

use anyhow::{Context, Result};
use glaze_capture::{Capture, Converter, Gpu, Method, Options, Source};
use std::{
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use windows::Win32::Graphics::{
    Direct3D11::*,
    Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC},
};

pub const WIDTH: u32 = 960;
pub const HEIGHT: u32 = 540;

pub struct Preview {
    frame: Arc<Mutex<Option<Vec<u8>>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Preview {
    /// A preview without a capture, for pictures of the window.
    pub fn still() -> Self {
        Self {
            frame: Arc::default(),
            stop: Arc::default(),
            thread: None,
        }
    }

    pub fn start(source: Source, fps: u32) -> Self {
        let (frame, stop) = (Arc::default(), Arc::new(AtomicBool::new(false)));
        let (to, flag) = (Arc::clone(&frame), stop.clone());
        let thread = thread::spawn(move || {
            if let Err(e) = run(&source, fps, &to, &flag) {
                tracing::warn!("no live preview: {e:#}");
            }
        });
        Self {
            frame,
            stop,
            thread: Some(thread),
        }
    }

    /// The newest picture, `WIDTH` x `HEIGHT` in BGRA, once.
    pub fn take(&self) -> Option<Vec<u8>> {
        self.frame
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    pub fn ended(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(source: &Source, fps: u32, to: &Mutex<Option<Vec<u8>>>, stop: &AtomicBool) -> Result<()> {
    let monitor = source.monitor()?.context("no monitor found")?;
    let gpu = Gpu::for_monitor(&monitor)?;
    let options = Options {
        fps,
        cursor: true,
        method: Method::Auto,
    };
    let mut capture = Capture::start(&gpu, source, options)?;
    let mut converter = Converter::new(&gpu, WIDTH, HEIGHT, fps)?;
    let texture = |staging: bool| -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: WIDTH,
            Height: HEIGHT,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: if staging {
                D3D11_USAGE_STAGING
            } else {
                D3D11_USAGE_DEFAULT
            },
            BindFlags: if staging {
                0
            } else {
                D3D11_BIND_RENDER_TARGET.0 as u32
            },
            CPUAccessFlags: if staging {
                D3D11_CPU_ACCESS_READ.0 as u32
            } else {
                0
            },
            ..Default::default()
        };
        let mut texture = None;
        // SAFETY: the descriptor and out-pointer outlive the call.
        unsafe {
            gpu.device
                .CreateTexture2D(&desc, None, Some(&mut texture))?
        };
        texture.context("no preview texture")
    };
    let (small, copy) = (texture(false)?, texture(true)?);
    // SAFETY: the device is alive.
    let context = unsafe { gpu.device.GetImmediateContext()? };
    while !stop.load(Relaxed) && !capture.closed() {
        let Some(frame) = capture.next(Duration::from_millis(100))? else {
            continue;
        };
        converter.convert(&frame.texture, frame.crop, &small)?;
        drop(frame);
        let mut pixels = vec![255_u8; (WIDTH * HEIGHT * 4) as usize];
        // SAFETY: an NV12 texture has HEIGHT rows of light and HEIGHT / 2 rows of colour, and
        // RowPitch is at least WIDTH.
        unsafe {
            context.CopyResource(&copy, &small);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let pitch = mapped.RowPitch as usize;
            let size = pitch * HEIGHT as usize * 3 / 2;
            let data = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), size);
            to_bgra(data, pitch, &mut pixels);
            context.Unmap(&copy, 0);
        }
        *to.lock().unwrap_or_else(PoisonError::into_inner) = Some(pixels);
        thread::sleep(Duration::from_millis(1000 / u64::from(fps.max(1))));
    }
    Ok(())
}

/// BT.709, limited range.
fn to_bgra(data: &[u8], pitch: usize, out: &mut [u8]) {
    let (w, h) = (WIDTH as usize, HEIGHT as usize);
    for (y, row) in out.chunks_exact_mut(w * 4).enumerate() {
        let light = &data[y * pitch..][..w];
        let color = &data[(h + y / 2) * pitch..][..w];
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let l = (i32::from(light[x]) - 16) * 298;
            let u = i32::from(color[x & !1]) - 128;
            let v = i32::from(color[x | 1]) - 128;
            let part = |sum: i32| ((sum + 128) >> 8).clamp(0, 255) as u8;
            pixel[0] = part(l + 541 * u);
            pixel[1] = part(l - 55 * u - 136 * v);
            pixel[2] = part(l + 459 * v);
        }
    }
}
