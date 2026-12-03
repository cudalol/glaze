//! Draws the mouse cursor into captured frames ourselves.
//!
//! While WGC captures the cursor, it can vanish from the screen in fullscreen games. So Windows is
//! only asked for it while no fullscreen program is in front.

use crate::{Gpu, source::fullscreen};
use windows::{
    Win32::{
        Foundation::POINT,
        Graphics::{
            Direct3D11::*,
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGISurface1},
            Gdi::DeleteObject,
        },
        UI::WindowsAndMessaging::{
            CURSOR_SHOWING, CURSORINFO, DI_NORMAL, DrawIconEx, GetCursorInfo, GetIconInfo, ICONINFO,
        },
    },
    core::{Interface, Result},
};

pub(crate) struct Cursor {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    copy: Option<(ID3D11Texture2D, (u32, u32))>,
}

impl Cursor {
    pub fn new(gpu: &Gpu) -> Self {
        Self {
            device: gpu.device.clone(),
            context: gpu.context.clone(),
            copy: None,
        }
    }

    /// True while Windows must not capture the cursor.
    pub fn ours() -> bool {
        fullscreen().is_some()
    }

    /// A copy of `frame` with the cursor, or `None` if it is hidden or elsewhere. `corner` is where
    /// the top left of the frame is on the screen.
    pub fn draw(
        &mut self,
        frame: &ID3D11Texture2D,
        corner: POINT,
    ) -> Result<Option<ID3D11Texture2D>> {
        let mut info = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: every pointer is live and sized; bitmaps and the device context are released once.
        unsafe {
            GetCursorInfo(&mut info)?;
            if info.flags.0 & CURSOR_SHOWING.0 == 0 || info.hCursor.is_invalid() {
                return Ok(None);
            }
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            frame.GetDesc(&mut desc);
            let size = (desc.Width, desc.Height);
            let at = POINT {
                x: info.ptScreenPos.x - corner.x,
                y: info.ptScreenPos.y - corner.y,
            };
            let inside = (0..size.0 as i32).contains(&at.x) && (0..size.1 as i32).contains(&at.y);
            if !inside || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
                return Ok(None);
            }
            let mut icon = ICONINFO::default();
            GetIconInfo(info.hCursor.into(), &mut icon)?;
            for bitmap in [icon.hbmMask, icon.hbmColor] {
                if !bitmap.is_invalid() {
                    let _ = DeleteObject(bitmap.into());
                }
            }
            let copy = match &self.copy {
                Some((copy, old)) if *old == size => copy.clone(),
                _ => {
                    let desc = D3D11_TEXTURE2D_DESC {
                        MipLevels: 1,
                        ArraySize: 1,
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                        CPUAccessFlags: 0,
                        MiscFlags: D3D11_RESOURCE_MISC_GDI_COMPATIBLE.0 as u32,
                        ..desc
                    };
                    let mut copy = None;
                    self.device.CreateTexture2D(&desc, None, Some(&mut copy))?;
                    let Some(copy) = copy else { return Ok(None) };
                    self.copy = Some((copy.clone(), size));
                    copy
                }
            };
            self.context.CopyResource(&copy, frame);
            let surface: IDXGISurface1 = copy.cast()?;
            let dc = surface.GetDC(false)?;
            let drawn = DrawIconEx(
                dc,
                at.x - icon.xHotspot as i32,
                at.y - icon.yHotspot as i32,
                info.hCursor.into(),
                0,
                0,
                0,
                None,
                DI_NORMAL,
            );
            surface.ReleaseDC(None)?;
            drawn?;
            Ok(Some(copy))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs a visible cursor, so it passes without checking anything while a game hides it.
    #[test]
    fn the_cursor_ends_up_in_the_frame() {
        let monitor = crate::monitors().unwrap().swap_remove(0);
        let gpu = Gpu::for_monitor(&monitor).unwrap();
        let mut cursor = Cursor::new(&gpu);
        let desc = D3D11_TEXTURE2D_DESC {
            Width: 200,
            Height: 200,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        // Grey, so that black and white parts of a cursor both show.
        let grey = vec![0x80_u8; 200 * 200 * 4];
        let data = D3D11_SUBRESOURCE_DATA {
            pSysMem: grey.as_ptr().cast(),
            SysMemPitch: 800,
            SysMemSlicePitch: 0,
        };
        let mut frame = None;
        let mut info = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: every pointer is live, and the mapped rows are read within their pitch.
        unsafe {
            gpu.device
                .CreateTexture2D(&desc, Some(&data), Some(&mut frame))
                .unwrap();
            GetCursorInfo(&mut info).unwrap();
            let corner = POINT {
                x: info.ptScreenPos.x - 100,
                y: info.ptScreenPos.y - 100,
            };
            let Some(with) = cursor.draw(&frame.unwrap(), corner).unwrap() else {
                println!("no cursor to draw");
                return;
            };
            let staging = D3D11_TEXTURE2D_DESC {
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                ..desc
            };
            let mut read = None;
            gpu.device
                .CreateTexture2D(&staging, None, Some(&mut read))
                .unwrap();
            let read = read.unwrap();
            gpu.context.CopyResource(&read, &with);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            gpu.context
                .Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut map))
                .unwrap();
            let changed = |x: usize, y: usize| {
                let at = map
                    .pData
                    .cast::<u8>()
                    .add(y * map.RowPitch as usize + x * 4);
                at.read() != 0x80
            };
            let near = (80..140)
                .flat_map(|y| (80..140).map(move |x| (x, y)))
                .filter(|(x, y)| changed(*x, *y))
                .count();
            println!("{near} pixels drawn");
            assert!(near > 10 && !changed(5, 5) && !changed(195, 5));
            gpu.context.Unmap(&read, 0);
        }
    }
}
