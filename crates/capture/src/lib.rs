//! Monitor and window capture, and GPU colour conversion.
//!
//! The WGC setup follows OBS Studio's `libobs-winrt/winrt-capture.cpp` (GPL-2.0-or-later).

mod convert;
mod cursor;
mod dxgi;
mod gpu;
mod source;
mod timing;
mod wgc;

pub use convert::Converter;
pub use gpu::{Gpu, Monitor, monitors};
pub use source::{Source, Window, best_match, fullscreen, windows};
pub use timing::{Deadline, now_100ns};
pub use wgc::{Capture, Frame, Method, Options};
