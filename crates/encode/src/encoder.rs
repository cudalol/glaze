use crate::error::{Error, Result, check};
use ffmpeg_sys_next as ff;
use std::{
    ffi::{CStr, CString, c_int},
    ptr,
};
use windows::{
    Win32::Graphics::{
        Direct3D11::{D3D11_BIND_RENDER_TARGET, ID3D11Device, ID3D11Texture2D},
        Dxgi::IDXGIDevice,
    },
    core::Interface,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RateControl {
    Cbr,
    /// Peaks of 1.5 times the target bitrate are allowed.
    Vbr,
    /// Constant quality, 1 (best) to 51. The bitrate is ignored.
    Quality(u32),
}

#[derive(Clone, Copy, Debug)]
pub struct EncoderConfig {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: i64,
    pub rate_control: RateControl,
}

/// Which encoder to use. Hardware encoders have to belong to the GPU that captured the frames.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    QuickSync,
    Nvenc,
    Amf,
    /// Runs on the CPU, so every frame is copied out of GPU memory.
    Software,
}

impl Backend {
    /// The hardware encoder of the GPU behind `device`, if its maker has one.
    pub fn for_device(device: &ID3D11Device) -> windows::core::Result<Option<Self>> {
        // SAFETY: plain COM calls on a live device.
        let vendor = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()? }.VendorId;
        Ok(match vendor {
            0x8086 => Some(Self::QuickSync),
            0x10DE => Some(Self::Nvenc),
            0x1002 => Some(Self::Amf),
            _ => None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::QuickSync => "Intel Quick Sync",
            Self::Nvenc => "NVIDIA NVENC",
            Self::Amf => "AMD AMF",
            Self::Software => "software encoding",
        }
    }
}

/// Owned `AVBufferRef`.
struct Buffer(*mut ff::AVBufferRef);

// SAFETY: AVBufferRef reference counts are atomic, and the contexts behind them are only
// changed before they are shared.
unsafe impl Send for Buffer {}

impl Buffer {
    fn try_clone(&self) -> Result<Self> {
        // SAFETY: self.0 is a live reference.
        let copy = unsafe { ff::av_buffer_ref(self.0) };
        if copy.is_null() {
            Err(Error::out_of_memory("reference buffer"))
        } else {
            Ok(Self(copy))
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: the reference is owned by self and released once.
        unsafe { ff::av_buffer_unref(&mut self.0) };
    }
}

/// Owned `AVFrame`.
pub(crate) struct RawFrame(pub(crate) *mut ff::AVFrame);

impl RawFrame {
    pub(crate) fn new() -> Result<Self> {
        // SAFETY: no preconditions.
        let frame = unsafe { ff::av_frame_alloc() };
        if frame.is_null() {
            Err(Error::out_of_memory("allocate frame"))
        } else {
            Ok(Self(frame))
        }
    }
}

impl Drop for RawFrame {
    fn drop(&mut self) {
        // SAFETY: the frame is owned by self and freed once.
        unsafe { ff::av_frame_free(&mut self.0) };
    }
}

/// An NV12 texture from the encoder's pool. Dropping it returns it to the pool.
pub struct HwFrame(RawFrame);

// SAFETY: the frame has one owner, and the D3D11 device behind it is multithread-protected.
unsafe impl Send for HwFrame {}

impl HwFrame {
    pub fn texture(&self) -> Option<&ID3D11Texture2D> {
        // SAFETY: for AV_PIX_FMT_D3D11, data[0] is the ID3D11Texture2D pointer, and the frame
        // keeps it alive for as long as the borrow lasts.
        unsafe { ID3D11Texture2D::from_raw_borrowed(&*(&raw const (*self.0.0).data[0]).cast()) }
    }
}

/// Hands out NV12 textures the hardware encoder can read without a copy. The pool grows on
/// demand and reuses returned textures, so callers must bound how many frames they hold.
pub struct FramePool(Buffer);

impl FramePool {
    pub fn get(&self) -> Result<HwFrame> {
        let frame = RawFrame::new()?;
        // SAFETY: both pointers are live; the pool is initialised.
        check("get pool frame", unsafe {
            ff::av_hwframe_get_buffer(self.0.0, frame.0, 0)
        })?;
        Ok(HwFrame(frame))
    }
}

/// One encoded packet, timestamped in frames for video and in samples for audio.
pub struct Packet(pub(crate) *mut ff::AVPacket);

// SAFETY: the packet has one owner and its data is reference counted.
unsafe impl Send for Packet {}

impl Packet {
    pub(crate) fn new() -> Result<Self> {
        // SAFETY: no preconditions.
        let packet = unsafe { ff::av_packet_alloc() };
        if packet.is_null() {
            Err(Error::out_of_memory("allocate packet"))
        } else {
            Ok(Self(packet))
        }
    }

    /// Copies the data into a buffer of its own size. Quick Sync reserves several megabytes per
    /// packet, which added up to 8.8 GB for a 30 s replay buffer.
    fn compact(self) -> Result<Self> {
        let copy = Self::new()?;
        // SAFETY: both packets are live, and the new buffer holds exactly `size` bytes.
        unsafe {
            check("copy packet", ff::av_new_packet(copy.0, (*self.0).size))?;
            ptr::copy_nonoverlapping((*self.0).data, (*copy.0).data, self.size());
            check("copy packet", ff::av_packet_copy_props(copy.0, self.0))?;
        }
        Ok(copy)
    }

    /// Another handle to the same encoded data; the data itself is not copied.
    pub fn try_clone(&self) -> Result<Self> {
        // SAFETY: the packet is live. Encoder output is reference counted.
        let copy = unsafe { ff::av_packet_clone(self.0) };
        if copy.is_null() {
            Err(Error::out_of_memory("reference packet"))
        } else {
            Ok(Self(copy))
        }
    }

    /// Which stream it belongs to; 0 is the video.
    pub fn track(&self) -> usize {
        // SAFETY: the packet is live.
        unsafe { (*self.0).stream_index as usize }
    }

    /// Timestamp in frames or samples.
    pub fn pts(&self) -> i64 {
        // SAFETY: the packet is live.
        unsafe { (*self.0).pts }
    }

    pub fn size(&self) -> usize {
        // SAFETY: the packet is live.
        unsafe { (*self.0).size as usize }
    }

    pub fn is_key(&self) -> bool {
        // SAFETY: the packet is live.
        unsafe { (*self.0).flags & ff::AV_PKT_FLAG_KEY != 0 }
    }
}

impl Drop for Packet {
    fn drop(&mut self) {
        // SAFETY: the packet is owned by self and freed once.
        unsafe { ff::av_packet_free(&mut self.0) };
    }
}

/// Hardware encoder fed with D3D11 textures.
pub struct VideoEncoder {
    pub(crate) ctx: *mut ff::AVCodecContext,
    /// Quick Sync's view of the frame pool. NVENC and AMF take the D3D11 textures directly.
    qsv_frames: Option<Buffer>,
    backend: Backend,
    name: &'static CStr,
}

// SAFETY: the codec context has one owner and is used by one thread at a time.
unsafe impl Send for VideoEncoder {}

impl VideoEncoder {
    /// Opens the encoder on `device` and returns the frame pool that feeds it.
    pub fn open(
        backend: Backend,
        device: &ID3D11Device,
        config: &EncoderConfig,
    ) -> Result<(Self, FramePool)> {
        crate::limit_log();
        let d3d_device = wrap_device(device)?;
        let d3d_frames = create_pool(&d3d_device, config)?;

        let (qsv_frames, pix_fmt) = match backend {
            Backend::QuickSync => (
                Some(share_with_qsv(&d3d_device, &d3d_frames)?),
                ff::AVPixelFormat::AV_PIX_FMT_QSV,
            ),
            Backend::Nvenc | Backend::Amf => (None, ff::AVPixelFormat::AV_PIX_FMT_D3D11),
            Backend::Software if config.codec == Codec::H264 => {
                (None, ff::AVPixelFormat::AV_PIX_FMT_NV12)
            }
            Backend::Software => (None, ff::AVPixelFormat::AV_PIX_FMT_YUV420P),
        };

        let name = match (backend, config.codec) {
            (Backend::QuickSync, Codec::H264) => c"h264_qsv",
            (Backend::QuickSync, Codec::Hevc) => c"hevc_qsv",
            (Backend::Nvenc, Codec::H264) => c"h264_nvenc",
            (Backend::Nvenc, Codec::Hevc) => c"hevc_nvenc",
            (Backend::QuickSync, Codec::Av1) => c"av1_qsv",
            (Backend::Nvenc, Codec::Av1) => c"av1_nvenc",
            (Backend::Amf, Codec::H264) => c"h264_amf",
            (Backend::Amf, Codec::Hevc) => c"hevc_amf",
            (Backend::Amf, Codec::Av1) => c"av1_amf",
            (Backend::Software, Codec::H264) => c"libx264",
            (Backend::Software, Codec::Hevc) => c"libx265",
            (Backend::Software, Codec::Av1) => c"libsvtav1",
        };
        // SAFETY: the name is NUL-terminated.
        let codec = unsafe { ff::avcodec_find_encoder_by_name(name.as_ptr()) };
        if codec.is_null() {
            return Err(Error::new("find encoder", ff::AVERROR_ENCODER_NOT_FOUND));
        }
        // SAFETY: the codec is a static FFmpeg object.
        let ctx = unsafe { ff::avcodec_alloc_context3(codec) };
        if ctx.is_null() {
            return Err(Error::out_of_memory("allocate encoder"));
        }
        // From here Drop frees the context if anything fails.
        let encoder = Self {
            ctx,
            qsv_frames,
            backend,
            name,
        };
        let frames_ref = encoder
            .qsv_frames
            .as_ref()
            .unwrap_or(&d3d_frames)
            .try_clone()?;
        // SAFETY: ctx is live and not open yet, so its fields may be set. Ownership of the
        // frames reference moves to the context, which frees it.
        unsafe {
            let c = &mut *ctx;
            c.width = config.width as c_int;
            c.height = config.height as c_int;
            c.time_base = ff::AVRational {
                num: 1,
                den: config.fps as c_int,
            };
            c.framerate = ff::AVRational {
                num: config.fps as c_int,
                den: 1,
            };
            c.pix_fmt = pix_fmt;
            c.color_range = ff::AVColorRange::AVCOL_RANGE_MPEG;
            c.colorspace = ff::AVColorSpace::AVCOL_SPC_BT709;
            c.color_primaries = ff::AVColorPrimaries::AVCOL_PRI_BT709;
            c.color_trc = ff::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
            c.chroma_sample_location = ff::AVChromaLocation::AVCHROMA_LOC_LEFT;
            let peak = match config.rate_control {
                RateControl::Cbr => Some(config.bitrate),
                RateControl::Vbr => Some(config.bitrate * 3 / 2),
                RateControl::Quality(_) => None,
            };
            // SVT-AV1 has no variable bitrate in low delay mode. An equal peak means constant.
            let svt = backend == Backend::Software && config.codec == Codec::Av1;
            c.bit_rate = peak.map_or(0, |_| config.bitrate);
            if let Some(peak) = peak {
                c.rc_max_rate = if svt { config.bitrate } else { peak };
                c.rc_buffer_size = (config.bitrate * 2).min(i64::from(c_int::MAX)) as c_int;
            }
            if let (Backend::QuickSync, RateControl::Quality(q)) = (backend, config.rate_control) {
                c.global_quality = q as c_int;
            }
            // One keyframe per second keeps replay clips accurate to a second.
            c.gop_size = config.fps as c_int;
            c.max_b_frames = 0;
            c.flags |= ff::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
            if backend != Backend::Software {
                c.hw_frames_ctx = frames_ref.0;
                std::mem::forget(frames_ref);
            }
            for (option, value) in options(backend, config) {
                let value = CString::new(value)
                    .map_err(|_| Error::new("set encoder option", ff::AVERROR(ff::EINVAL)))?;
                check(
                    "set encoder option",
                    ff::av_opt_set(c.priv_data, option.as_ptr(), value.as_ptr(), 0),
                )?;
            }
            check(
                "open encoder",
                ff::avcodec_open2(ctx, codec, ptr::null_mut()),
            )?;
        }
        Ok((encoder, FramePool(d3d_frames)))
    }

    pub fn name(&self) -> &'static str {
        self.name.to_str().unwrap_or_default()
    }

    /// Encodes `frame` at `pts` (in frames). The same frame may be sent more than once.
    pub fn send(&mut self, frame: &HwFrame, pts: i64) -> Result<()> {
        let mut input = RawFrame::new()?;
        // SAFETY: both frames are live, and `frame` is from the pool this encoder was opened
        // with. `input` holds its own reference to the texture, or its own copy of the picture.
        unsafe {
            if let Some(qsv_frames) = &self.qsv_frames {
                (*input.0).format = ff::AVPixelFormat::AV_PIX_FMT_QSV as c_int;
                (*input.0).hw_frames_ctx = ff::av_buffer_ref(qsv_frames.0);
                check(
                    "map frame to Quick Sync",
                    ff::av_hwframe_map(input.0, frame.0.0, ff::AV_HWFRAME_MAP_DIRECT as c_int),
                )?;
            } else if self.backend == Backend::Software {
                (*input.0).format = ff::AVPixelFormat::AV_PIX_FMT_NV12 as c_int;
                check(
                    "copy frame to memory",
                    ff::av_hwframe_transfer_data(input.0, frame.0.0, 0),
                )?;
                if (*self.ctx).pix_fmt == ff::AVPixelFormat::AV_PIX_FMT_YUV420P {
                    input = planar(&input)?;
                }
            } else {
                check("reference frame", ff::av_frame_ref(input.0, frame.0.0))?;
            }
            (*input.0).width = (*self.ctx).width;
            (*input.0).height = (*self.ctx).height;
            (*input.0).pts = pts;
            check("encode frame", ff::avcodec_send_frame(self.ctx, input.0))?;
        }
        Ok(())
    }

    /// Tells the encoder no more frames are coming; keep calling `receive` until `None`.
    pub fn finish(&mut self) -> Result<()> {
        // SAFETY: ctx is open; a null frame starts draining.
        check("finish encoding", unsafe {
            ff::avcodec_send_frame(self.ctx, ptr::null())
        })?;
        Ok(())
    }

    /// `None` when the encoder needs more input, or is fully drained.
    pub fn receive(&mut self) -> Result<Option<Packet>> {
        let packet = Packet::new()?;
        // SAFETY: both pointers are live and ctx is open.
        let code = unsafe { ff::avcodec_receive_packet(self.ctx, packet.0) };
        if code == ff::AVERROR(ff::EAGAIN) || code == ff::AVERROR_EOF {
            return Ok(None);
        }
        check("receive packet", code)?;
        Ok(Some(packet.compact()?))
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        // SAFETY: the context is owned by self and freed once.
        unsafe { ff::avcodec_free_context(&mut self.ctx) };
    }
}

/// Encoder settings that have no field of their own in FFmpeg's codec context.
fn options(backend: Backend, config: &EncoderConfig) -> Vec<(&'static CStr, String)> {
    let mut list: Vec<(&CStr, String)> = Vec::new();
    let mut set = |name, value: &str| list.push((name, value.into()));
    match (backend, config.rate_control) {
        (Backend::QuickSync, _) => set(c"preset", "veryfast"),
        (Backend::Nvenc, rate) => {
            // p4 is NVENC's middle preset.
            set(c"preset", "p4");
            set(c"tune", "hq");
            set(
                c"rc",
                if rate == RateControl::Cbr {
                    "cbr"
                } else {
                    "vbr"
                },
            );
            if let RateControl::Quality(q) = rate {
                set(c"cq", &q.to_string());
            }
        }
        // AMF was never run: no AMD GPU was available.
        (Backend::Amf, rate) => {
            set(c"usage", "transcoding");
            set(c"quality", "balanced");
            match rate {
                RateControl::Cbr => set(c"rc", "cbr"),
                RateControl::Vbr => set(c"rc", "vbr_peak"),
                RateControl::Quality(q) => {
                    // AV1 counts quantisers from 0 to 255 instead of 0 to 51.
                    let scale = if config.codec == Codec::Av1 { 5 } else { 1 };
                    set(c"rc", "cqp");
                    set(c"qp_i", &(q * scale).to_string());
                    set(c"qp_p", &(q * scale).to_string());
                }
            }
        }
        (Backend::Software, rate) => {
            match config.codec {
                Codec::H264 => set(c"preset", "veryfast"),
                Codec::Hevc => {
                    set(c"preset", "ultrafast");
                    set(c"x265-params", "log-level=error");
                }
                Codec::Av1 => {
                    set(c"preset", "10");
                    // Low delay: packets come out in the order frames went in.
                    set(c"svtav1-params", "pred-struct=1:rtc=1");
                }
            }
            if let RateControl::Quality(q) = rate {
                set(c"crf", &q.to_string());
            }
        }
    }
    list
}

/// Converts NV12 to planar 4:2:0 by splitting the colour plane.
fn planar(nv12: &RawFrame) -> Result<RawFrame> {
    let out = RawFrame::new()?;
    // SAFETY: `nv12` is a software frame with two planes. `out` gets buffers for the same size,
    // and rows are only accessed within the visible width, which both line sizes cover.
    unsafe {
        let (from, to) = (&*nv12.0, &mut *out.0);
        (to.format, to.width, to.height) = (
            ff::AVPixelFormat::AV_PIX_FMT_YUV420P as c_int,
            from.width,
            from.height,
        );
        check("allocate frame", ff::av_frame_get_buffer(out.0, 0))?;
        let (width, height) = (from.width as usize, from.height as usize);
        let row = |plane: usize, y: usize| {
            from.data[plane].offset(y as isize * from.linesize[plane] as isize)
        };
        for y in 0..height {
            let target = to.data[0].offset(y as isize * to.linesize[0] as isize);
            ptr::copy_nonoverlapping(row(0, y), target, width);
        }
        for y in 0..height / 2 {
            let uv = std::slice::from_raw_parts(row(1, y), width & !1);
            let u = to.data[1].offset(y as isize * to.linesize[1] as isize);
            let v = to.data[2].offset(y as isize * to.linesize[2] as isize);
            let u = std::slice::from_raw_parts_mut(u, width / 2);
            let v = std::slice::from_raw_parts_mut(v, width / 2);
            for ((pair, u), v) in uv.as_chunks::<2>().0.iter().zip(u).zip(v) {
                (*u, *v) = (pair[0], pair[1]);
            }
        }
    }
    Ok(out)
}

fn wrap_device(device: &ID3D11Device) -> Result<Buffer> {
    // SAFETY: the new context is checked before use. FFmpeg takes over one COM reference to the
    // device, which is why a clone is handed over with into_raw.
    unsafe {
        let buffer = Buffer(ff::av_hwdevice_ctx_alloc(
            ff::AVHWDeviceType::AV_HWDEVICE_TYPE_D3D11VA,
        ));
        if buffer.0.is_null() {
            return Err(Error::out_of_memory("allocate D3D11 device context"));
        }
        let ctx = (*buffer.0).data.cast::<ff::AVHWDeviceContext>();
        let d3d = (*ctx).hwctx.cast::<ff::AVD3D11VADeviceContext>();
        (*d3d).device = device.clone().into_raw().cast();
        check("share D3D11 device", ff::av_hwdevice_ctx_init(buffer.0))?;
        Ok(buffer)
    }
}

fn create_pool(device: &Buffer, config: &EncoderConfig) -> Result<Buffer> {
    // SAFETY: the new context is checked before use and filled in before init.
    unsafe {
        let buffer = Buffer(ff::av_hwframe_ctx_alloc(device.0));
        if buffer.0.is_null() {
            return Err(Error::out_of_memory("allocate frame pool"));
        }
        let ctx = (*buffer.0).data.cast::<ff::AVHWFramesContext>();
        (*ctx).format = ff::AVPixelFormat::AV_PIX_FMT_D3D11;
        (*ctx).sw_format = ff::AVPixelFormat::AV_PIX_FMT_NV12;
        // Quick Sync needs surfaces aligned to 16; the visible size is set on the encoder.
        (*ctx).width = config.width.next_multiple_of(16) as c_int;
        (*ctx).height = config.height.next_multiple_of(16) as c_int;
        // 0 = separate textures. Intel's driver rejects NV12 render targets in texture arrays.
        (*ctx).initial_pool_size = 0;
        let d3d = (*ctx).hwctx.cast::<ff::AVD3D11VAFramesContext>();
        (*d3d).BindFlags = D3D11_BIND_RENDER_TARGET.0 as _;
        check("create frame pool", ff::av_hwframe_ctx_init(buffer.0))?;
        Ok(buffer)
    }
}

/// Lets Quick Sync read the D3D11 textures of `d3d_frames` without a copy.
fn share_with_qsv(d3d_device: &Buffer, d3d_frames: &Buffer) -> Result<Buffer> {
    let mut qsv_device = Buffer(ptr::null_mut());
    // SAFETY: the source device is initialised; on success we own the new reference.
    check("open Quick Sync", unsafe {
        ff::av_hwdevice_ctx_create_derived(
            &mut qsv_device.0,
            ff::AVHWDeviceType::AV_HWDEVICE_TYPE_QSV,
            d3d_device.0,
            0,
        )
    })?;
    use_fresh_loader(&qsv_device);
    let mut qsv_frames = Buffer(ptr::null_mut());
    // SAFETY: both source contexts are initialised and on the same D3D11 device.
    check("share textures with Quick Sync", unsafe {
        ff::av_hwframe_ctx_create_derived(
            &mut qsv_frames.0,
            ff::AVPixelFormat::AV_PIX_FMT_QSV,
            qsv_device.0,
            d3d_frames.0,
            ff::AV_HWFRAME_MAP_DIRECT as c_int,
        )
    })?;
    Ok(qsv_frames)
}

/// Makes the encoder create its own oneVPL loader.
///
/// With Intel's older Media SDK runtime (API 1.35, UHD 620), opening a second session from the
/// device's loader fails with MFX_ERR_NOT_FOUND. FFmpeg's own command line fails the same way.
/// shortcut: the old loader is leaked, a small one-off per recording; drop this when FFmpeg
/// fixes it.
fn use_fresh_loader(device: &Buffer) {
    // SAFETY: the device is an initialised QSV context, so hwctx points to AVQSVDeviceContext.
    // FFmpeg treats a null loader as "none yet".
    unsafe {
        let ctx = (*device.0).data.cast::<ff::AVHWDeviceContext>();
        (*(*ctx).hwctx.cast::<ff::AVQSVDeviceContext>()).loader = ptr::null_mut();
    }
}
