//! Processing steps on the CPU for processors in Rust, and the glyph atlas for processors in C++. The
//! steps for the GPU are in `native/av`.

mod atlas;
mod color;
mod copy;
mod font;
mod mask;
mod text;
pub mod v210;

pub use atlas::glyph_atlas;
pub use color::{ColorCoding, Ink};
pub use copy::copy;
pub use font::{FontError, FontSize, Fonts, Glyph};
pub use mask::Mask;
pub use text::{Align, TextPainter, TextStyle};

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.av.v1.rs"));
}
