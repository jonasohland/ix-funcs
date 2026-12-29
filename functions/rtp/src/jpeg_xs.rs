use ix_core::{packets::CodedVideoInfo, video::VideoFormat};
use ix_proto::v1::native::{
    IX_COLORSPACE_BT601, IX_COLORSPACE_BT709, IX_RANGE_NARROW, IX_TRANSFER_HLG, IX_TRANSFER_PQ,
};
use ix_rtp::{
    Clock, Depacketizer, Packetizer, Result,
    jpeg_xs::{CLOCK_RATE, Color, JpegXsDepacketizer, JpegXsPacketizer, VideoInformation},
};

use crate::settings::frame_rate;

pub const MEDIA_TYPE: &str = "video/jxsv";
pub const CLOCK: Clock = Clock { rate: CLOCK_RATE };

pub fn packetizer(video: &CodedVideoInfo, packet_size: usize) -> Result<Box<dyn Packetizer>> {
    Ok(Box::new(JpegXsPacketizer::new(video_information(video), packet_size)?))
}

pub fn depacketizer(format: &VideoFormat) -> Box<dyn Depacketizer> {
    Box::new(JpegXsDepacketizer::new(format.width, format.height))
}

fn video_information(video: &CodedVideoInfo) -> VideoInformation {
    VideoInformation {
        frame_rate: frame_rate(&video.format),
        bit_rate: video.bit_rate.div_ceil(1000).try_into().unwrap_or(u32::MAX),
        color: color(&video.format),
    }
}

/// The code points in ITU-T H.273.
fn color(format: &VideoFormat) -> Color {
    // Primaries, transfer characteristics of SDR, and matrix.
    let (primaries, sdr, matrix) = match format.colorspace {
        IX_COLORSPACE_BT601 if format.height == 576 => (5, 6, 5),
        IX_COLORSPACE_BT601 => (6, 6, 6),
        IX_COLORSPACE_BT709 => (1, 1, 1),
        _ => (9, 14, 9),
    };
    let transfer = match format.transfer {
        IX_TRANSFER_PQ => 16,
        IX_TRANSFER_HLG => 18,
        _ => sdr,
    };
    Color { primaries, transfer, matrix, is_full_range: format.range != IX_RANGE_NARROW }
}
