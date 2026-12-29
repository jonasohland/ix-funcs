//! The parameters of a stream in the types that the engine needs.

use std::{
    ffi::c_char,
    net::{Ipv4Addr, SocketAddrV4},
    time::Duration,
};

use ix_core::video::{VideoFormat, check_format};
use ix_management::Names;
use ix_proto::{
    InvalidField, text,
    v1::native::{IX_PIXEL_V210, ix_rational},
};
use ix_rtp::{FrameRate, ReceiverConfig, TimeSource};

use crate::proto::native::{
    IX_RTP_TIME_SOURCE_ARRIVAL, ix_rtp_destination, ix_rtp_params, ix_rtp_receiver, ix_rtp_sender, ix_rtp_source,
};

type Result<T, E = InvalidField> = std::result::Result<T, E>;

/// Where packets are sent to or received from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub address: SocketAddrV4,
    /// Is empty if the kernel selects it.
    pub interface: String,
    pub direction: Direction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Direction {
    Send,
    Receive {
        /// The only accepted source.
        source: Option<Ipv4Addr>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SenderSettings {
    pub paths: Vec<Endpoint>,
    pub payload_type: u8,
    pub offset: Duration,
    pub ssrc: u32,
    pub packet_size: usize,
}

#[derive(Clone, Debug)]
pub struct ReceiverSettings {
    pub paths: Vec<Endpoint>,
    pub config: ReceiverConfig,
    pub format: VideoFormat,
    /// In kbit/s.
    pub bit_rate: u32,
}

fn senders(params: &ix_rtp_params) -> &[ix_rtp_sender] {
    &params.senders[..params.senders_count as usize]
}

fn receivers(params: &ix_rtp_params) -> &[ix_rtp_receiver] {
    &params.receivers[..params.receivers_count as usize]
}

pub fn check(params: &ix_rtp_params, names: &Names) -> Result<()> {
    let senders = check_all("senders", "input", senders(params), |sender| &sender.input, SenderSettings::new)?;
    check_names("senders", &senders, &names.inputs)?;
    let receivers =
        check_all("receivers", "output", receivers(params), |receiver| &receiver.output, ReceiverSettings::new)?;
    check_names("receivers", &receivers, &names.outputs)
}

/// Returns the names.
fn check_all<'a, T, S>(
    list: &str,
    field: &str,
    items: &'a [T],
    name: impl Fn(&'a T) -> &'a [c_char],
    convert: impl Fn(&T) -> Result<S>,
) -> Result<Vec<&'a str>> {
    let mut names = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let name = text(name(item));
        if names.contains(&name) {
            return Err(InvalidField::new(format!("{list}[{index}].{field}"), format!("{name} is used twice")));
        }
        names.push(name);
        convert(item).map_err(|error| error.within(&format!("{list}[{index}]")))?;
    }
    Ok(names)
}

fn check_names(list: &str, known: &[&str], used: &[&str]) -> Result<()> {
    match used.iter().find(|name| !known.contains(name)) {
        Some(name) => Err(InvalidField::new(list, format!("there is no entry for {name}"))),
        None => Ok(()),
    }
}

fn address(value: &[c_char], name: &str) -> Result<Ipv4Addr> {
    text(value).parse().map_err(|_| InvalidField::new(name, format!("{:?} is not an IPv4 address", text(value))))
}

fn check_paths(paths: &[Endpoint]) -> Result<()> {
    match paths {
        [] => Err(InvalidField::new("paths", "is empty")),
        [first, second] if (first.address, &first.interface) == (second.address, &second.interface) => {
            Err(InvalidField::new("paths[1]", "is the same as paths[0]"))
        }
        _ => Ok(()),
    }
}

impl Endpoint {
    fn destination(path: &ix_rtp_destination) -> Result<Self> {
        let address = address(&path.address, "address")?;
        if address.is_unspecified() {
            return Err(InvalidField::new("address", "is not a destination"));
        }
        Ok(Self {
            address: SocketAddrV4::new(address, path.port as u16),
            interface: text(&path.interface).into(),
            direction: Direction::Send,
        })
    }

    fn source(path: &ix_rtp_source) -> Result<Self> {
        let source = match text(&path.sender) {
            "" => None,
            _ => Some(address(&path.sender, "sender")?),
        };
        Ok(Self {
            address: SocketAddrV4::new(address(&path.address, "address")?, path.port as u16),
            interface: text(&path.interface).into(),
            direction: Direction::Receive { source },
        })
    }
}

fn endpoints<T>(paths: &[T], convert: impl Fn(&T) -> Result<Endpoint>) -> Result<Vec<Endpoint>> {
    let convert = |(index, path)| convert(path).map_err(|error| error.within(&format!("paths[{index}]")));
    let paths = paths.iter().enumerate().map(convert).collect::<Result<Vec<_>>>()?;
    check_paths(&paths)?;
    Ok(paths)
}

impl SenderSettings {
    /// `params` must be checked, and `name` is the name of an input.
    pub fn find(params: &ix_rtp_params, name: &str) -> Self {
        let sender = senders(params).iter().find(|sender| text(&sender.input) == name);
        sender.and_then(|sender| Self::new(sender).ok()).expect("the parameters were checked")
    }

    fn new(sender: &ix_rtp_sender) -> Result<Self> {
        Ok(Self {
            paths: endpoints(&sender.paths[..sender.paths_count as usize], Endpoint::destination)?,
            payload_type: sender.payload_type as u8,
            offset: Duration::from_micros(sender.offset_us.into()),
            ssrc: sender.ssrc,
            packet_size: sender.packet_size as usize,
        })
    }
}

impl ReceiverSettings {
    /// `params` must be checked, and `name` is the name of an output.
    pub fn find(params: &ix_rtp_params, name: &str) -> Self {
        let receiver = receivers(params).iter().find(|receiver| text(&receiver.output) == name);
        receiver.and_then(|receiver| Self::new(receiver).ok()).expect("the parameters were checked")
    }

    fn new(receiver: &ix_rtp_receiver) -> Result<Self> {
        if receiver.format.pixel != IX_PIXEL_V210 {
            return Err(InvalidField::new("format.pixel", "is not v210"));
        }
        check_format(&receiver.format, "format")?;
        Ok(Self {
            paths: endpoints(&receiver.paths[..receiver.paths_count as usize], Endpoint::source)?,
            config: ReceiverConfig {
                payload_type: receiver.payload_type as u8,
                reorder_limit: Duration::from_micros(receiver.reorder_limit_us.into()),
                time_source: if receiver.time_source == IX_RTP_TIME_SOURCE_ARRIVAL {
                    TimeSource::Arrival
                } else {
                    TimeSource::Timestamp
                },
            },
            format: receiver.format,
            bit_rate: receiver.bit_rate,
        })
    }

    /// The maximum size of a frame in bytes.
    pub fn frame_size(&self) -> usize {
        frame_size(self.bit_rate, self.format.rate)
    }
}

/// The result is rounded down, so that the bit rate of the flow is not higher than `bit_rate`. A definition rounds its
/// bit rate up, so the frames of its writer still fit.
pub fn frame_size(bit_rate: u32, rate: ix_rational) -> usize {
    let bits = u64::from(bit_rate) * 1000 * u64::from(rate.denominator);
    (bits / (u64::from(rate.numerator) * 8)).max(1) as usize
}

pub fn frame_rate(format: &VideoFormat) -> FrameRate {
    FrameRate { numerator: format.rate.numerator, denominator: format.rate.denominator }
}
