use ffmpeg_sys_next as ff;
use std::{ffi::CStr, fmt};

#[derive(Debug)]
pub struct Error {
    what: &'static str,
    code: i32,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub(crate) fn new(what: &'static str, code: i32) -> Self {
        Self { what, code }
    }

    pub(crate) fn out_of_memory(what: &'static str) -> Self {
        Self::new(what, ff::AVERROR(ff::ENOMEM))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut text = [0; 256];
        // SAFETY: the buffer is valid for its length and FFmpeg always NUL-terminates it.
        let text = unsafe {
            ff::av_strerror(self.code, text.as_mut_ptr(), text.len());
            CStr::from_ptr(text.as_ptr())
        };
        write!(f, "{}: {}", self.what, text.to_string_lossy())
    }
}

impl std::error::Error for Error {}

pub(crate) fn check(what: &'static str, code: i32) -> Result<i32> {
    if code < 0 {
        Err(Error::new(what, code))
    } else {
        Ok(code)
    }
}
