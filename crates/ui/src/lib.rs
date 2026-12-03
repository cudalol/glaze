//! ASCII cell renderer, widgets and startup animation.

mod atlas;
pub mod glass;
pub mod grid;
pub mod kit;
mod render;

pub use atlas::Metrics;
pub use grid::{Big, Cell, Color, Grid, Rect, Style, ink};
pub use render::{Picture, Renderer, Scene, Sprite};
