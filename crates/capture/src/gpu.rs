use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{
                Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, CreateDXGIFactory1,
                IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIOutput, IDXGIOutput6,
            },
            Gdi::HMONITOR,
        },
    },
    core::{Error, Interface, Result},
};

/// A display attached to the desktop, with the adapter that drives it.
#[derive(Clone)]
pub struct Monitor {
    pub name: String,
    pub adapter_name: String,
    pub width: u32,
    pub height: u32,
    /// Windows sends HDR; recordings are converted to SDR by Windows.
    pub hdr: bool,
    /// Identifies GPU and driver, for caching what the encoders can do.
    pub driver: String,
    pub(crate) handle: HMONITOR,
    pub(crate) output: IDXGIOutput,
    adapter: IDXGIAdapter1,
}

impl Monitor {
    pub fn handle(&self) -> HMONITOR {
        self.handle
    }
}

// SAFETY: HMONITOR is an identifier, not memory this process dereferences, and DXGI adapters are
// free-threaded COM objects.
unsafe impl Send for Monitor {}
// SAFETY: as above.
unsafe impl Sync for Monitor {}

fn utf16(s: &[u16]) -> String {
    String::from_utf16_lossy(s.split(|c| *c == 0).next().unwrap_or_default())
}

pub fn monitors() -> Result<Vec<Monitor>> {
    let mut found = Vec::new();
    // SAFETY: plain DXGI enumeration; every interface is reference counted by the wrappers.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        // Enumeration ends with DXGI_ERROR_NOT_FOUND.
        for adapter in (0..).map_while(|i| factory.EnumAdapters1(i).ok()) {
            let adapter_name = utf16(&adapter.GetDesc1()?.Description);
            let version = adapter
                .CheckInterfaceSupport(&IDXGIDevice::IID)
                .unwrap_or_default();
            let driver = format!(
                "{adapter_name} {}.{}.{}.{}",
                version >> 48,
                (version >> 32) & 0xFFFF,
                (version >> 16) & 0xFFFF,
                version & 0xFFFF
            );
            for output in (0..).map_while(|i| adapter.EnumOutputs(i).ok()) {
                let desc = output.GetDesc()?;
                if !desc.AttachedToDesktop.as_bool() {
                    continue;
                }
                let r = desc.DesktopCoordinates;
                let hdr = output
                    .cast::<IDXGIOutput6>()
                    .and_then(|o| o.GetDesc1())
                    .is_ok_and(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
                found.push(Monitor {
                    name: utf16(&desc.DeviceName),
                    adapter_name: adapter_name.clone(),
                    width: (r.right - r.left) as u32,
                    height: (r.bottom - r.top) as u32,
                    hdr,
                    driver: driver.clone(),
                    handle: desc.Monitor,
                    output,
                    adapter: adapter.clone(),
                });
            }
        }
    }
    Ok(found)
}

/// The D3D11 device shared by capture, conversion and encoding.
#[derive(Clone)]
pub struct Gpu {
    pub device: ID3D11Device,
    pub(crate) context: ID3D11DeviceContext,
}

impl Gpu {
    /// Uses the adapter that drives `monitor`, so frames never cross GPUs.
    pub fn for_monitor(monitor: &Monitor) -> Result<Self> {
        let (mut device, mut context) = (None, None);
        // SAFETY: out-pointers are valid for the call. Multithread protection is switched on
        // because the encoder uses the same device from another thread.
        unsafe {
            D3D11CreateDevice(
                &monitor.adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.ok_or_else(Error::empty)?;
            let context: ID3D11DeviceContext = context.ok_or_else(Error::empty)?;
            let _ = context
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true);
            Ok(Self { device, context })
        }
    }
}
