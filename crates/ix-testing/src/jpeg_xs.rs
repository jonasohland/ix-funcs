/// Data with the markers and the picture header of a JPEG XS codestream. The rest is different for each seed and is not
/// valid. `size` is at least 38.
pub fn codestream(width: u16, height: u16, size: usize, seed: u64) -> Vec<u8> {
    let mut data = vec![0xff, 0x10, 0xff, 0x50, 0, 2, 0xff, 0x12, 0, 26];
    data.extend((size as u32).to_be_bytes());
    data.extend([0x4a, 0x40, 0x10, 0x04]);
    data.extend(width.to_be_bytes());
    data.extend(height.to_be_bytes());
    data.extend([0, 0, 0, 4, 3, 4, 8, 0x14, 0x84, 0, 0x52, 0x15]);
    data.extend(
        (data.len() as u64 + 2..size as u64)
            .map(|position| ((seed * 31 + position).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 56) as u8),
    );
    data.extend([0xff, 0x11]);
    data
}
