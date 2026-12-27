//! Frames that replace missing ones.

use std::sync::Arc;

use ix_proto::v1::native::{IX_RANGE_FULL, IX_RANGE_FULLPROTECT};

use crate::{
    AssetBuffer, Result,
    gpu::{Memory, Stream},
    video::{Frame, Location, VideoLayout},
};

enum Data {
    Host { _data: AssetBuffer },
    Gpu { _data: Memory },
}

pub(crate) struct Black {
    range: u32,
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
    fn new(layout: VideoLayout, range: u32, gpu: Option<(i32, &mut Stream)>) -> Result<Self> {
        let mut data = AssetBuffer::zeroed(layout.size());
        let words = black_words(range);
        for (position, bytes) in data.bytes_mut().as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *bytes = words[position % 4].to_ne_bytes();
        }
        let Some((gpu, stream)) = gpu else {
            let frame = Frame::new(layout, Location::Host, data.bytes_mut().as_mut_ptr());
            return Ok(Self { range, frame, _data: Data::Host { _data: data } });
        };
        let memory = Memory::new(gpu, layout.size())?;
        // CUDA has read memory that is not registered when the call returns.
        unsafe { stream.copy(memory.address(), data.bytes().as_ptr().cast(), layout.size()) }?;
        let frame = Frame::new(layout, Location::Gpu, memory.address().cast());
        Ok(Self { range, frame, _data: Data::Gpu { _data: memory } })
    }
}

/// The black frames of a loop. Inputs with the same format share one.
#[derive(Default)]
pub(crate) struct BlackFrames(Vec<Arc<Black>>);

// The memory is not changed after the first work of the stream.
unsafe impl Sync for Black {}

impl BlackFrames {
    pub fn get(&mut self, layout: VideoLayout, range: u32, gpu: Option<(i32, &mut Stream)>) -> Result<Arc<Black>> {
        let location = if gpu.is_some() { Location::Gpu } else { Location::Host };
        let known = self
            .0
            .iter()
            .find(|black| (black.frame.layout, black.frame.location, black.range) == (layout, location, range));
        if let Some(black) = known {
            return Ok(black.clone());
        }
        let black = Arc::new(Black::new(layout, range, gpu)?);
        self.0.push(black.clone());
        Ok(black)
    }
}
