//! Safe wrappers around FFmpeg's hardware encoders and Matroska writer.
//!
//! All FFmpeg calls in the workspace live in this crate.

use std::{
    ffi::{CStr, c_char},
    sync::Once,
};

mod audio;
mod encoder;
mod error;
mod pacer;
mod probe;
mod writer;

pub use audio::{AUDIO_BLOCK, AUDIO_RATE, AudioEncoder};
pub use encoder::{
    Backend, Codec, EncoderConfig, FramePool, HwFrame, Packet, RateControl, VideoEncoder,
};
pub use error::{Error, Result};
pub use pacer::{Pacer, Pick};
pub use probe::{throughput, try_encoder};
pub use writer::{Container, FileWriter, StreamInfo, Streams, frames_to_samples};

/// FFmpeg's software encoders describe themselves at length by default. Only warnings are useful.
pub(crate) fn limit_log() {
    // SVT-AV1 has its own log, controlled by an environment variable it reads through the C
    // runtime. Rust's `set_var` doesn't reach that copy of the environment.
    windows::core::link!("ucrtbase.dll" "C" fn _putenv_s(name: *const c_char, value: *const c_char) -> i32);
    static ONCE: Once = Once::new();
    // SAFETY: setting the level only sets an atomic, and both strings are NUL-terminated.
    ONCE.call_once(|| unsafe {
        ffmpeg_sys_next::av_log_set_level(ffmpeg_sys_next::AV_LOG_WARNING);
        _putenv_s(c"SVT_LOG".as_ptr(), c"0".as_ptr());
    });
}

pub fn ffmpeg_version() -> String {
    // SAFETY: returns a static NUL-terminated string.
    let text = unsafe { CStr::from_ptr(ffmpeg_sys_next::av_version_info()) };
    text.to_string_lossy().into_owned()
}
