use crate::{
    AUDIO_RATE, AudioEncoder, Packet, VideoEncoder,
    error::{Error, Result, check},
};
use ffmpeg_sys_next as ff;
use std::{ffi::CString, path::Path, ptr, sync::Arc};

/// Everything a file contains: the video first, then the audio tracks.
pub type Streams = Arc<Vec<StreamInfo>>;

/// Where frame `frame` starts on an audio track that starts together with the video.
pub fn frames_to_samples(frame: i64, fps: i64) -> i64 {
    (i128::from(frame) * i128::from(AUDIO_RATE) / i128::from(fps.max(1))) as i64
}

/// Codec parameters for one output stream, detached from the encoder.
pub struct StreamInfo {
    params: *mut ff::AVCodecParameters,
    time_base: ff::AVRational,
    frame_rate: ff::AVRational,
    /// Shown by players that let you choose an audio track.
    title: Option<CString>,
}

// SAFETY: the parameters are never changed after `of` returns.
unsafe impl Send for StreamInfo {}
// SAFETY: as above; every shared use only reads them.
unsafe impl Sync for StreamInfo {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Container {
    Mp4,
    Mkv,
    Mov,
}

impl StreamInfo {
    pub fn of(encoder: &VideoEncoder) -> Result<Self> {
        // SAFETY: the encoder context is open; params is checked before use and owned by Self.
        unsafe {
            let info = Self {
                params: ff::avcodec_parameters_alloc(),
                time_base: (*encoder.ctx).time_base,
                frame_rate: (*encoder.ctx).framerate,
                title: None,
            };
            if info.params.is_null() {
                return Err(Error::out_of_memory("allocate stream parameters"));
            }
            check(
                "copy stream parameters",
                ff::avcodec_parameters_from_context(info.params, encoder.ctx),
            )?;
            Ok(info)
        }
    }
}

impl StreamInfo {
    pub fn audio(encoder: &AudioEncoder, title: &str) -> Result<Self> {
        // SAFETY: the encoder context is open; params is checked before use and owned by Self.
        unsafe {
            let info = Self {
                params: ff::avcodec_parameters_alloc(),
                time_base: (*encoder.ctx).time_base,
                frame_rate: ff::AVRational { num: 0, den: 1 },
                title: CString::new(title).ok(),
            };
            if info.params.is_null() {
                return Err(Error::out_of_memory("allocate stream parameters"));
            }
            check(
                "copy stream parameters",
                ff::avcodec_parameters_from_context(info.params, encoder.ctx),
            )?;
            // Files never contain the encoder's start-up block: they begin in the middle of its
            // output. Players would otherwise cut off real audio.
            (*info.params).initial_padding = 0;
            Ok(info)
        }
    }
}

impl Drop for StreamInfo {
    fn drop(&mut self) {
        // SAFETY: owned by self and freed once.
        unsafe { ff::avcodec_parameters_free(&mut self.params) };
    }
}

/// Writes one video stream and any audio to a file that stays playable if the app dies part-way.
///
/// MP4 and MOV are written in fragments and turned into ordinary files by `finish`. `delay_moov`
/// waits for the first fragment, because audio that starts later than the video loses its offset
/// otherwise.
pub struct FileWriter {
    ctx: *mut ff::AVFormatContext,
    streams: Streams,
    /// The first video packet's timestamp in frames. Every track starts there, so they stay in
    /// sync.
    origin: Option<i64>,
    finished: bool,
}

// SAFETY: the format context has one owner and is used by one thread at a time.
unsafe impl Send for FileWriter {}

impl FileWriter {
    pub fn create(path: &Path, streams: Streams, container: Container) -> Result<Self> {
        let invalid = || Error::new("output path", ff::AVERROR(ff::EINVAL));
        // FFmpeg takes UTF-8 paths on Windows.
        let url = CString::new(path.to_str().ok_or_else(invalid)?).map_err(|_| invalid())?;
        let mut writer = Self {
            ctx: ptr::null_mut(),
            streams,
            origin: None,
            finished: true, // nothing to finalise until the header is written
        };
        let (format, option, value) = match container {
            Container::Mp4 => (
                c"mp4",
                c"movflags",
                c"+hybrid_fragmented+frag_keyframe+delay_moov",
            ),
            Container::Mov => (
                c"mov",
                c"movflags",
                c"+hybrid_fragmented+frag_keyframe+delay_moov",
            ),
            // Short clusters limit what a crash can cut off.
            Container::Mkv => (c"matroska", c"cluster_time_limit", c"1000"),
        };
        // SAFETY: every pointer is checked by FFmpeg's return code before it is used, and Drop
        // releases whatever was created when a later step fails.
        unsafe {
            check(
                "create muxer",
                ff::avformat_alloc_output_context2(
                    &mut writer.ctx,
                    ptr::null(),
                    format.as_ptr(),
                    url.as_ptr(),
                ),
            )?;
            for source in writer.streams.iter() {
                add_stream(writer.ctx, source, container)?;
            }
            // Hand data to the OS after each packet, so a crash loses almost nothing.
            (*writer.ctx).flags |= ff::AVFMT_FLAG_FLUSH_PACKETS;
            check(
                "open output file",
                ff::avio_open(&mut (*writer.ctx).pb, url.as_ptr(), ff::AVIO_FLAG_WRITE),
            )?;
            let mut options = ptr::null_mut();
            ff::av_dict_set(&mut options, option.as_ptr(), value.as_ptr(), 0);
            let code = ff::avformat_write_header(writer.ctx, &mut options);
            ff::av_dict_free(&mut options);
            check("write file header", code)?;
        }
        writer.finished = false;
        Ok(writer)
    }

    /// Video and audio packets have to arrive roughly in the order of their times. Audio from before
    /// the first video packet is left out.
    pub fn write(&mut self, packet: Packet) -> Result<()> {
        let track = packet.track();
        let Some(source) = self.streams.get(track) else {
            return Err(Error::new("write packet", ff::AVERROR(ff::EINVAL)));
        };
        let start = if track == 0 {
            *self.origin.get_or_insert(packet.pts())
        } else {
            let Some(origin) = self.origin else {
                return Ok(());
            };
            frames_to_samples(origin, i64::from(self.streams[0].time_base.den))
        };
        if packet.pts() < start {
            return Ok(());
        }
        // SAFETY: the header is written, the stream exists because every entry of `streams` was
        // added, and the packet is live. FFmpeg takes over the packet's data reference and leaves
        // it blank.
        unsafe {
            let stream = *(*self.ctx).streams.add(track);
            (*packet.0).pts -= start;
            (*packet.0).dts -= start;
            if (*packet.0).duration == 0 {
                (*packet.0).duration = 1;
            }
            ff::av_packet_rescale_ts(packet.0, source.time_base, (*stream).time_base);
            check(
                "write packet",
                ff::av_interleaved_write_frame(self.ctx, packet.0),
            )?;
        }
        Ok(())
    }

    /// Writes the index and closes the file, reporting errors that Drop would hide.
    pub fn finish(mut self) -> Result<()> {
        self.finished = true;
        // SAFETY: the header was written and the trailer is written only once.
        unsafe {
            check("finish file", ff::av_write_trailer(self.ctx))?;
            check("close file", ff::avio_closep(&mut (*self.ctx).pb))?;
        }
        Ok(())
    }
}

impl Drop for FileWriter {
    fn drop(&mut self) {
        if self.ctx.is_null() {
            return;
        }
        // SAFETY: the context is owned by self; closing an already closed pb is a no-op.
        unsafe {
            if !self.finished {
                ff::av_write_trailer(self.ctx);
            }
            ff::avio_closep(&mut (*self.ctx).pb);
            ff::avformat_free_context(self.ctx);
        }
    }
}

/// Adds one stream to a file whose header isn't written yet.
///
/// # Safety
/// `ctx` has to be a live output context.
unsafe fn add_stream(
    ctx: *mut ff::AVFormatContext,
    source: &StreamInfo,
    container: Container,
) -> Result<()> {
    // SAFETY: the caller guarantees `ctx`; the new stream is checked before use and belongs to it.
    unsafe {
        let stream = ff::avformat_new_stream(ctx, ptr::null());
        if stream.is_null() {
            return Err(Error::out_of_memory("create stream"));
        }
        check(
            "set stream parameters",
            ff::avcodec_parameters_copy((*stream).codecpar, source.params),
        )?;
        let params = (*stream).codecpar;
        if container != Container::Mkv && (*params).codec_id == ff::AVCodecID::AV_CODEC_ID_HEVC {
            // Apple players and many editors only accept HEVC tagged hvc1.
            (*params).codec_tag = u32::from_le_bytes(*b"hvc1");
        }
        (*stream).time_base = source.time_base;
        (*stream).avg_frame_rate = source.frame_rate;
        if (*params).codec_type == ff::AVMediaType::AVMEDIA_TYPE_AUDIO && (*stream).index == 1 {
            (*stream).disposition |= ff::AV_DISPOSITION_DEFAULT;
        }
        if let Some(title) = &source.title {
            // MP4 and MOV keep the name in the handler, Matroska in the title.
            for key in [c"title", c"handler_name"] {
                check(
                    "name audio track",
                    ff::av_dict_set(&mut (*stream).metadata, key.as_ptr(), title.as_ptr(), 0),
                )?;
            }
        }
    }
    Ok(())
}
