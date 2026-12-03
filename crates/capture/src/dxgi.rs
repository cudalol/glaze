//! Monitor capture through DXGI Desktop Duplication, the alternative to WGC.
//!
//! Follows OBS Studio's `libobs-d3d11/d3d11-duplicator.cpp` (GPL-2.0-or-later). The mouse cursor is
//! a separate image here and is not drawn, so it is missing from these recordings.

use crate::{Frame, Gpu, Monitor, timing::ticks_to_100ns, wgc::Buffer};
use std::{
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_ACCESSDENIED, E_FAIL},
        Graphics::{
            Direct3D11::{ID3D11Device, ID3D11Texture2D},
            Dxgi::{
                Common::{
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_MODE_ROTATION_IDENTITY,
                    DXGI_MODE_ROTATION_UNSPECIFIED,
                },
                DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
                IDXGIOutput1, IDXGIOutput5, IDXGIOutputDuplication,
            },
        },
    },
    core::{Error, Interface, Result},
};

pub struct Duplication {
    device: ID3D11Device,
    output: IDXGIOutput1,
    /// `None` while Windows denies access, for example on the lock screen.
    session: Option<IDXGIOutputDuplication>,
}

impl Duplication {
    pub fn start(gpu: &Gpu, monitor: &Monitor) -> Result<Self> {
        let output: IDXGIOutput1 = monitor.output.cast()?;
        // SAFETY: the output is a live COM object.
        let rotation = unsafe { output.GetDesc()? }.Rotation;
        if rotation != DXGI_MODE_ROTATION_IDENTITY && rotation != DXGI_MODE_ROTATION_UNSPECIFIED {
            return Err(Error::new(
                E_FAIL,
                "DXGI capture doesn't support rotated monitors; set source.method to wgc",
            ));
        }
        let mut this = Self {
            device: gpu.device.clone(),
            output,
            session: None,
        };
        this.session = Some(this.open()?);
        Ok(this)
    }

    fn open(&self) -> Result<IDXGIOutputDuplication> {
        // Prefer the newer call like OBS, limited to BGRA so Windows converts HDR and 10-bit
        // desktops. It needs a per-monitor DPI aware process, which the app sets up.
        // SAFETY: output and device are live and on the same adapter.
        let session = unsafe {
            match self.output.cast::<IDXGIOutput5>() {
                Ok(output) => {
                    output.DuplicateOutput1(&self.device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM])?
                }
                Err(_) => self.output.DuplicateOutput(&self.device)?,
            }
        };
        // SAFETY: plain getter on a live object.
        let format = unsafe { session.GetDesc() }.ModeDesc.Format;
        if format != DXGI_FORMAT_B8G8R8A8_UNORM {
            tracing::info!(
                ?format,
                "desktop format differs from the delivered BGRA images"
            );
        }
        Ok(session)
    }

    /// Waits up to `timeout`. `None` is normal: frames only come when the screen changes.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<Frame>> {
        let until = Instant::now() + timeout;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let Some(session) = &self.session else {
                // Mode switches and the lock screen end a session; keep trying to reopen it.
                match self.open() {
                    Ok(session) => self.session = Some(session),
                    Err(e) if e.code() == E_ACCESSDENIED || e.code() == DXGI_ERROR_ACCESS_LOST => {
                        thread::sleep(left.min(Duration::from_millis(50)));
                    }
                    Err(e) => return Err(e),
                }
                if left.is_zero() {
                    return Ok(None);
                }
                continue;
            };
            let (mut info, mut resource) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
            // SAFETY: both out-pointers are live, and the previous frame was released when its
            // `Frame` was dropped.
            let result = unsafe {
                session.AcquireNextFrame(left.as_millis() as u32, &mut info, &mut resource)
            };
            match result {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(None),
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    tracing::info!("desktop duplication was interrupted, reopening it");
                    self.session = None;
                    continue;
                }
                Err(e) => return Err(e),
            }
            let buffer = Buffer::Dxgi(session.clone());
            // Zero means only the mouse moved. Dropping the buffer releases the frame.
            if info.LastPresentTime == 0 {
                drop(buffer);
                if left.is_zero() {
                    return Ok(None);
                }
                continue;
            }
            let texture: ID3D11Texture2D = resource.ok_or_else(Error::empty)?.cast()?;
            return Ok(Some(Frame {
                texture,
                time: ticks_to_100ns(info.LastPresentTime),
                crop: None,
                _buffer: buffer,
            }));
        }
    }
}
