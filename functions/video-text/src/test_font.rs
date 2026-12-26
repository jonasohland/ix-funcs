//! TrueType fonts whose glyphs are filled rectangles. One em has 16 units, so the edges are on whole
//! pixels if the size is a multiple of 16.

use ix_control::v1::{Bundle, File};
use prost::Message;

const UNITS_PER_EM: u16 = 16;
const ASCENT: i16 = 12;
const DESCENT: i16 = -4;

/// In units, with the start of the glyph on the baseline as the origin. `bottom` is negative below it.
#[derive(Clone, Copy)]
pub struct Rect {
    pub advance: u16,
    pub left: i16,
    pub bottom: i16,
    pub width: i16,
    pub height: i16,
}

pub fn bundle(fonts: &[Vec<u8>]) -> Vec<u8> {
    let file = |(index, data): (usize, &Vec<u8>)| File { path: format!("{index}.ttf"), data: data.clone() };
    Bundle { files: fonts.iter().enumerate().map(file).collect() }.encode_to_vec()
}

#[derive(Default)]
struct Table(Vec<u8>);

impl Table {
    fn u16(mut self, values: &[u16]) -> Self {
        self.0.extend(values.iter().flat_map(|value| value.to_be_bytes()));
        self
    }

    fn i16(mut self, values: &[i16]) -> Self {
        self.0.extend(values.iter().flat_map(|value| value.to_be_bytes()));
        self
    }

    fn u32(mut self, values: &[u32]) -> Self {
        self.0.extend(values.iter().flat_map(|value| value.to_be_bytes()));
        self
    }
}

fn outline(rect: &Rect) -> Table {
    let Rect { left, bottom, width, height, .. } = *rect;
    let mut table = Table::default()
        .i16(&[1, left, bottom, left + width, bottom + height])
        // The last point of the contour, and the number of instructions.
        .u16(&[3, 0]);
    // All points are on the curve, with 16-bit differences.
    table.0.extend([1; 4]);
    table.i16(&[left, 0, width, 0]).i16(&[bottom, height, 0, -height])
}

/// The characters must be in ascending order. All other characters have an empty glyph without a width.
pub fn font(glyphs: &[(char, Rect)]) -> Vec<u8> {
    let count = glyphs.len() as u16 + 1;
    let head = Table::default()
        .u32(&[0x0001_0000, 0, 0, 0x5f0f_3cf5])
        .u16(&[0, UNITS_PER_EM])
        .u32(&[0; 4])
        // The limits of all glyphs, the style, the smallest size, the direction, 32-bit offsets in `loca`,
        // and the format of `glyf`.
        .i16(&[0, 0, 0, 0, 0, 8, 2, 1, 0]);
    let hhea = Table::default().u32(&[0x0001_0000]).i16(&[ASCENT, DESCENT]).u16(&[0; 13]).u16(&[count]);
    let maxp = Table::default().u32(&[0x0001_0000]).u16(&[count]).u16(&[0; 13]);
    let mut hmtx = Table::default().u16(&[0, 0]);
    let mut glyf = Table::default();
    let mut loca = Table::default().u32(&[0, 0]);
    let groups = glyphs.len() as u32;
    // One table with the encoding "Unicode, all characters".
    let mut cmap = Table::default().u16(&[0, 1, 3, 10]).u32(&[12]).u16(&[12, 0]).u32(&[16 + groups * 12, 0, groups]);
    for (id, (character, rect)) in (1..).zip(glyphs) {
        hmtx = hmtx.u16(&[rect.advance]).i16(&[rect.left]);
        glyf.0.extend(outline(rect).0);
        loca = loca.u32(&[glyf.0.len() as u32]);
        cmap = cmap.u32(&[*character as u32, *character as u32, id]);
    }

    let tables = [
        (b"cmap", cmap),
        (b"glyf", glyf),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"loca", loca),
        (b"maxp", maxp),
    ];
    let mut header = Table::default().u32(&[0x0001_0000]).u16(&[tables.len() as u16, 0, 0, 0]);
    let mut data = Vec::new();
    let start = 12 + 16 * tables.len();
    for (name, table) in tables {
        header.0.extend(name);
        header = header.u32(&[0, (start + data.len()) as u32, table.0.len() as u32]);
        data.extend(table.0);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    header.0.extend(data);
    header.0
}
