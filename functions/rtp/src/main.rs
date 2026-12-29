//! Sends packet flows as RTP, and writes received RTP to packet flows.

mod engine;
mod io;
mod jpeg_xs;
mod settings;
#[cfg(test)]
mod tests;

use std::{
    error::Error,
    hash::{BuildHasher, Hasher, RandomState},
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
};

use ix_core::{
    packets::{CodedVideo, CodedVideoInfo},
    video::same,
};
use ix_management::{Context, DynamicFunction, Monitor, Names, Port, PortError, Update};
use ix_packet_flow::{Reader, Writer};
use ix_proto::{InvalidField, ToNative};
use ix_rtp::{Receiver, Sender};

use self::{
    engine::{EngineThread, OpenStream, ReceiveStream, SendStream, Stream},
    proto::native::ix_rtp_params,
    settings::{ReceiverSettings, SenderSettings, frame_rate},
};

mod proto {
    include!(concat!(env!("OUT_DIR"), "/ix.rtp.v1.rs"));
}

// The generator does not create a C struct without members.
unsafe impl ToNative for proto::Config {
    type Native = ();

    fn write_native(&self, _: &mut ()) -> Result<(), InvalidField> {
        Ok(())
    }
}

/// The number of kilobits that can be received while a packet waits for the maximum time, for each kbit/s, is 1/20.
/// With 250 bytes in each packet and two times the space, this is one packet for 20 kbit/s.
const KILOBITS_PER_WAITING_PACKET: u32 = 20;
const MIN_WAITING_PACKETS: usize = 512;

struct Rtp {
    domain: PathBuf,
    name: String,
    engine: Arc<EngineThread>,
}

struct Input {
    stream: OpenStream,
    settings: SenderSettings,
}

struct Output {
    stream: OpenStream,
    settings: ReceiverSettings,
}

impl DynamicFunction for Rtp {
    const NAME: &str = env!("CARGO_PKG_NAME");
    const VERSION: &str = env!("CARGO_PKG_VERSION");
    type Config = proto::Config;
    type Params = proto::Params;
    type Input = Input;
    type Output = Output;

    fn check_params(_: &(), params: &ix_rtp_params, names: &Names) -> Result<(), InvalidField> {
        settings::check(params, names)
    }

    fn create(_: &(), context: Context) -> Result<Self, Box<dyn Error + Send + Sync>> {
        Ok(Self { domain: context.domain, name: context.name, engine: EngineThread::start()? })
    }

    fn open_input(&mut self, port: Port, params: &ix_rtp_params, monitor: Monitor) -> Result<Input, PortError> {
        let settings = SenderSettings::find(params, port.name);
        let reader = Reader::open(&self.domain, port.flow_id)?;
        let not_accepted = |error: &dyn ToString| PortError::NotAccepted(error.to_string());
        let video = CodedVideoInfo::from_definition(reader.definition()).map_err(|error| not_accepted(&error))?;
        if video.media_type != jpeg_xs::MEDIA_TYPE {
            return Err(not_accepted(&format!("the media type {} is not supported", video.media_type)));
        }
        let packetizer = jpeg_xs::packetizer(&video, settings.packet_size).map_err(|error| not_accepted(&error))?;
        let ssrc = if settings.ssrc == 0 { random() } else { settings.ssrc };
        let sender = Sender::new(settings.payload_type, ssrc, random() as u16, jpeg_xs::CLOCK, packetizer);
        let stream = SendStream::new(port.name, reader, sender, &settings, frame_rate(&video.format), monitor);
        Ok(Input { stream: self.open(Stream::Send(stream), &settings.paths)?, settings })
    }

    fn open_output(&mut self, port: Port, params: &ix_rtp_params, _: Monitor) -> Result<Output, PortError> {
        let settings = ReceiverSettings::find(params, port.name);
        let format = settings.format;
        let video = CodedVideo { format, media_type: jpeg_xs::MEDIA_TYPE, max_size: settings.frame_size() };
        let ring = video.ring().map_err(|error| PortError::Failed(error.to_string()))?;
        let definition = video.to_definition(port.flow_id, &self.name, port.name).to_string();
        let writer = Writer::create(&self.domain, port.flow_id, &definition, ring)?;
        let receiver = Receiver::new(
            settings.config,
            jpeg_xs::CLOCK,
            frame_rate(&format),
            MIN_WAITING_PACKETS.max((settings.bit_rate / KILOBITS_PER_WAITING_PACKET) as usize),
            jpeg_xs::depacketizer(&format),
        );
        let stream = ReceiveStream::new(port.name, receiver, writer, &settings);
        Ok(Output { stream: self.open(Stream::Receive(stream), &settings.paths)?, settings })
    }

    fn update_input(&mut self, input: &mut Input, port: Port, params: &ix_rtp_params) -> Update {
        let settings = SenderSettings::find(params, port.name);
        let old = &input.settings;
        if settings == *old {
            return Update::Applied;
        }
        if (settings.ssrc, settings.packet_size) != (old.ssrc, old.packet_size) {
            return Update::Reopen;
        }
        let result = input.stream.update_sender(settings.clone());
        input.settings = settings;
        applied(result)
    }

    fn update_output(&mut self, output: &mut Output, port: Port, params: &ix_rtp_params) -> Update {
        let settings = ReceiverSettings::find(params, port.name);
        let old = &output.settings;
        if settings.bit_rate != old.bit_rate || !same(&settings.format, &old.format) {
            return Update::Reopen;
        }
        if (&settings.paths, settings.config) == (&old.paths, old.config) {
            return Update::Applied;
        }
        let result = output.stream.update_receiver(settings.clone());
        output.settings = settings;
        applied(result)
    }
}

impl Rtp {
    fn open(&self, stream: Stream, paths: &[settings::Endpoint]) -> Result<OpenStream, PortError> {
        self.engine.open(stream, paths).map_err(|error| PortError::Failed(error.to_string()))
    }
}

/// If a path cannot be opened, the error is reported when the stream is opened again.
fn applied(result: std::io::Result<()>) -> Update {
    if result.is_ok() { Update::Applied } else { Update::Reopen }
}

fn random() -> u32 {
    RandomState::new().build_hasher().finish() as u32
}

fn main() -> ExitCode {
    ix_management::run_dynamic::<Rtp>()
}
