use ix_core::video::{Frame, Location};

/// Copies a frame without an alpha channel. Both frames are on the host and have the same layout.
pub fn copy(input: &Frame, output: &Frame) {
    assert_eq!((input.location, output.location), (Location::Host, Location::Host));
    assert_eq!(input.layout, output.layout);
    assert_eq!(input.layout.strides[1], 0, "the frame has an alpha channel");
    unsafe { output.planes[0].copy_from_nonoverlapping(input.planes[0], input.layout.size()) };
}
