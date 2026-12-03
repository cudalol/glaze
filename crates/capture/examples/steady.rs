//! A small window that draws a moving bar once per screen refresh, as a steady source for
//! measuring capture. Runs for the number of seconds given (default 10) and prints its own rate.
//! With `composed` as second argument, the window can't be given a hardware overlay plane.
//! Moves gently on purpose: nothing flashes.

use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::{HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dxgi::{
                Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                *,
            },
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Interface, Result, w},
};

const SIZE: (u32, u32) = (640, 360);

extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: forwards the arguments Windows passed.
    unsafe { DefWindowProcW(window, message, w, l) }
}

fn main() -> Result<()> {
    let seconds = std::env::args().nth(1).and_then(|s| s.parse().ok());
    let composed = std::env::args().nth(2).is_some_and(|a| a == "composed");
    // SAFETY: one thread creates and uses every object, and all pointers are live for the calls.
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            lpszClassName: w!("GlazeSteady"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let window = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            class.lpszClassName,
            w!("gbsteady"),
            WS_POPUP,
            60,
            400,
            SIZE.0 as i32,
            SIZE.1 as i32,
            None,
            None,
            None,
            None,
        )?;
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        // Above other windows without taking the focus, so the desktop really draws it.
        SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )?;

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
        let context: ID3D11DeviceContext1 = context.expect("created").cast()?;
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
                SwapEffect: if composed {
                    DXGI_SWAP_EFFECT_DISCARD
                } else {
                    DXGI_SWAP_EFFECT_FLIP_DISCARD
                },
                ..Default::default()
            },
            None,
            None,
        )?;

        let length = Duration::from_secs(seconds.unwrap_or(10));
        let (started, mut frames, mut longest) = (Instant::now(), 0_u32, Duration::ZERO);
        let mut last = started;
        while started.elapsed() < length {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
            let target: ID3D11Texture2D = chain.GetBuffer(0)?;
            let mut view = None;
            device.CreateRenderTargetView(&target, None, Some(&mut view))?;
            let view = view.expect("created");
            context.ClearRenderTargetView(&view, &[0.1, 0.1, 0.12, 1.0]);
            let x = (frames * 2 % (SIZE.0 - 40)) as i32;
            let bar = RECT {
                left: x,
                top: 100,
                right: x + 40,
                bottom: 260,
            };
            context.ClearView(&view, &[0.7, 0.68, 0.6, 1.0], Some(&[bar]));
            chain.Present(1, DXGI_PRESENT(0)).ok()?;
            frames += 1;
            if frames > 10 {
                longest = longest.max(last.elapsed());
            }
            last = Instant::now();
        }
        println!(
            "drew {:.1} frames per second, longest gap {:.1} ms",
            f64::from(frames) / started.elapsed().as_secs_f64(),
            longest.as_secs_f64() * 1000.0
        );
    }
    Ok(())
}
