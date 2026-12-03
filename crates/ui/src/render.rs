//! Draws grids, loose glyphs and pictures with Direct3D 11.

use crate::{
    atlas::{self, Fonts, Metrics},
    grid::{Color, Grid, Rect, ink},
};
use std::collections::HashMap;
use windows::{
    Win32::{
        Foundation::{E_FAIL, HMODULE, HWND},
        Graphics::{
            Direct3D::{
                D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
                D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP, Fxc::D3DCompile, ID3DBlob, ID3DInclude,
            },
            Direct3D11::*,
            Dxgi::{Common::*, *},
        },
    },
    core::{Error, Interface, PCSTR, Result, s},
};

/// Anything can be behind glass, so quiet text has to be brighter there.
fn on_glass(color: Color, glass: Option<f32>) -> Color {
    match (glass, color) {
        (Some(_), ink::BONE) => Color(0x00FF_FFFF),
        (Some(_), ink::DIM) => Color(0x00D9_D8D4),
        (Some(_), ink::FRAME) => Color(0x0096_948F),
        _ => color,
    }
}

const COLUMNS: u32 = 32;
const SLOTS: u32 = COLUMNS * 32;

/// A character outside the grid, for the startup animation.
#[derive(Clone, Copy, Debug)]
pub struct Sprite {
    /// Top left corner in pixels.
    pub x: f32,
    pub y: f32,
    pub glyph: char,
    pub ink: Color,
}

/// A picture placed on whole cells. It is scaled to fit, centred, and never stretched.
pub struct Picture<'a> {
    pub area: Rect,
    /// Identifies the picture between frames.
    pub id: u64,
    /// Changes when the pixels do.
    pub version: u64,
    pub width: u32,
    pub height: u32,
    /// BGRA, rows without gaps.
    pub pixels: &'a [u8],
}

#[derive(Default)]
pub struct Scene<'a> {
    pub grid: Option<&'a Grid>,
    pub pictures: Vec<Picture<'a>>,
    /// Drawn on top, at the size of `small` cells if that is set.
    pub sprites: &'a [Sprite],
    pub small_sprites: bool,
    /// See-through: how dark the glass is, 0 to 1. `None` is the solid look.
    pub glass: Option<f32>,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Instance {
    position: [f32; 2],
    glyph: u32,
    ink: u32,
    paper: u32,
}

#[repr(C)]
struct FrameConstants {
    target: [f32; 2],
    cell: [f32; 2],
    columns: u32,
    unused: [f32; 3],
}

/// Glyphs of one size that have been needed so far.
struct Face {
    metrics: Metrics,
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    slots: HashMap<(char, bool), u32>,
}

struct Instances {
    buffer: ID3D11Buffer,
    view: ID3D11ShaderResourceView,
    room: usize,
}

struct CachedPicture {
    version: u64,
    size: (u32, u32),
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
    used: u64,
}

#[derive(Clone, Copy)]
enum Size {
    Small,
    Text,
    Large,
}

enum Target {
    Window(IDXGISwapChain1),
    Memory(ID3D11Texture2D),
}

pub struct Renderer {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    target: Target,
    view: Option<ID3D11RenderTargetView>,
    size: (u32, u32),
    vertex: ID3D11VertexShader,
    pixel: ID3D11PixelShader,
    picture_vertex: ID3D11VertexShader,
    picture_pixel: ID3D11PixelShader,
    frame: ID3D11Buffer,
    placement: ID3D11Buffer,
    blend: ID3D11BlendState,
    sampler: ID3D11SamplerState,
    fonts: Fonts,
    text: Face,
    large: Face,
    small: Face,
    instances: Option<Instances>,
    list: Vec<Instance>,
    pictures: HashMap<u64, CachedPicture>,
    frames: u64,
}

fn compile(entry: PCSTR, model: PCSTR) -> Result<ID3DBlob> {
    let source = include_bytes!("cells.hlsl");
    let (mut code, mut errors) = (None, None);
    // SAFETY: the source is static, the names are static strings and the out-pointers are live.
    unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("cells.hlsl"),
            None,
            None::<&ID3DInclude>,
            entry,
            model,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
        .map_err(|e| {
            let text = errors.as_ref().map_or_else(String::new, |b: &ID3DBlob| {
                let bytes = std::slice::from_raw_parts(
                    b.GetBufferPointer().cast::<u8>(),
                    b.GetBufferSize(),
                );
                String::from_utf8_lossy(bytes).into_owned()
            });
            Error::new(e.code(), format!("shader: {text}"))
        })?;
    }
    code.ok_or_else(Error::empty)
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: the blob owns this many bytes for as long as it is borrowed.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

fn made<T>(value: Option<T>) -> Result<T> {
    value.ok_or_else(|| Error::new(E_FAIL, "Direct3D returned nothing"))
}

impl Face {
    fn new(device: &ID3D11Device, metrics: Metrics) -> Result<Self> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: metrics.w as u32 * COLUMNS,
            Height: metrics.h as u32 * SLOTS / COLUMNS,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_R8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..Default::default()
        };
        let (mut texture, mut view) = (None, None);
        // SAFETY: the descriptor and out-pointers outlive the calls.
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = made(texture)?;
            device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
            Ok(Self {
                metrics,
                texture,
                view: made(view)?,
                slots: HashMap::new(),
            })
        }
    }

    fn slot(
        &mut self,
        context: &ID3D11DeviceContext,
        fonts: &mut Fonts,
        glyph: char,
        bold: bool,
    ) -> u32 {
        if let Some(slot) = self.slots.get(&(glyph, bold)) {
            return *slot;
        }
        // Full after a thousand different characters: start again. Glyphs of this frame that were
        // already placed may be wrong for one frame.
        if self.slots.len() as u32 >= SLOTS {
            self.slots.clear();
        }
        let slot = self.slots.len() as u32;
        self.slots.insert((glyph, bold), slot);
        let m = self.metrics;
        let bitmap = atlas::draw(fonts, m, glyph, bold);
        let (x, y) = (slot % COLUMNS * m.w as u32, slot / COLUMNS * m.h as u32);
        let area = D3D11_BOX {
            left: x,
            top: y,
            front: 0,
            right: x + m.w as u32,
            bottom: y + m.h as u32,
            back: 1,
        };
        // SAFETY: the bitmap has exactly the bytes of the box.
        unsafe {
            context.UpdateSubresource(
                &self.texture,
                0,
                Some(&area),
                bitmap.as_ptr().cast(),
                m.w as u32,
                0,
            );
        }
        slot
    }
}

impl Renderer {
    pub fn for_window(window: HWND, size: (u32, u32), scale: f32) -> Result<Self> {
        Self::new(scale, size, |device| {
            // SAFETY: the window belongs to this process, and the descriptor outlives the call.
            unsafe {
                let dxgi: IDXGIDevice1 = device.cast()?;
                let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
                let chain = factory.CreateSwapChainForHwnd(
                    device,
                    window,
                    &DXGI_SWAP_CHAIN_DESC1 {
                        Width: size.0,
                        Height: size.1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                        BufferCount: 2,
                        Scaling: DXGI_SCALING_NONE,
                        SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                        ..Default::default()
                    },
                    None,
                    None,
                )?;
                // Alt+Enter would make it exclusive fullscreen, which makes no sense here.
                factory.MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER)?;
                Ok(Target::Window(chain))
            }
        })
    }

    /// Draws into memory, for checking screens without a window.
    pub fn in_memory(size: (u32, u32), scale: f32) -> Result<Self> {
        Self::new(scale, size, |device| {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: size.0,
                Height: size.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                ..Default::default()
            };
            let mut texture = None;
            // SAFETY: the descriptor and out-pointer outlive the call.
            unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
            Ok(Target::Memory(made(texture)?))
        })
    }

    fn new(
        scale: f32,
        size: (u32, u32),
        target: impl FnOnce(&ID3D11Device) -> Result<Target>,
    ) -> Result<Self> {
        let create = |kind| {
            let (mut device, mut context) = (None, None);
            // SAFETY: the out-pointers outlive the call.
            unsafe {
                D3D11CreateDevice(
                    None,
                    kind,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                )
            }?;
            Ok((made(device)?, made(context)?))
        };
        // Without a usable GPU, Windows can draw this on the CPU.
        let (device, context): (ID3D11Device, ID3D11DeviceContext) =
            create(D3D_DRIVER_TYPE_HARDWARE).or_else(|_: Error| create(D3D_DRIVER_TYPE_WARP))?;
        let target = target(&device)?;
        let constants = |size: usize| {
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: size as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut buffer = None;
            // SAFETY: the descriptor and out-pointer outlive the call.
            unsafe { device.CreateBuffer(&desc, None, Some(&mut buffer))? };
            made(buffer)
        };
        let (mut vertex, mut pixel, mut picture_vertex, mut picture_pixel) =
            (None, None, None, None);
        let (mut blend, mut sampler) = (None, None);
        let mut mix = D3D11_BLEND_DESC::default();
        mix.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_ONE,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        // SAFETY: the shader code, descriptors and out-pointers outlive the calls.
        unsafe {
            let code = compile(s!("vertex"), s!("vs_5_0"))?;
            device.CreateVertexShader(bytes(&code), None, Some(&mut vertex))?;
            let code = compile(s!("pixel"), s!("ps_5_0"))?;
            device.CreatePixelShader(bytes(&code), None, Some(&mut pixel))?;
            let code = compile(s!("picture_vertex"), s!("vs_5_0"))?;
            device.CreateVertexShader(bytes(&code), None, Some(&mut picture_vertex))?;
            let code = compile(s!("picture_pixel"), s!("ps_5_0"))?;
            device.CreatePixelShader(bytes(&code), None, Some(&mut picture_pixel))?;
            device.CreateBlendState(&mix, Some(&mut blend))?;
            device.CreateSamplerState(
                &D3D11_SAMPLER_DESC {
                    Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                    AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                    AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                    MaxLOD: f32::MAX,
                    ..Default::default()
                },
                Some(&mut sampler),
            )?;
        }
        Ok(Self {
            frame: constants(size_of::<FrameConstants>())?,
            placement: constants(16)?,
            text: Face::new(&device, Metrics::new(scale))?,
            large: Face::new(&device, Metrics::new(scale).doubled())?,
            small: Face::new(&device, Metrics::new(scale * 0.5))?,
            vertex: made(vertex)?,
            pixel: made(pixel)?,
            picture_vertex: made(picture_vertex)?,
            picture_pixel: made(picture_pixel)?,
            blend: made(blend)?,
            sampler: made(sampler)?,
            fonts: Fonts::load()?,
            device,
            context,
            target,
            view: None,
            size,
            instances: None,
            list: Vec::new(),
            pictures: HashMap::new(),
            frames: 0,
        })
    }

    pub fn cell(&self) -> Metrics {
        self.text.metrics
    }

    pub fn small_cell(&self) -> Metrics {
        self.small.metrics
    }

    pub fn set_scale(&mut self, scale: f32) -> Result<()> {
        if Metrics::new(scale) != self.text.metrics {
            self.text = Face::new(&self.device, Metrics::new(scale))?;
            self.large = Face::new(&self.device, Metrics::new(scale).doubled())?;
            self.small = Face::new(&self.device, Metrics::new(scale * 0.5))?;
        }
        Ok(())
    }

    pub fn resize(&mut self, size: (u32, u32)) -> Result<()> {
        if size == self.size || size.0 == 0 || size.1 == 0 {
            return Ok(());
        }
        self.view = None;
        // SAFETY: no reference to the old buffers is left.
        unsafe {
            self.context.OMSetRenderTargets(None, None);
            if let Target::Window(chain) = &self.target {
                chain.ResizeBuffers(
                    0,
                    size.0,
                    size.1,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
        }
        self.size = size;
        Ok(())
    }

    /// Draws the scene and shows it, waiting for the screen if `wait` is set.
    pub fn draw(&mut self, scene: &Scene, wait: bool) -> Result<()> {
        self.frames += 1;
        if self.view.is_none() {
            let mut view = None;
            // SAFETY: buffer 0 exists, and the out-pointer outlives the call.
            unsafe {
                let buffer: ID3D11Texture2D = match &self.target {
                    Target::Window(chain) => chain.GetBuffer(0)?,
                    Target::Memory(texture) => texture.clone(),
                };
                self.device
                    .CreateRenderTargetView(&buffer, None, Some(&mut view))?;
            }
            self.view = view;
        }
        let Color(void) = ink::VOID;
        let part = |shift: u32| ((void >> shift) & 255) as f32 / 255.0;
        let viewport = D3D11_VIEWPORT {
            Width: self.size.0 as f32,
            Height: self.size.1 as f32,
            MaxDepth: 1.0,
            ..Default::default()
        };
        // SAFETY: every bound object is alive, and arrays outlive the calls.
        unsafe {
            let c = &self.context;
            if let Some(view) = &self.view {
                let solid = [part(16), part(8), part(0), 1.0];
                let color = scene.glass.map_or(solid, |dark| [0.0, 0.0, 0.0, dark]);
                c.ClearRenderTargetView(view, &color);
            }
            c.OMSetRenderTargets(Some(std::slice::from_ref(&self.view)), None);
            c.OMSetBlendState(&self.blend, None, u32::MAX);
            c.RSSetViewports(Some(&[viewport]));
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        }
        if let Some(grid) = scene.grid {
            self.list.clear();
            let m = self.text.metrics;
            for (i, cell) in grid.cells().iter().enumerate() {
                let (x, y) = (i as i32 % grid.w, i as i32 / grid.w);
                if cell.glyph == ' ' && cell.paper == ink::VOID {
                    continue;
                }
                let glyph = self
                    .text
                    .slot(&self.context, &mut self.fonts, cell.glyph, cell.bold);
                self.list.push(Instance {
                    position: [(x * m.w) as f32, (y * m.h) as f32],
                    glyph,
                    ink: on_glass(cell.ink, scene.glass).0,
                    paper: match (scene.glass, cell.paper) {
                        (None, paper) => 0xFF00_0000 | paper.0,
                        // On glass, surfaces are thin layers of white.
                        (_, ink::VOID) => 0,
                        (_, ink::PANEL) => 0x4000_0000,
                        (_, ink::WELL) => 0x9C00_0000,
                        (_, ink::CONTROL) => 0x24FF_FFFF,
                        (_, ink::HOVER) => 0x3CFF_FFFF,
                        (_, paper) => 0xFF00_0000 | paper.0,
                    },
                });
            }
            self.flush(Size::Text)?;
            self.list.clear();
            for big in grid.big() {
                for (i, letter) in big.text.chars().enumerate() {
                    let bold = big.style.bold;
                    let glyph = self
                        .large
                        .slot(&self.context, &mut self.fonts, letter, bold);
                    self.list.push(Instance {
                        position: [((big.x + i as i32 * 2) * m.w) as f32, (big.y * m.h) as f32],
                        glyph,
                        ink: on_glass(big.style.ink, scene.glass).0,
                        paper: 0,
                    });
                }
            }
            self.flush(Size::Large)?;
        }
        for picture in &scene.pictures {
            self.picture(picture)?;
        }
        if !scene.sprites.is_empty() {
            self.list.clear();
            for sprite in scene.sprites {
                let face = if scene.small_sprites {
                    &mut self.small
                } else {
                    &mut self.text
                };
                let glyph = face.slot(&self.context, &mut self.fonts, sprite.glyph, false);
                self.list.push(Instance {
                    position: [sprite.x.round(), sprite.y.round()],
                    glyph,
                    ink: on_glass(sprite.ink, scene.glass).0,
                    paper: 0,
                });
            }
            self.flush(if scene.small_sprites {
                Size::Small
            } else {
                Size::Text
            })?;
        }
        let now = self.frames;
        self.pictures.retain(|_, p| now - p.used < 120);
        if let Target::Window(chain) = &self.target {
            // SAFETY: the swap chain is alive.
            unsafe { chain.Present(u32::from(wait), DXGI_PRESENT(0)) }.ok()?;
        }
        Ok(())
    }

    /// Draws `self.list` in one call.
    fn flush(&mut self, size: Size) -> Result<()> {
        if self.list.is_empty() {
            return Ok(());
        }
        if self
            .instances
            .as_ref()
            .is_none_or(|i| i.room < self.list.len())
        {
            let room = self.list.len().next_power_of_two().max(4096);
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: (room * size_of::<Instance>()) as u32,
                Usage: D3D11_USAGE_DYNAMIC,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
                MiscFlags: D3D11_RESOURCE_MISC_BUFFER_STRUCTURED.0 as u32,
                StructureByteStride: size_of::<Instance>() as u32,
            };
            let (mut buffer, mut view) = (None, None);
            // SAFETY: the descriptor and out-pointers outlive the calls.
            unsafe {
                self.device.CreateBuffer(&desc, None, Some(&mut buffer))?;
                let buffer = made(buffer)?;
                self.device
                    .CreateShaderResourceView(&buffer, None, Some(&mut view))?;
                self.instances = Some(Instances {
                    buffer,
                    view: made(view)?,
                    room,
                });
            }
        }
        let Some(instances) = &self.instances else {
            return Ok(());
        };
        let face = match size {
            Size::Small => &self.small,
            Size::Text => &self.text,
            Size::Large => &self.large,
        };
        let constants = FrameConstants {
            target: [self.size.0 as f32, self.size.1 as f32],
            cell: [face.metrics.w as f32, face.metrics.h as f32],
            columns: COLUMNS,
            unused: [0.0; 3],
        };
        // SAFETY: the mapped buffer has room for the whole list, and every bound object is alive.
        unsafe {
            let c = &self.context;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            c.Map(
                &instances.buffer,
                0,
                D3D11_MAP_WRITE_DISCARD,
                0,
                Some(&mut mapped),
            )?;
            std::ptr::copy_nonoverlapping(self.list.as_ptr(), mapped.pData.cast(), self.list.len());
            c.Unmap(&instances.buffer, 0);
            c.UpdateSubresource(&self.frame, 0, None, (&raw const constants).cast(), 0, 0);
            c.VSSetShader(&self.vertex, None);
            c.PSSetShader(&self.pixel, None);
            c.VSSetConstantBuffers(0, Some(&[Some(self.frame.clone())]));
            c.VSSetShaderResources(0, Some(&[Some(instances.view.clone())]));
            c.PSSetShaderResources(1, Some(&[Some(face.view.clone())]));
            c.DrawInstanced(4, self.list.len() as u32, 0, 0);
        }
        Ok(())
    }

    fn picture(&mut self, picture: &Picture) -> Result<()> {
        let size = (picture.width, picture.height);
        let expected = size.0 as usize * size.1 as usize * 4;
        if size.0 == 0 || size.1 == 0 || picture.pixels.len() < expected {
            return Ok(());
        }
        if self
            .pictures
            .get(&picture.id)
            .is_none_or(|p| p.size != size)
        {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: size.0,
                Height: size.1,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            let (mut texture, mut view) = (None, None);
            // SAFETY: the descriptor and out-pointers outlive the calls.
            unsafe {
                self.device
                    .CreateTexture2D(&desc, None, Some(&mut texture))?;
                let texture = made(texture)?;
                self.device
                    .CreateShaderResourceView(&texture, None, Some(&mut view))?;
                self.pictures.insert(
                    picture.id,
                    CachedPicture {
                        version: !picture.version,
                        size,
                        texture,
                        view: made(view)?,
                        used: self.frames,
                    },
                );
            }
        }
        let Some(cached) = self.pictures.get_mut(&picture.id) else {
            return Ok(());
        };
        cached.used = self.frames;
        let m = self.text.metrics;
        let (w, h) = ((picture.area.w * m.w) as f32, (picture.area.h * m.h) as f32);
        let scale = (w / size.0 as f32).min(h / size.1 as f32);
        let (pw, ph) = (
            (size.0 as f32 * scale).round(),
            (size.1 as f32 * scale).round(),
        );
        let place = [
            (picture.area.x * m.w) as f32 + ((w - pw) / 2.0).round(),
            (picture.area.y * m.h) as f32 + ((h - ph) / 2.0).round(),
            pw,
            ph,
        ];
        let constants = FrameConstants {
            target: [self.size.0 as f32, self.size.1 as f32],
            cell: [m.w as f32, m.h as f32],
            columns: COLUMNS,
            unused: [0.0; 3],
        };
        // SAFETY: the pixels cover the whole texture, and every bound object is alive.
        unsafe {
            let c = &self.context;
            if cached.version != picture.version {
                cached.version = picture.version;
                let data = picture.pixels.as_ptr().cast();
                c.UpdateSubresource(&cached.texture, 0, None, data, size.0 * 4, 0);
            }
            c.UpdateSubresource(&self.frame, 0, None, (&raw const constants).cast(), 0, 0);
            c.UpdateSubresource(&self.placement, 0, None, place.as_ptr().cast(), 0, 0);
            c.VSSetShader(&self.picture_vertex, None);
            c.PSSetShader(&self.picture_pixel, None);
            let buffers = [Some(self.frame.clone()), Some(self.placement.clone())];
            c.VSSetConstantBuffers(0, Some(&buffers));
            c.PSSetShaderResources(2, Some(&[Some(cached.view.clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.Draw(4, 0);
        }
        Ok(())
    }

    /// The picture drawn last, as BGRA without gaps. Only for `in_memory`.
    pub fn read(&self) -> Result<Vec<u8>> {
        let Target::Memory(texture) = &self.target else {
            return Err(Error::new(E_FAIL, "only pictures in memory can be read"));
        };
        // SAFETY: the copy has the same size, and only its mapped rows are read.
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut copy = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut copy))?;
            let copy = made(copy)?;
            self.context.CopyResource(&copy, texture);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&copy, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let row = desc.Width as usize * 4;
            let mut out = Vec::with_capacity(row * desc.Height as usize);
            for y in 0..desc.Height as usize {
                let start = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
                out.extend_from_slice(std::slice::from_raw_parts(start, row));
            }
            self.context.Unmap(&copy, 0);
            Ok(out)
        }
    }
}
