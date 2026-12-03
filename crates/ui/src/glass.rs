//! Draws glass panels over a picture, with text and icons on top.

use std::{cell::RefCell, collections::HashMap, mem::ManuallyDrop, sync::OnceLock};
use windows::{
    Win32::{
        Foundation::{E_FAIL, HMODULE, HWND},
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::{
                D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
                D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Fxc::D3DCompile, ID3DBlob, ID3DInclude,
            },
            Direct3D11::*,
            DirectWrite::*,
            Dxgi::{Common::*, *},
        },
    },
    core::{Error, HSTRING, Interface, PCSTR, Result, s, w},
};

/// The blurred copy of the picture is this much smaller, which makes it cheap and soft.
const SHRINK: u32 = 4;

/// A rectangle in design units; 1 unit is 1 pixel at 100%.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Panel {
    pub area: Area,
    pub radius: f32,
    /// 0 is clear glass, 1 is fully frosted.
    pub frost: f32,
    /// How much it darkens what is behind it.
    pub smoke: f32,
    /// Red, green, blue and strength. Glass has no colour of its own unless it is the main action.
    pub tint: [f32; 4],
    pub lift: f32,
    pub bend: f32,
}

impl Panel {
    pub const fn new(area: Area, radius: f32) -> Self {
        Self {
            area,
            radius,
            frost: 0.55,
            smoke: 0.62,
            tint: [1.0, 1.0, 1.0, 0.02],
            lift: 20.0,
            bend: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// White on glass, in four strengths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Type {
    pub size: f32,
    /// 400 regular, 600 semibold, 700 bold.
    pub weight: i32,
    pub color: [f32; 4],
    pub align: Align,
}

#[repr(C)]
#[derive(Default)]
struct Constants {
    area: [f32; 4],
    tint: [f32; 4],
    target: [f32; 2],
    radius: f32,
    frost: f32,
    smoke: f32,
    lift: f32,
    scale: f32,
    bend: f32,
}

struct Layer {
    texture: ID3D11Texture2D,
    target: ID3D11RenderTargetView,
    view: ID3D11ShaderResourceView,
    size: (u32, u32),
}

pub struct Glass {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    full: ID3D11VertexShader,
    copy: ID3D11PixelShader,
    blur: ID3D11PixelShader,
    glass: ID3D11PixelShader,
    constants: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    scissor: ID3D11RasterizerState,
    output: Layer,
    chain: Option<IDXGISwapChain1>,
    /// The picture at window size, then two small ones for blurring.
    picture: Layer,
    soft: [Layer; 2],
    painter: Painter,
    scale: f32,
}

/// Size, weight, alignment, icon, wrapping.
type FormatKey = (u32, i32, u8, bool, bool);

/// Text, icons and simple shapes on top of the glass.
pub struct Painter {
    context: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    write: IDWriteFactory,
    formats: RefCell<HashMap<FormatKey, IDWriteTextFormat>>,
    images: RefCell<HashMap<u64, ID2D1Bitmap>>,
    /// The first drawing error of a frame; drawing itself goes on.
    error: RefCell<Option<Error>>,
    scale: f32,
}

fn made<T>(value: Option<T>) -> Result<T> {
    value.ok_or_else(|| Error::new(E_FAIL, "Direct3D returned nothing"))
}

fn compile(entry: PCSTR, model: PCSTR) -> Result<ID3DBlob> {
    let source = include_bytes!("glass.hlsl");
    let (mut code, mut errors) = (None, None);
    // SAFETY: the source and names are static, and the out-pointers are live.
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("glass.hlsl"),
            None,
            None::<&ID3DInclude>,
            entry,
            model,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = result {
        let text = errors.as_ref().map_or_else(String::new, |b| {
            String::from_utf8_lossy(bytes(b)).into_owned()
        });
        return Err(Error::new(e.code(), format!("shader: {text}")));
    }
    made(code)
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: the blob owns this many bytes for as long as it is borrowed.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer().cast(), blob.GetBufferSize()) }
}

fn layer(device: &ID3D11Device, size: (u32, u32)) -> Result<Layer> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: size.0.max(1),
        Height: size.1.max(1),
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        ..Default::default()
    };
    let (mut texture, mut target, mut view) = (None, None, None);
    // SAFETY: the descriptor and out-pointers outlive the calls.
    unsafe {
        device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture = made(texture)?;
        device.CreateRenderTargetView(&texture, None, Some(&mut target))?;
        device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
        Ok(Layer {
            texture,
            target: made(target)?,
            view: made(view)?,
            size: (desc.Width, desc.Height),
        })
    }
}

impl Glass {
    /// Draws into memory. `size` is in pixels.
    pub fn in_memory(size: (u32, u32), scale: f32) -> Result<Self> {
        Self::new(None, size, scale)
    }

    pub fn for_window(window: HWND, size: (u32, u32), scale: f32) -> Result<Self> {
        Self::new(Some(window), size, scale)
    }

    fn new(window: Option<HWND>, size: (u32, u32), scale: f32) -> Result<Self> {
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
        let (device, context): (ID3D11Device, ID3D11DeviceContext) =
            create(D3D_DRIVER_TYPE_HARDWARE).or_else(|_: Error| create(D3D_DRIVER_TYPE_WARP))?;
        let (mut full, mut copy, mut blur, mut glass) = (None, None, None, None);
        let (mut constants, mut sampler, mut blend, mut scissor) = (None, None, None, None);
        let mut mix = D3D11_BLEND_DESC::default();
        mix.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            SrcBlend: D3D11_BLEND_SRC_ALPHA,
            DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: D3D11_BLEND_ONE,
            DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
        };
        // SAFETY: the shader code, descriptors and out-pointers outlive the calls.
        unsafe {
            let code = compile(s!("full_vertex"), s!("vs_5_0"))?;
            device.CreateVertexShader(bytes(&code), None, Some(&mut full))?;
            for (entry, shader) in [
                (s!("copy_pixel"), &mut copy),
                (s!("blur_pixel"), &mut blur),
                (s!("glass_pixel"), &mut glass),
            ] {
                let code = compile(entry, s!("ps_5_0"))?;
                device.CreatePixelShader(bytes(&code), None, Some(shader))?;
            }
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Constants>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            device.CreateBuffer(&desc, None, Some(&mut constants))?;
            device.CreateBlendState(&mix, Some(&mut blend))?;
            let desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_MIRROR,
                AddressV: D3D11_TEXTURE_ADDRESS_MIRROR,
                AddressW: D3D11_TEXTURE_ADDRESS_MIRROR,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            device.CreateSamplerState(&desc, Some(&mut sampler))?;
            let desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: D3D11_CULL_NONE,
                ScissorEnable: true.into(),
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            device.CreateRasterizerState(&desc, Some(&mut scissor))?;
        }
        let chain = match window {
            // SAFETY: the window belongs to this process, and the descriptor outlives the call.
            Some(window) => Some(unsafe {
                let dxgi: IDXGIDevice1 = device.cast()?;
                let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
                let desc = DXGI_SWAP_CHAIN_DESC1 {
                    Width: size.0,
                    Height: size.1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    Scaling: DXGI_SCALING_STRETCH,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                    ..Default::default()
                };
                let chain = factory.CreateSwapChainForHwnd(&device, window, &desc, None, None)?;
                factory.MakeWindowAssociation(window, DXGI_MWA_NO_ALT_ENTER)?;
                chain
            }),
            None => None,
        };
        let output = layer(&device, size)?;
        let small = (size.0.div_ceil(SHRINK), size.1.div_ceil(SHRINK));
        Ok(Self {
            painter: Painter::new(&device, &output.texture, scale)?,
            picture: layer(&device, size)?,
            soft: [layer(&device, small)?, layer(&device, small)?],
            output,
            chain,
            full: made(full)?,
            copy: made(copy)?,
            blur: made(blur)?,
            glass: made(glass)?,
            constants: made(constants)?,
            sampler: made(sampler)?,
            blend: made(blend)?,
            scissor: made(scissor)?,
            device,
            context,
            scale,
        })
    }

    /// Takes a new window size or scale. The picture has to be set again afterwards.
    pub fn resize(&mut self, size: (u32, u32), scale: f32) -> Result<()> {
        if size.0 == 0 || size.1 == 0 || (size == self.output.size && scale == self.scale) {
            return Ok(());
        }
        let output = layer(&self.device, size)?;
        self.painter = Painter::new(&self.device, &output.texture, scale)?;
        self.output = output;
        self.picture = layer(&self.device, size)?;
        let small = (size.0.div_ceil(SHRINK), size.1.div_ceil(SHRINK));
        self.soft = [layer(&self.device, small)?, layer(&self.device, small)?];
        self.scale = scale;
        if let Some(chain) = &self.chain {
            // SAFETY: no reference to the old buffers is kept between frames.
            unsafe {
                self.context.ClearState();
                chain.ResizeBuffers(
                    0,
                    size.0,
                    size.1,
                    DXGI_FORMAT_UNKNOWN,
                    DXGI_SWAP_CHAIN_FLAG(0),
                )?;
            }
        }
        Ok(())
    }

    pub fn painter(&self) -> &Painter {
        &self.painter
    }

    /// Shows the finished frame in the window.
    pub fn show(&self) -> Result<()> {
        if let Some(chain) = &self.chain {
            // SAFETY: both textures have the same size and format.
            unsafe {
                let buffer: ID3D11Texture2D = chain.GetBuffer(0)?;
                self.context.CopyResource(&buffer, &self.output.texture);
                drop(buffer);
                chain.Present(1, DXGI_PRESENT(0)).ok()?;
            }
        }
        Ok(())
    }

    fn pass(
        &self,
        shader: &ID3D11PixelShader,
        from: &[Option<ID3D11ShaderResourceView>],
        to: &Layer,
        constants: &Constants,
        clip: [f32; 4],
    ) {
        let viewport = D3D11_VIEWPORT {
            Width: to.size.0 as f32,
            Height: to.size.1 as f32,
            MaxDepth: 1.0,
            ..Default::default()
        };
        let clip = windows::Win32::Foundation::RECT {
            left: clip[0].max(0.0) as i32,
            top: clip[1].max(0.0) as i32,
            right: clip[2].ceil().min(to.size.0 as f32) as i32,
            bottom: clip[3].ceil().min(to.size.1 as f32) as i32,
        };
        // SAFETY: every bound object is alive, and arrays outlive the calls.
        unsafe {
            let c = &self.context;
            c.PSSetShaderResources(0, Some(&[None, None]));
            c.OMSetRenderTargets(Some(&[Some(to.target.clone())]), None);
            c.UpdateSubresource(
                &self.constants,
                0,
                None,
                (&raw const *constants).cast(),
                0,
                0,
            );
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.RSSetViewports(Some(&[viewport]));
            c.RSSetState(&self.scissor);
            c.RSSetScissorRects(Some(&[clip]));
            c.VSSetShader(&self.full, None);
            c.PSSetShader(shader, None);
            c.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
            c.PSSetShaderResources(0, Some(from));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.Draw(3, 0);
        }
    }

    /// Sets the picture behind the glass: BGRA without gaps. It fills the window; what doesn't fit its
    /// shape is cut off on both sides.
    pub fn set_picture(&mut self, width: u32, height: u32, pixels: &[u8]) -> Result<()> {
        if pixels.len() < (width * height * 4) as usize {
            return Err(Error::new(E_FAIL, "the picture has too few pixels"));
        }
        let shape = self.output.size.0 as f32 / self.output.size.1 as f32;
        let (w, h) = if width as f32 / height as f32 > shape {
            (((height as f32 * shape) as u32).clamp(1, width), height)
        } else {
            (width, ((width as f32 / shape) as u32).clamp(1, height))
        };
        let (left, top) = ((width - w) / 2, (height - h) / 2);
        let source = layer(&self.device, (w, h))?;
        // SAFETY: the pixels cover the whole texture.
        unsafe {
            let data = pixels[((top * width + left) * 4) as usize..]
                .as_ptr()
                .cast();
            self.context
                .UpdateSubresource(&source.texture, 0, None, data, width * 4, 0);
            self.context.OMSetBlendState(None, None, u32::MAX);
        }
        let all = |l: &Layer| [0.0, 0.0, l.size.0 as f32, l.size.1 as f32];
        let none = Constants::default();
        self.pass(
            &self.copy,
            &[Some(source.view)],
            &self.picture,
            &none,
            all(&self.picture),
        );
        // Two rounds of a small blur look like one large one.
        let [a, b] = &self.soft;
        self.pass(
            &self.copy,
            &[Some(self.picture.view.clone())],
            a,
            &none,
            all(a),
        );
        let step = self.scale * 0.8;
        for _ in 0..2 {
            for (from, to, x, y) in [
                (a, b, step / a.size.0 as f32, 0.0),
                (b, a, 0.0, step / a.size.1 as f32),
            ] {
                let constants = Constants {
                    area: [x, y, 0.0, 0.0],
                    ..Constants::default()
                };
                self.pass(
                    &self.blur,
                    &[Some(from.view.clone())],
                    to,
                    &constants,
                    all(to),
                );
            }
        }
        Ok(())
    }

    /// Draws the picture, the panels in order, and then whatever `paint` adds.
    pub fn draw(&mut self, panels: &[Panel], paint: impl FnOnce(&Painter)) -> Result<()> {
        let size = (self.output.size.0 as f32, self.output.size.1 as f32);
        let everything = [0.0, 0.0, size.0, size.1];
        // SAFETY: the blend state is alive.
        unsafe { self.context.OMSetBlendState(None, None, u32::MAX) };
        let none = Constants::default();
        let picture = self.picture.view.clone();
        self.pass(
            &self.copy,
            &[Some(picture.clone())],
            &self.output,
            &none,
            everything,
        );
        // SAFETY: as above.
        unsafe { self.context.OMSetBlendState(&self.blend, None, u32::MAX) };
        let s = self.scale;
        for panel in panels {
            let a = panel.area;
            let area = [a.x * s, a.y * s, a.w * s, a.h * s].map(f32::round);
            let constants = Constants {
                area,
                tint: panel.tint,
                target: [size.0, size.1],
                radius: (panel.radius * s).min(area[2] / 2.0).min(area[3] / 2.0),
                frost: panel.frost,
                smoke: panel.smoke,
                lift: panel.lift * s,
                scale: s,
                bend: panel.bend,
            };
            let reach = panel.lift * s * 2.5 + 2.0;
            let clip = [
                area[0] - reach,
                area[1] - reach,
                area[0] + area[2] + reach,
                area[1] + area[3] + reach,
            ];
            let views = [Some(picture.clone()), Some(self.soft[0].view.clone())];
            self.pass(&self.glass, &views, &self.output, &constants, clip);
        }
        // SAFETY: Direct2D draws to the same texture, so Direct3D has to let go of it first.
        unsafe {
            self.context.OMSetRenderTargets(None, None);
            self.painter.context.BeginDraw();
            paint(&self.painter);
            self.painter.context.EndDraw(None, None)?;
        }
        if let Some(e) = self.painter.error.take() {
            return Err(e);
        }
        // SAFETY: the context is alive.
        unsafe {
            self.context.Flush();
        }
        Ok(())
    }

    /// The finished picture, as BGRA without gaps.
    pub fn read(&self) -> Result<Vec<u8>> {
        // SAFETY: the copy has the same size, and only its mapped rows are read.
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            self.output.texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut copy = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut copy))?;
            let copy = made(copy)?;
            self.context.CopyResource(&copy, &self.output.texture);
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

impl Painter {
    fn new(device: &ID3D11Device, target: &ID3D11Texture2D, scale: f32) -> Result<Self> {
        // SAFETY: the texture belongs to the device, and descriptors outlive the calls.
        unsafe {
            let device = D2D1CreateDevice(&device.cast::<IDXGIDevice>()?, None)?;
            let context = device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let properties = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                colorContext: ManuallyDrop::new(None),
            };
            let bitmap = context
                .CreateBitmapFromDxgiSurface(&target.cast::<IDXGISurface>()?, Some(&properties))?;
            context.SetTarget(&bitmap);
            context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let white = D2D1_COLOR_F {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            };
            Ok(Self {
                brush: context.CreateSolidColorBrush(&white, None)?,
                context,
                write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?,
                formats: RefCell::default(),
                images: RefCell::default(),
                error: RefCell::default(),
                scale,
            })
        }
    }

    fn rect(&self, a: Area) -> D2D_RECT_F {
        let s = self.scale;
        D2D_RECT_F {
            left: a.x * s,
            top: a.y * s,
            right: (a.x + a.w) * s,
            bottom: (a.y + a.h) * s,
        }
    }

    fn color(&self, [r, g, b, a]: [f32; 4]) {
        // SAFETY: the brush is alive, and the colour is copied.
        unsafe { self.brush.SetColor(&D2D1_COLOR_F { r, g, b, a }) };
    }

    fn keep<T>(&self, result: Result<T>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(e) => {
                self.error.borrow_mut().get_or_insert(e);
                None
            }
        }
    }

    /// One line of text, vertically centred in `area`, cut with an ellipsis if it is too long.
    pub fn text(&self, area: Area, text: &str, style: Type) {
        self.keep(self.write_text(area, text, style, false, false));
    }

    /// Text that wraps, from the top. Returns its height.
    pub fn paragraph(&self, area: Area, text: &str, style: Type) -> f32 {
        self.keep(self.write_text(area, text, style, false, true))
            .unwrap_or(0.0)
    }

    /// An icon of Segoe Fluent Icons, or its Windows 10 predecessor with the same codes.
    pub fn icon(&self, area: Area, code: char, style: Type) {
        self.keep(self.write_text(area, &code.to_string(), style, true, false));
    }

    fn format(&self, style: Type, icon: bool, wrap: bool) -> Result<IDWriteTextFormat> {
        let key = (
            (style.size * self.scale * 16.0) as u32,
            style.weight,
            style.align as u8,
            icon,
            wrap,
        );
        if let Some(format) = self.formats.borrow().get(&key) {
            return Ok(format.clone());
        }
        // Segoe UI Variable and Fluent Icons came with Windows 11.
        let family = match (icon, self.has_new_fonts()) {
            (true, true) => w!("Segoe Fluent Icons"),
            (true, false) => w!("Segoe MDL2 Assets"),
            (false, true) if style.size >= 20.0 => w!("Segoe UI Variable Display"),
            (false, true) => w!("Segoe UI Variable Text"),
            (false, false) => w!("Segoe UI"),
        };
        // SAFETY: names are static strings, and everything else outlives the calls.
        let format = unsafe {
            let format = self.write.CreateTextFormat(
                family,
                None,
                DWRITE_FONT_WEIGHT(style.weight),
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                style.size * self.scale,
                w!("en-us"),
            )?;
            if wrap {
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
                format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR)?;
            } else {
                format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                let sign = self.write.CreateEllipsisTrimmingSign(&format)?;
                let trimming = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                format.SetTrimming(&trimming, &sign)?;
            }
            format.SetTextAlignment(match style.align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            })?;
            format
        };
        self.formats.borrow_mut().insert(key, format.clone());
        Ok(format)
    }

    fn has_new_fonts(&self) -> bool {
        static FOUND: OnceLock<bool> = OnceLock::new();
        *FOUND.get_or_init(|| {
            let (mut fonts, mut index, mut exists) = (None, 0, Default::default());
            // SAFETY: the name is a static string, and the out-pointers are live.
            unsafe {
                self.write
                    .GetSystemFontCollection(&mut fonts, false)
                    .is_ok()
                    && fonts.is_some_and(|f| {
                        f.FindFamilyName(w!("Segoe Fluent Icons"), &mut index, &mut exists)
                            .is_ok()
                    })
                    && exists.as_bool()
            }
        })
    }

    fn write_text(
        &self,
        area: Area,
        text: &str,
        style: Type,
        icon: bool,
        wrap: bool,
    ) -> Result<f32> {
        if text.is_empty() {
            return Ok(0.0);
        }
        let format = self.format(style, icon, wrap)?;
        self.color(style.color);
        let wide = HSTRING::from(text);
        let rect = self.rect(area);
        // SAFETY: everything outlives the calls, and the layout belongs to this factory.
        unsafe {
            let layout = self.write.CreateTextLayout(
                &wide,
                &format,
                (rect.right - rect.left).max(0.0),
                (rect.bottom - rect.top).max(0.0),
            )?;
            // Digits of equal width, so running numbers don't jump.
            let typography = self.write.CreateTypography()?;
            typography.AddFontFeature(DWRITE_FONT_FEATURE {
                nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                parameter: 1,
            })?;
            let range = DWRITE_TEXT_RANGE {
                startPosition: 0,
                length: wide.len() as u32,
            };
            layout.SetTypography(&typography, range)?;
            let at = windows_numerics::Vector2 {
                x: rect.left,
                y: rect.top,
            };
            let options = if wrap {
                D2D1_DRAW_TEXT_OPTIONS_NONE
            } else {
                D2D1_DRAW_TEXT_OPTIONS_CLIP
            };
            self.context
                .DrawTextLayout(at, &layout, &self.brush, options);
            let mut metrics = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut metrics)?;
            Ok(metrics.height / self.scale)
        }
    }

    /// An outline on the inside of `area`.
    pub fn stroke(&self, area: Area, radius: f32, width: f32, color: [f32; 4]) {
        self.color(color);
        let half = width / 2.0;
        let shape = D2D1_ROUNDED_RECT {
            rect: self.rect(Area::new(
                area.x + half,
                area.y + half,
                area.w - width,
                area.h - width,
            )),
            radiusX: radius * self.scale,
            radiusY: radius * self.scale,
        };
        // SAFETY: the shape outlives the call.
        unsafe {
            self.context
                .DrawRoundedRectangle(&shape, &self.brush, width * self.scale, None);
        }
    }

    /// Limits drawing to an area, or removes the limit. Limits don't nest.
    pub fn clip(&self, area: Option<Area>) {
        // SAFETY: the calls are paired by the widgets.
        unsafe {
            match area {
                Some(area) => {
                    let rect = self.rect(area);
                    self.context
                        .PushAxisAlignedClip(&rect, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                }
                None => self.context.PopAxisAlignedClip(),
            }
        }
    }

    /// A picture with rounded corners that covers `area`. The pixels (BGRA) are only read the first
    /// time an `id` is drawn.
    pub fn image(&self, id: u64, area: Area, radius: f32, size: (u32, u32), pixels: &[u8]) {
        self.keep(self.draw_image(id, area, radius, size, pixels));
    }

    fn draw_image(
        &self,
        id: u64,
        area: Area,
        radius: f32,
        (w, h): (u32, u32),
        pixels: &[u8],
    ) -> Result<()> {
        if w == 0 || h == 0 || pixels.len() < (w * h * 4) as usize {
            return Ok(());
        }
        let known = self.images.borrow().get(&id).cloned();
        // SAFETY: the pixels cover the whole bitmap, and everything outlives the calls.
        unsafe {
            let bitmap = match known {
                Some(bitmap) => bitmap,
                None => {
                    let properties = D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    };
                    let target: &ID2D1RenderTarget = &self.context.cast()?;
                    let bitmap = target.CreateBitmap(
                        D2D_SIZE_U {
                            width: w,
                            height: h,
                        },
                        Some(pixels.as_ptr().cast()),
                        w * 4,
                        &properties,
                    )?;
                    let mut images = self.images.borrow_mut();
                    if images.len() > 300 {
                        images.clear();
                    }
                    images.insert(id, bitmap.clone());
                    bitmap
                }
            };
            let target: &ID2D1RenderTarget = &self.context.cast()?;
            let brush = target.CreateBitmapBrush(&bitmap, None, None)?;
            let rect = self.rect(area);
            let (rw, rh) = (rect.right - rect.left, rect.bottom - rect.top);
            let scale = (rw / w as f32).max(rh / h as f32);
            brush.SetTransform(&windows_numerics::Matrix3x2 {
                m11: scale,
                m12: 0.0,
                m21: 0.0,
                m22: scale,
                m31: rect.left + (rw - w as f32 * scale) / 2.0,
                m32: rect.top + (rh - h as f32 * scale) / 2.0,
            });
            let shape = D2D1_ROUNDED_RECT {
                rect,
                radiusX: radius * self.scale,
                radiusY: radius * self.scale,
            };
            self.context.FillRoundedRectangle(&shape, &brush);
        }
        Ok(())
    }

    pub fn fill(&self, area: Area, radius: f32, color: [f32; 4]) {
        self.color(color);
        let shape = D2D1_ROUNDED_RECT {
            rect: self.rect(area),
            radiusX: radius * self.scale,
            radiusY: radius * self.scale,
        };
        // SAFETY: the shape outlives the call.
        unsafe { self.context.FillRoundedRectangle(&shape, &self.brush) };
    }
}
