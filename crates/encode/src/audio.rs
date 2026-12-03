//! AAC encoding.

use crate::{
    Packet,
    encoder::RawFrame,
    error::{Error, Result, check},
};
use ffmpeg_sys_next as ff;
use std::{ffi::c_int, ptr};

pub const AUDIO_RATE: i64 = 48_000;
/// Samples in one AAC packet.
pub const AUDIO_BLOCK: usize = 1024;

/// Encodes 48 kHz stereo. Packet timestamps are in samples.
pub struct AudioEncoder {
    pub(crate) ctx: *mut ff::AVCodecContext,
    track: usize,
}

// SAFETY: the codec context has one owner and is used by one thread at a time.
unsafe impl Send for AudioEncoder {}

impl AudioEncoder {
    /// `track` is the stream its packets belong to; 0 is the video.
    pub fn open(bitrate: i64, track: usize) -> Result<Self> {
        crate::limit_log();
        // SAFETY: the codec is a static FFmpeg object, and the context is checked before use and
        // freed by Drop if a later step fails.
        unsafe {
            let codec = ff::avcodec_find_encoder_by_name(c"aac".as_ptr());
            if codec.is_null() {
                return Err(Error::new(
                    "find AAC encoder",
                    ff::AVERROR_ENCODER_NOT_FOUND,
                ));
            }
            let ctx = ff::avcodec_alloc_context3(codec);
            if ctx.is_null() {
                return Err(Error::out_of_memory("allocate AAC encoder"));
            }
            let encoder = Self { ctx, track };
            let c = &mut *ctx;
            c.sample_rate = AUDIO_RATE as c_int;
            c.sample_fmt = ff::AVSampleFormat::AV_SAMPLE_FMT_FLTP;
            c.bit_rate = bitrate;
            c.time_base = ff::AVRational {
                num: 1,
                den: AUDIO_RATE as c_int,
            };
            c.flags |= ff::AV_CODEC_FLAG_GLOBAL_HEADER as c_int;
            ff::av_channel_layout_default(&mut c.ch_layout, 2);
            check(
                "open AAC encoder",
                ff::avcodec_open2(ctx, codec, ptr::null_mut()),
            )?;
            if c.frame_size as usize != AUDIO_BLOCK {
                return Err(Error::new("use AAC block size", ff::AVERROR_BUG));
            }
            Ok(encoder)
        }
    }

    /// Encodes one block whose first sample has the timestamp `pts`.
    pub fn send(&mut self, samples: &[[f32; 2]], pts: i64) -> Result<()> {
        if samples.len() != AUDIO_BLOCK {
            return Err(Error::new("encode audio", ff::AVERROR(ff::EINVAL)));
        }
        let frame = RawFrame::new()?;
        // SAFETY: the frame gets two planes of AUDIO_BLOCK floats, which is what is written.
        unsafe {
            let f = &mut *frame.0;
            f.format = ff::AVSampleFormat::AV_SAMPLE_FMT_FLTP as c_int;
            f.sample_rate = AUDIO_RATE as c_int;
            f.nb_samples = AUDIO_BLOCK as c_int;
            f.pts = pts;
            check(
                "set audio layout",
                ff::av_channel_layout_copy(&mut f.ch_layout, &(*self.ctx).ch_layout),
            )?;
            check("allocate audio", ff::av_frame_get_buffer(frame.0, 0))?;
            for channel in 0..2 {
                let plane =
                    std::slice::from_raw_parts_mut(f.data[channel].cast::<f32>(), AUDIO_BLOCK);
                for (target, sample) in plane.iter_mut().zip(samples) {
                    *target = sample[channel];
                }
            }
            check("encode audio", ff::avcodec_send_frame(self.ctx, frame.0))?;
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<()> {
        // SAFETY: ctx is open; a null frame starts draining.
        check("finish audio", unsafe {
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
        check("receive audio", code)?;
        // SAFETY: the packet is live and nobody else has it yet.
        unsafe { (*packet.0).stream_index = self.track as c_int };
        Ok(Some(packet))
    }
}

impl Drop for AudioEncoder {
    fn drop(&mut self) {
        // SAFETY: the context is owned by self and freed once.
        unsafe { ff::avcodec_free_context(&mut self.ctx) };
    }
}
