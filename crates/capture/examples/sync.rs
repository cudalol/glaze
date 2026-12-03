//! Measures audio/video offset: once a second a small window gets brighter for 100 ms and a very
//! quiet beep starts at the same moment. Record the window together with this program's sound and
//! compare the two. Arguments: seconds (default 10), window title suffix.

use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, LPARAM, LRESULT, WPARAM},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                *,
            },
        },
        Media::Audio::*,
        System::{
            Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx},
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Interface, Result, w},
};

const SIZE: (u32, u32) = (320, 180);
const SECOND: i64 = 10_000_000;

extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: forwards the arguments Windows passed.
    unsafe { DefWindowProcW(window, message, w, l) }
}

fn now() -> i64 {
    let (mut count, mut frequency) = (0, 0);
    // SAFETY: both pointers are valid.
    unsafe {
        let _ = QueryPerformanceCounter(&mut count);
        let _ = QueryPerformanceFrequency(&mut frequency);
    }
    (i128::from(count) * i128::from(SECOND) / i128::from(frequency)) as i64
}

/// Plays a 1 kHz beep of 30 ms at `start` and every second after it, at about -40 dB.
fn beep(start: i64, length: Duration) -> Result<()> {
    // SAFETY: one thread uses every object, and buffers are only written within the size asked for.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let all: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = all.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        let format = WAVEFORMATEX {
            wFormatTag: 3,
            nChannels: 2,
            nSamplesPerSec: 48_000,
            nAvgBytesPerSec: 384_000,
            nBlockAlign: 8,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, &format, None)?;
        let size = client.GetBufferSize()?;
        let render: IAudioRenderClient = client.GetService()?;
        let clock: IAudioClock = client.GetService()?;
        let frequency = clock.GetFrequency()? as f64;
        client.Start()?;
        let (started, mut written) = (Instant::now(), 0_i64);
        while started.elapsed() < length {
            let free = size - client.GetCurrentPadding()?;
            if free > 0 {
                // When sample `written` is heard, according to the device.
                let (mut position, mut time) = (0_u64, 0_u64);
                clock.GetPosition(&mut position, Some(&mut time))?;
                let played = position as f64 / frequency * 48_000.0;
                let heard = if position == 0 {
                    i64::MIN / 4
                } else {
                    time as i64 + ((written as f64 - played) / 48_000.0 * SECOND as f64) as i64
                };
                let data = render.GetBuffer(free)?.cast::<[f32; 2]>();
                for i in 0..free as i64 {
                    let at = heard + i * SECOND / 48_000 - start;
                    let phase = at.rem_euclid(SECOND);
                    let on = at >= 0 && phase < 300_000;
                    let tone =
                        (phase as f64 / SECOND as f64 * 1000.0 * std::f64::consts::TAU).cos();
                    let value = if on { tone as f32 * 0.01 } else { 0.0 };
                    data.add(i as usize).write([value; 2]);
                }
                render.ReleaseBuffer(free, 0)?;
                written += i64::from(free);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        client.Stop()
    }
}

fn main() -> Result<()> {
    let seconds = std::env::args().nth(1).and_then(|s| s.parse().ok());
    let length = Duration::from_secs(seconds.unwrap_or(10));
    let start = now() + SECOND;
    let sound = std::thread::spawn(move || beep(start, length));
    // SAFETY: one thread creates and uses every object, and all pointers are live for the calls.
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            lpszClassName: w!("GlazeSync"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class.lpszClassName,
            w!("gbsync"),
            WS_POPUP,
            20,
            20,
            SIZE.0 as i32,
            SIZE.1 as i32,
            None,
            None,
            None,
            None,
        )?;
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        let (mut device, mut context) = (None, None);
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
        let device: ID3D11Device = device.expect("created");
        let context: ID3D11DeviceContext = context.expect("created");
        let factory: IDXGIFactory2 = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
        let chain = factory.CreateSwapChainForHwnd(
            &device,
            window,
            &DXGI_SWAP_CHAIN_DESC1 {
                Width: SIZE.0,
                Height: SIZE.1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            },
            None,
            None,
        )?;
        let started = Instant::now();
        while started.elapsed() < length {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            let target: ID3D11Texture2D = chain.GetBuffer(0)?;
            let mut view = None;
            device.CreateRenderTargetView(&target, None, Some(&mut view))?;
            let at = now() - start;
            let on = at >= 0 && at.rem_euclid(SECOND) < SECOND / 10;
            let level = if on { 0.4 } else { 0.1 };
            context.ClearRenderTargetView(&view.expect("created"), &[level, level, level, 1.0]);
            chain.Present(1, DXGI_PRESENT(0)).ok()?;
        }
    }
    sound.join().expect("the sound thread doesn't panic")
}
