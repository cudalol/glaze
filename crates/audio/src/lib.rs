//! Audio from the system, inputs and single programs, on one timeline and mixed into tracks.

mod capture;
mod device;
mod lane;

pub use capture::{Capture, Input, Kind};
pub use device::{inputs, now, playing_apps};
pub use lane::{RATE, Sample, position};
