use ix_control::v1::DesiredState;
use prost_reflect::{DescriptorPool, DynamicMessage};

/// Reads a state from the JSON format of protobuf. The config and the parameters have their type
/// in the field `@type`, for example `type.googleapis.com/ix.video_invert.v1.Config`.
pub fn state_from_json(json: &str) -> Result<DesiredState, Box<dyn std::error::Error + Send + Sync>> {
    let pool = DescriptorPool::decode(include_bytes!(concat!(env!("OUT_DIR"), "/descriptors.bin")).as_slice())?;
    let descriptor = pool.get_message_by_name("ix.control.v1.DesiredState").expect("the definitions have the state");
    let mut deserializer = serde_json::Deserializer::from_str(json);
    let message = DynamicMessage::deserialize(descriptor, &mut deserializer)?;
    deserializer.end()?;
    Ok(message.transcode_to()?)
}
