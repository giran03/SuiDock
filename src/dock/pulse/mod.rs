//! The music pulse: light on the dock's glass that follows the sound. `level` turns what
//! is heard into how strongly to light, `color` says in which colours, and `draw` paints
//! that along the glass's own `outline`. The dock and Customize's preview share all four,
//! so the preview cannot drift from the real thing.

pub mod away;
pub mod color;
mod draw;
mod level;
mod outline;
#[cfg(test)]
pub(crate) mod render_check;

pub use draw::{draw, silhouette, Where};
#[cfg(test)]
use level::Frame;
pub use level::{Heard, Pulse};
