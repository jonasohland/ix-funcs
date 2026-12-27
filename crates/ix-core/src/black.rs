//! Frames that replace missing ones.

use std::sync::Arc;

use ix_proto::v1::native::{IX_RANGE_FULL, IX_RANGE_FULLPROTECT};

use crate::{
    AssetBuffer, Result,
    gpu::{Memory, Stream},
    video::{Frame, Location, VideoColor, VideoLayout},
};

enum Data {
    Host { _data: AssetBuffer },
    Gpu { _data: Memory },
}

pub(crate) struct Black {
    pub frame: Frame,
    _data: Data,
}

/// The words of six black pixels in v210.
fn black_words(range: u32) -> [u32; 4] {
    const CHROMA: u32 = 512;
    let y = match range {
        IX_RANGE_FULL => 0,
        IX_RANGE_FULLPROTECT => 4,
        _ => 64,
    };
    let word = |a, b, c| a | b << 10 | c << 20;
    let (outer_chroma, outer_luma) = (word(CHROMA, y, CHROMA), word(y, CHROMA, y));
    [outer_chroma, outer_luma, outer_chroma, outer_luma]
}

impl Black {
    /// The frame is on the GPU if there is a stream. It can only be used by later work of this stream.
    fn new(layout: VideoLayout, color: VideoColor, gpu: Option<(i32, &mut Stream)>) -> Result<Self> {
        let mut data = AssetBuffer::zeroed(layout.size());
        let words = black_words(color.range);
        for (position, bytes) in data.bytes_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *bytes = words[position % 4].to_ne_bytes();
        }
        let Some((gpu, stream)) = gpu else {
            let frame = Frame::new(layout, color, Location::Host, data.bytes_mut().as_mut_ptr());
            return Ok(Self { frame, _data: Data::Host { _data: data } });
        };
        let memory = Memory::new(gpu, layout.size())?;
        // CUDA has read memory that is not registered when the call returns.
        unsafe { stream.copy(memory.address(), data.bytes().as_ptr().cast(), layout.size()) }?;
        let frame = Frame::new(layout, color, Location::Gpu, memory.address().cast());
        Ok(Self { frame, _data: Data::Gpu { _data: memory } })
    }
}

/// The black frames of a loop. Inputs with the same format share one.
#[derive(Default)]
pub(crate) struct BlackFrames(Vec<Arc<Black>>);

// The memory is not changed after the first work of the stream.
unsafe impl Sync for Black {}

impl BlackFrames {
    pub fn get(
        &mut self,
        layout: VideoLayout,
        color: VideoColor,
        gpu: Option<(i32, &mut Stream)>,
    ) -> Result<Arc<Black>> {
        let location = if gpu.is_some() { Location::Gpu } else { Location::Host };
        let known = self
            .0
            .iter()
            .find(|black| (black.frame.layout, black.frame.color, black.frame.location) == (layout, color, location));
        if let Some(black) = known {
            return Ok(black.clone());
        }
        let black = Arc::new(Black::new(layout, color, gpu)?);
        self.0.push(black.clone());
        Ok(black)
    }
}

#[cfg(test)]
mod tests {
    use ix_proto::v1::native::{
        IX_COLORSPACE_BT709, IX_COLORSPACE_BT2020, IX_PIXEL_V210, IX_RANGE_NARROW, IX_TRANSFER_SDR,
    };

    use super::*;

    #[test]
    fn a_black_frame_has_the_color_of_its_samples() {
        let layout = VideoLayout { pixel: IX_PIXEL_V210, width: 48, height: 1, strides: [128, 0] };
        let narrow = VideoColor { colorspace: IX_COLORSPACE_BT709, transfer: IX_TRANSFER_SDR, range: IX_RANGE_NARROW };
        let full = VideoColor { range: IX_RANGE_FULL, ..narrow };
        let wide = VideoColor { colorspace: IX_COLORSPACE_BT2020, ..narrow };
        let mut frames = BlackFrames::default();
        for (color, y) in [(narrow, 64), (full, 0), (wide, 64), (narrow, 64)] {
            let black = frames.get(layout, color, None).unwrap();
            assert_eq!(black.frame.color, color);
            let word = unsafe { black.frame.planes[0].cast::<u32>().read() };
            assert_eq!(word >> 10 & 0x3ff, y);
        }
        assert_eq!(frames.0.len(), 3);
    }
}
