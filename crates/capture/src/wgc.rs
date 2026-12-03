use crate::{Gpu, Source, cursor::Cursor, dxgi::Duplication, source::client_box};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{Receiver, sync_channel},
    },
    time::{Duration, Instant},
};
use windows::{
    Foundation::{Metadata::ApiInformation, TypedEventHandler},
    Graphics::{
        Capture::*,
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{HWND, POINT, RECT},
        Graphics::{
            Direct3D11::{D3D11_TEXTURE2D_DESC, ID3D11Texture2D},
            Dxgi::{IDXGIDevice, IDXGIOutputDuplication},
            Gdi::{ClientToScreen, GetMonitorInfoW, HMONITOR, MONITORINFO},
        },
        System::Com::CoIncrementMTAUsage,
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
        UI::WindowsAndMessaging::IsWindow,
    },
    core::{HSTRING, Interface, Result, factory},
};

const BUFFERS: i32 = 3;

/// One captured frame. Windows gets its buffer back when this is dropped.
pub struct Frame {
    pub texture: ID3D11Texture2D,
    /// Capture time in 100 ns QPC units.
    pub time: i64,
    /// The part to record; `None` means all of it.
    pub crop: Option<RECT>,
    pub(crate) _buffer: Buffer,
}

pub(crate) enum Buffer {
    Wgc(Direct3D11CaptureFrame),
    Dxgi(IDXGIOutputDuplication),
}

impl Drop for Buffer {
    fn drop(&mut self) {
        match self {
            Self::Wgc(frame) => {
                let _ = frame.Close();
            }
            Self::Dxgi(session) => {
                // SAFETY: called once per acquired frame; after a mode switch it only fails.
                let _ = unsafe { session.ReleaseFrame() };
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// WGC, and DXGI if a monitor can't be captured with it.
    Auto,
    Wgc,
    Dxgi,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub fps: u32,
    pub cursor: bool,
    pub method: Method,
}

/// A running capture of a monitor or window.
pub struct Capture {
    inner: Inner,
    /// Frames closer together than this are useless at the recording's rate, in 100 ns units.
    min_interval: i64,
    last: i64,
}

enum Inner {
    Wgc(WgcCapture),
    Dxgi(Duplication),
}

impl Capture {
    pub fn start(gpu: &Gpu, source: &Source, options: Options) -> Result<Self> {
        let wgc = || WgcCapture::start(gpu, source, options).map(Inner::Wgc);
        let inner = match (options.method, source) {
            (Method::Dxgi, Source::Monitor(m)) => Inner::Dxgi(Duplication::start(gpu, m)?),
            (Method::Auto, Source::Monitor(m)) => match wgc() {
                Ok(capture) => capture,
                Err(e) => {
                    tracing::warn!("WGC failed, using DXGI without a cursor: {e}");
                    Inner::Dxgi(Duplication::start(gpu, m)?)
                }
            },
            _ => wgc()?,
        };
        Ok(Self {
            inner,
            min_interval: 10_000_000 / i64::from(options.fps) / 2,
            last: 0,
        })
    }

    /// Waits up to `timeout`. `None` is normal: frames only come when the picture changes.
    pub fn next(&mut self, timeout: Duration) -> Result<Option<Frame>> {
        let frame = match &mut self.inner {
            Inner::Wgc(capture) => capture.next(timeout)?,
            Inner::Dxgi(capture) => capture.next(timeout)?,
        };
        // WGC does this itself from Windows build 26100 on. 1 ms of slack allows for jitter.
        let Some(frame) = frame else { return Ok(None) };
        if frame.time - self.last < self.min_interval - 10_000 {
            return Ok(None);
        }
        self.last = frame.time;
        Ok(Some(frame))
    }

    /// True once the captured window is gone.
    pub fn closed(&self) -> bool {
        let Inner::Wgc(capture) = &self.inner else {
            return false;
        };
        // The event didn't arrive for closed windows on Windows 11 build 26200, so ask as well.
        // SAFETY: any value is allowed here.
        capture.closed.load(Relaxed)
            || capture
                .window
                .is_some_and(|w| !unsafe { IsWindow(Some(w)) }.as_bool())
    }

    /// True if Windows draws its yellow border around the source.
    pub fn border_shown(&self) -> bool {
        matches!(&self.inner, Inner::Wgc(capture) if capture.border_shown)
    }

    pub fn method(&self) -> &'static str {
        match self.inner {
            Inner::Wgc(_) => "WGC",
            Inner::Dxgi(_) => "DXGI",
        }
    }
}

struct WgcCapture {
    device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    size: SizeInt32,
    arrived: Receiver<()>,
    border_shown: bool,
    closed: Arc<AtomicBool>,
    /// The `Closed` event is only delivered while this exists.
    _item: GraphicsCaptureItem,
    /// Set for windows, whose title bar and borders are cropped off.
    window: Option<HWND>,
    monitor: Option<HMONITOR>,
    cursor: Option<Cursor>,
    /// True while we draw the cursor instead of Windows.
    ours: bool,
    checked: Instant,
}

// SAFETY: the window handle and monitor handles are identifiers, and the WinRT objects are agile.
unsafe impl Send for WgcCapture {}

fn session_has(property: &str) -> bool {
    ApiInformation::IsPropertyPresent(
        &HSTRING::from("Windows.Graphics.Capture.GraphicsCaptureSession"),
        &HSTRING::from(property),
    )
    .unwrap_or(false)
}

/// Starts the multithreaded COM apartment once, for every thread, until the process ends.
///
/// If a capture thread owned it, Windows would tear it down with that thread. The `windows` crate
/// caches activation factories, so the next capture would then use freed memory and crash.
fn keep_com_alive() -> Result<()> {
    static STARTED: OnceLock<Result<()>> = OnceLock::new();
    STARTED
        // SAFETY: no preconditions. The returned cookie is dropped on purpose: it is never released.
        .get_or_init(|| unsafe { CoIncrementMTAUsage() }.map(|_| ()))
        .clone()
}

impl WgcCapture {
    fn start(gpu: &Gpu, source: &Source, options: Options) -> Result<Self> {
        keep_com_alive()?;
        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
        let window = match source {
            Source::Monitor(_) => None,
            Source::Window(w) => Some(w.hwnd()),
        };
        // SAFETY: Windows rejects a stale monitor or window handle with an error.
        let item: GraphicsCaptureItem = unsafe {
            match source {
                Source::Monitor(m) => interop.CreateForMonitor(m.handle)?,
                Source::Window(w) => interop.CreateForWindow(w.hwnd())?,
            }
        };
        let closed = Arc::new(AtomicBool::new(false));
        let flag = closed.clone();
        item.Closed(&TypedEventHandler::new(move |_, _| {
            flag.store(true, Relaxed);
            Ok(())
        }))?;
        // SAFETY: the DXGI device belongs to a live D3D11 device.
        let device: IDirect3DDevice = unsafe {
            CreateDirect3D11DeviceFromDXGIDevice(&gpu.device.cast::<IDXGIDevice>()?)?.cast()?
        };
        let size = item.Size()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            BUFFERS,
            size,
        )?;
        let (signal, arrived) = sync_channel(1);
        pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            // A full channel already means "frames are waiting".
            let _ = signal.try_send(());
            Ok(())
        }))?;

        let session = pool.CreateCaptureSession(&item)?;
        if session_has("MinUpdateInterval") {
            session.SetMinUpdateInterval(windows::Foundation::TimeSpan {
                duration: 10_000_000 / i64::from(options.fps) / 2,
            })?;
        }
        let can_hide = session_has("IsCursorCaptureEnabled");
        let ours = options.cursor && can_hide && Cursor::ours();
        tracing::info!(ours, "who draws the cursor");
        if !options.cursor || ours {
            if can_hide {
                session.SetIsCursorCaptureEnabled(false)?;
            } else {
                tracing::warn!("this Windows version can't hide the cursor");
            }
        }
        let border_shown = !(session_has("IsBorderRequired")
            && GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless)
                .and_then(|request| request.join())
                .is_ok()
            && session.SetIsBorderRequired(false).is_ok());
        session.StartCapture()?;
        Ok(Self {
            device,
            pool,
            session,
            size,
            arrived,
            border_shown,
            closed,
            _item: item,
            window,
            monitor: match source {
                Source::Monitor(m) => Some(m.handle),
                Source::Window(_) => None,
            },
            cursor: (options.cursor && can_hide).then(|| Cursor::new(gpu)),
            ours,
            checked: Instant::now(),
        })
    }

    /// Where the top left of what `crop` belongs to is on the screen.
    fn corner(&self, crop: Option<RECT>) -> Option<POINT> {
        let mut at = POINT::default();
        // SAFETY: every pointer is live and sized; Windows rejects stale handles.
        unsafe {
            if let Some(monitor) = self.monitor {
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                GetMonitorInfoW(monitor, &mut info).ok().ok()?;
                (at.x, at.y) = (info.rcMonitor.left, info.rcMonitor.top);
            } else {
                ClientToScreen(self.window?, &mut at).ok().ok()?;
                let crop = crop?;
                (at.x, at.y) = (at.x - crop.left, at.y - crop.top);
            }
        }
        Some(at)
    }

    /// Hands the cursor over when a fullscreen program comes to the front or leaves it.
    fn watch_cursor(&mut self) {
        if self.cursor.is_none() || self.checked.elapsed() < Duration::from_millis(200) {
            return;
        }
        self.checked = Instant::now();
        let ours = Cursor::ours();
        if ours != self.ours && self.session.SetIsCursorCaptureEnabled(!ours).is_ok() {
            tracing::info!(ours, "cursor handed over");
            self.ours = ours;
        }
    }

    /// Waits up to `timeout`. `None` is normal: WGC only sends frames when the screen changes.
    fn next(&mut self, timeout: Duration) -> Result<Option<Frame>> {
        self.watch_cursor();
        // An empty pool is reported as an error with a success code.
        let raw = match self.pool.TryGetNextFrame() {
            Ok(frame) => frame,
            Err(e) if e.code().is_err() => return Err(e),
            Err(_) => {
                if self.arrived.recv_timeout(timeout).is_err() {
                    return Ok(None);
                }
                match self.pool.TryGetNextFrame() {
                    Ok(frame) => frame,
                    Err(e) if e.code().is_err() => return Err(e),
                    Err(_) => return Ok(None),
                }
            }
        };
        let access: IDirect3DDxgiInterfaceAccess = raw.Surface()?.cast()?;
        // SAFETY: WGC surfaces are always backed by an ID3D11Texture2D.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
        let content = raw.ContentSize()?;
        // Dropping the buffer on an early return hands it back to Windows.
        let (time, buffer) = (raw.SystemRelativeTime()?.duration, Buffer::Wgc(raw));
        let mut crop = None;
        let mut usable = true;
        if let Some(window) = self.window {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            // SAFETY: desc is a valid out-pointer.
            unsafe { texture.GetDesc(&mut desc) };
            crop = client_box(
                window,
                desc.Width.min(content.Width.max(0) as u32),
                desc.Height.min(content.Height.max(0) as u32),
            );
            usable = crop.is_some();
        }
        let mut texture = texture;
        if self.ours
            && usable
            && let Some(corner) = self.corner(crop)
            && let Some(cursor) = &mut self.cursor
        {
            match cursor.draw(&texture, corner) {
                Ok(Some(with)) => texture = with,
                Ok(None) => {}
                // Better without it than no recording.
                Err(e) => {
                    tracing::warn!("the cursor can't be drawn: {e}");
                    self.ours = false;
                    self.cursor = None;
                }
            }
        }
        let frame = usable.then_some(Frame {
            texture,
            time,
            crop,
            _buffer: buffer,
        });
        if content != self.size && content.Width > 0 && content.Height > 0 {
            self.size = content;
            self.pool.Recreate(
                &self.device,
                DirectXPixelFormat::B8G8R8A8UIntNormalized,
                BUFFERS,
                content,
            )?;
        }
        Ok(frame)
    }
}

impl Drop for WgcCapture {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
