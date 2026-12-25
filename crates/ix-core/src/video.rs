//! Video formats and the memory of frames.

use ix_proto::InvalidField;
use ix_proto::v1::native::{
    IX_COLORSPACE_BT601, IX_COLORSPACE_BT709, IX_COLORSPACE_BT2020, IX_COLORSPACE_BT2100, IX_PIXEL_V210, IX_RANGE_FULL,
    IX_RANGE_FULLPROTECT, IX_RANGE_NARROW, IX_TRANSFER_HLG, IX_TRANSFER_PQ, IX_TRANSFER_SDR, ix_rational,
};
use serde_json::{Value, json};

pub use ix_proto::v1::native::ix_video_format as VideoFormat;

use crate::{Error, Grain, Result};

/// An attribute of a flow definition and the names of its values.
struct Attribute {
    name: &'static str,
    /// The value of a flow without the attribute.
    default: u32,
    values: &'static [(u32, &'static str)],
}

const COLORSPACE: Attribute = Attribute {
    name: "colorspace",
    default: IX_COLORSPACE_BT709,
    values: &[
        (IX_COLORSPACE_BT601, "BT601"),
        (IX_COLORSPACE_BT709, "BT709"),
        (IX_COLORSPACE_BT2020, "BT2020"),
        (IX_COLORSPACE_BT2100, "BT2100"),
    ],
};

const TRANSFER: Attribute = Attribute {
    name: "transfer_characteristic",
    default: IX_TRANSFER_SDR,
    values: &[(IX_TRANSFER_SDR, "SDR"), (IX_TRANSFER_HLG, "HLG"), (IX_TRANSFER_PQ, "PQ")],
};

const RANGE: Attribute = Attribute {
    name: "component_range",
    default: IX_RANGE_NARROW,
    values: &[(IX_RANGE_NARROW, "NARROW"), (IX_RANGE_FULL, "FULL"), (IX_RANGE_FULLPROTECT, "FULLPROTECT")],
};

impl Attribute {
    fn read(&self, definition: &Value) -> Result<u32> {
        let value = &definition[self.name];
        if value.is_null() {
            return Ok(self.default);
        }
        let known = self.values.iter().find(|(_, name)| value == name);
        known.map(|(id, _)| *id).ok_or_else(|| Error::Format(format!("the {} {value} is not supported", self.name)))
    }

    fn name_of(&self, id: u32) -> &'static str {
        self.values.iter().find(|(known, _)| *known == id).map_or("unknown", |(_, name)| name)
    }
}

/// Checks rules that depend on several fields. `path` is the path of the format in the config.
pub fn check_format(format: &VideoFormat, path: &str) -> std::result::Result<(), InvalidField> {
    if format.colorspace == IX_COLORSPACE_BT2100 && format.range == IX_RANGE_FULLPROTECT {
        return Err(InvalidField::new(format!("{path}.range"), "FULLPROTECT is not allowed with BT2100"));
    }
    Ok(())
}

/// Compares a field of two flow definitions. A missing color attribute is equal to its default.
pub(crate) fn same_field(name: &str, a: &Value, b: &Value) -> bool {
    match [COLORSPACE, TRANSFER, RANGE].iter().find(|attribute| attribute.name == name) {
        Some(attribute) => {
            let value = |definition: &Value| match &definition[name] {
                Value::Null => attribute.name_of(attribute.default).into(),
                value => value.clone(),
            };
            value(a) == value(b)
        }
        None => a[name] == b[name],
    }
}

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
        Self::with_size(format.pixel, format.width, format.height)
    }

    fn with_size(pixel: u32, width: u32, height: u32) -> Result<Self> {
        if pixel != IX_PIXEL_V210 {
            return Err(Error::Unsupported("only v210 is implemented".into()));
        }
        // A v210 line has 128 bytes for each started group of 48 pixels.
        let strides = [width.div_ceil(48) * 128, 0];
        Ok(Self { pixel, width, height, strides })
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

/// The formats that an input accepts. `UpTo` accepts each rate and color space. The memory of the input is allocated for the largest one.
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
            "{}x{} at {}/{} (pixel format {}, {} {} {}) is not accepted",
            format.width,
            format.height,
            format.rate.numerator,
            format.rate.denominator,
            format.pixel,
            COLORSPACE.name_of(format.colorspace),
            TRANSFER.name_of(format.transfer),
            RANGE.name_of(format.range),
        )))
    }

    pub(crate) fn max_size(&self) -> Result<usize> {
        match self {
            Self::Only(format) => {
                check_format(format, "format").map_err(|error| Error::Format(error.to_string()))?;
                Ok(VideoLayout::new(format)?.size())
            }
            Self::UpTo { pixels, width, height } => {
                let mut size = 0;
                for pixel in pixels {
                    size = size.max(VideoLayout::with_size(*pixel, *width, *height)?.size());
                }
                Ok(size)
            }
        }
    }
}

/// Rates are compared by their value, because 50/1 and 100/2 are the same.
fn same(a: &VideoFormat, b: &VideoFormat) -> bool {
    let cross = |a: ix_rational, b: ix_rational| u64::from(a.numerator) * u64::from(b.denominator);
    (a.pixel, a.width, a.height) == (b.pixel, b.width, b.height)
        && (a.colorspace, a.transfer, a.range) == (b.colorspace, b.transfer, b.range)
        && cross(a.rate, b.rate) == cross(b.rate, a.rate)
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
        colorspace: COLORSPACE.read(definition)?,
        transfer: TRANSFER.read(definition)?,
        range: RANGE.read(definition)?,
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
        "colorspace": COLORSPACE.name_of(format.colorspace),
        "transfer_characteristic": TRANSFER.name_of(format.transfer),
        "component_range": RANGE.name_of(format.range),
        "components": [plane("Y", format.width), plane("Cb", format.width / 2), plane("Cr", format.width / 2)],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(colorspace: u32, transfer: u32, range: u32) -> VideoFormat {
        let rate = ix_rational { numerator: 50, denominator: 1 };
        VideoFormat { pixel: IX_PIXEL_V210, width: 1920, height: 1080, rate, colorspace, transfer, range }
    }

    #[test]
    fn a_definition_has_the_complete_format() {
        for (colorspace, _) in COLORSPACE.values {
            for (transfer, _) in TRANSFER.values {
                for (range, _) in RANGE.values {
                    let format = format(*colorspace, *transfer, *range);
                    let read = from_definition(&to_definition(&format, "id", "test", "output")).unwrap();
                    assert!(same(&read, &format));
                }
            }
        }
        let definition = to_definition(&format(IX_COLORSPACE_BT2100, IX_TRANSFER_PQ, IX_RANGE_FULL), "id", "a", "b");
        assert_eq!(definition["colorspace"], "BT2100");
        assert_eq!(definition["transfer_characteristic"], "PQ");
        assert_eq!(definition["component_range"], "FULL");
    }

    #[test]
    fn uses_defaults_for_missing_attributes_and_rejects_unknown_ones() {
        let sdr = format(IX_COLORSPACE_BT709, IX_TRANSFER_SDR, IX_RANGE_NARROW);
        let mut definition = to_definition(&sdr, "id", "test", "output");
        for name in ["transfer_characteristic", "component_range"] {
            definition.as_object_mut().unwrap().remove(name);
        }
        assert!(same(&from_definition(&definition).unwrap(), &sdr));
        definition["colorspace"] = json!("XYZ");
        assert!(matches!(from_definition(&definition), Err(Error::Format(_))));
    }

    #[test]
    fn an_input_compares_the_color() {
        let accepts = Accepts::Only(format(IX_COLORSPACE_BT709, IX_TRANSFER_SDR, IX_RANGE_NARROW));
        assert!(accepts.check(&format(IX_COLORSPACE_BT709, IX_TRANSFER_SDR, IX_RANGE_NARROW)).is_ok());
        assert!(accepts.check(&format(IX_COLORSPACE_BT2020, IX_TRANSFER_SDR, IX_RANGE_NARROW)).is_err());
        assert!(accepts.check(&format(IX_COLORSPACE_BT709, IX_TRANSFER_HLG, IX_RANGE_NARROW)).is_err());
        assert!(accepts.check(&format(IX_COLORSPACE_BT709, IX_TRANSFER_SDR, IX_RANGE_FULL)).is_err());
        assert!(check_format(&format(IX_COLORSPACE_BT2100, IX_TRANSFER_PQ, IX_RANGE_FULLPROTECT), "format").is_err());
    }
}
