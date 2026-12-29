//! Helpers for tests: a temporary MXL domain with small flows, fonts, and a media function without a GPU.

mod domain;
mod flow;
pub mod font;
mod function;
mod jpeg_xs;

pub use domain::Domain;
pub use flow::{definition, format, read, wait_for, write};
pub use function::{Invert, follow, map_bytes};
pub use jpeg_xs::codestream;

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.testing.v1.rs"));
}
