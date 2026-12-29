use ix_proto::v1::native::{
    IX_COLORSPACE_BT601, IX_COLORSPACE_BT709, IX_COLORSPACE_BT2020, IX_COLORSPACE_BT2100, IX_PIXEL_V210, IX_RANGE_FULL,
    IX_RANGE_FULLPROTECT, IX_RANGE_NARROW, IX_TRANSFER_HLG, IX_TRANSFER_PQ, IX_TRANSFER_SDR, ix_rational,
};
use serde_json::{Value, json};

use super::{VideoColor, VideoFormat};
use crate::{Error, Result};

/// An attribute of a flow definition and the names of its values.
pub struct Attribute {
    name: &'static str,
    /// The value of a flow without the attribute.
    default: u32,
    values: &'static [(u32, &'static str)],
}

pub const COLORSPACE: Attribute = Attribute {
    name: "colorspace",
    default: IX_COLORSPACE_BT709,
    values: &[
        (IX_COLORSPACE_BT601, "BT601"),
        (IX_COLORSPACE_BT709, "BT709"),
        (IX_COLORSPACE_BT2020, "BT2020"),
        (IX_COLORSPACE_BT2100, "BT2100"),
    ],
};

pub const TRANSFER: Attribute = Attribute {
    name: "transfer_characteristic",
    default: IX_TRANSFER_SDR,
    values: &[(IX_TRANSFER_SDR, "SDR"), (IX_TRANSFER_HLG, "HLG"), (IX_TRANSFER_PQ, "PQ")],
};

pub const RANGE: Attribute = Attribute {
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

    pub fn name_of(&self, id: u32) -> &'static str {
        self.values.iter().find(|(known, _)| *known == id).map_or("unknown", |(_, name)| name)
    }
}

impl VideoColor {
    /// The color of a flow without color attributes.
    pub(crate) const DEFAULT: Self =
        Self { colorspace: COLORSPACE.default, transfer: TRANSFER.default, range: RANGE.default };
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

/// The format in the definition of an MXL flow.
pub fn from_definition(definition: &Value) -> Result<VideoFormat> {
    if definition["media_type"] != "video/v210" {
        return Err(Error::Format(format!("the media type {} is not supported", definition["media_type"])));
    }
    read_format(definition)
}

/// The same for any media type.
pub(crate) fn read_format(definition: &Value) -> Result<VideoFormat> {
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
pub fn to_definition(format: &VideoFormat, flow_id: &str, instance: &str, output: &str) -> Value {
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
    use crate::video::{same, tests::format};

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
}
