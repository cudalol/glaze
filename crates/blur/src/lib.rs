//! Motion blur by blending frames, with the settings of f0e's blur and of Smoothie.

mod config;
mod render;
pub mod weights;

pub use config::{Config, DEFAULT};
pub use render::{Info, Job, Progress, Tools, render, split};
