//! Video formats and the memory of frames.

use ix_proto::v1::native::{IX_PIXEL_V210, ix_rational};
use serde_json::{Value, json};

pub use ix_proto::v1::native::ix_video_format as VideoFormat;

use crate::{Error, Grain, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Location {
    Host,
    Gpu,
}

/// How a frame is stored in memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoLayout {
    pub pixel: u32,
    pub width: u32,
    pub height: u32,
    /// In bytes. The second plane is the alpha channel.
    pub strides: [u32; 2],
}

impl VideoLayout {
    pub fn new(format: &VideoFormat) -> Result<Self> {
        if format.pixel != IX_PIXEL_V210 {
            return Err(Error::Unsupported("only v210 is implemented".into()));
        }
        // A v210 line has 128 bytes for each started group of 48 pixels.
        let strides = [format.width.div_ceil(48) * 128, 0];
        Ok(Self { pixel: format.pixel, width: format.width, height: format.height, strides })
    }

    pub fn size(&self) -> usize {
        self.strides.iter().map(|stride| *stride as usize * self.height as usize).sum()
    }

    pub(crate) fn check(&self, grain: &Grain) -> Result<()> {
        if grain.size != self.size() {
            return Err(Error::Unsupported(format!("a grain has {} bytes instead of {}", grain.size, self.size())));
        }
        Ok(())
    }
}

/// The memory of one frame. It can be shared with other processes, so there is no reference to it.
/// A processor must not write to the frame of an input.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub layout: VideoLayout,
    pub location: Location,
    /// The second one is null if the frame has no alpha channel.
    pub planes: [*mut u8; 2],
}

// Another thread can use the memory, for example a worker of a processor.
unsafe impl Send for Frame {}

impl Frame {
    pub(crate) fn new(layout: VideoLayout, location: Location, data: *mut u8) -> Self {
        Self { layout, location, planes: [data, std::ptr::null_mut()] }
    }
}

/// The formats that an input accepts. The memory of the input is allocated for the largest one.
#[derive(Clone, Debug)]
pub enum Accepts {
    Only(VideoFormat),
    UpTo { pixels: Vec<u32>, width: u32, height: u32 },
}

impl Accepts {
    pub(crate) fn check(&self, format: &VideoFormat) -> Result<()> {
        let accepted = match self {
            Self::Only(only) => same(only, format),
            Self::UpTo { pixels, width, height } => {
                pixels.contains(&format.pixel) && format.width <= *width && format.height <= *height
            }
        };
        if accepted {
            return Ok(());
        }
        Err(Error::Format(format!(
            "{}x{} at {}/{} (pixel format {}) is not accepted",
            format.width, format.height, format.rate.numerator, format.rate.denominator, format.pixel
        )))
    }

    pub(crate) fn max_size(&self) -> Result<usize> {
        match self {
            Self::Only(format) => Ok(VideoLayout::new(format)?.size()),
            Self::UpTo { pixels, width, height } => {
                let mut size = 0;
                for pixel in pixels {
                    let rate = ix_rational { numerator: 1, denominator: 1 };
                    let format = VideoFormat { pixel: *pixel, width: *width, height: *height, rate };
                    size = size.max(VideoLayout::new(&format)?.size());
                }
                Ok(size)
            }
        }
    }
}

/// Rates are compared by their value, because 50/1 and 100/2 are the same.
fn same(a: &VideoFormat, b: &VideoFormat) -> bool {
    let cross = |a: ix_rational, b: ix_rational| u64::from(a.numerator) * u64::from(b.denominator);
    (a.pixel, a.width, a.height) == (b.pixel, b.width, b.height) && cross(a.rate, b.rate) == cross(b.rate, a.rate)
}

/// The format in the definition of an MXL flow.
pub fn from_definition(definition: &Value) -> Result<VideoFormat> {
    if definition["media_type"] != "video/v210" {
        return Err(Error::Format(format!("the media type {} is not supported", definition["media_type"])));
    }
    let number = |value: &Value, name: &str| {
        let number = value.as_u64().and_then(|value| u32::try_from(value).ok()).filter(|value| *value > 0);
        number.ok_or_else(|| Error::Format(format!("the flow definition has no valid {name}")))
    };
    let rate = &definition["grain_rate"];
    let denominator = if rate["denominator"].is_null() { 1 } else { number(&rate["denominator"], "grain_rate")? };
    Ok(VideoFormat {
        pixel: IX_PIXEL_V210,
        width: number(&definition["frame_width"], "frame_width")?,
        height: number(&definition["frame_height"], "frame_height")?,
        rate: ix_rational { numerator: number(&rate["numerator"], "grain_rate")?, denominator },
    })
}

/// The definition of an output flow. `instance` is the name of the group.
pub(crate) fn to_definition(format: &VideoFormat, flow_id: &str, instance: &str, output: &str) -> Value {
    let plane =
        |name: &str, width: u32| json!({"name": name, "width": width, "height": format.height, "bit_depth": 10});
    let label = format!("{instance} {output}");
    json!({
        "id": flow_id,
        "label": label,
        "description": label,
        "parents": [],
        "tags": {"urn:x-nmos:tag:grouphint/v1.0": [format!("{instance}:{output}")]},
        "format": "urn:x-nmos:format:video",
        "media_type": "video/v210",
        "grain_rate": {"numerator": format.rate.numerator, "denominator": format.rate.denominator},
        "frame_width": format.width,
        "frame_height": format.height,
        "interlace_mode": "progressive",
        "colorspace": "BT709",
        "components": [plane("Y", format.width), plane("Cb", format.width / 2), plane("Cr", format.width / 2)],
    })
}
