use ix_control::v1::{Asset, Row, ScheduledParams};
use prost::{Message, Name};
use prost_types::Any;
use sha2::{Digest, Sha256};

pub fn to_any<M: Name>(message: &M) -> Any {
    Any::from_msg(message).unwrap()
}

pub fn scheduled_params<M: Name>(time: u64, params: &M) -> ScheduledParams {
    ScheduledParams { time, params: Some(to_any(params)) }
}

pub fn row<M: Message>(table: &str, index: u32, value: &M) -> Row {
    Row { table: table.into(), index, value: value.encode_to_vec() }
}

pub fn asset(slot: &str, data: &[u8]) -> Asset {
    Asset { slot: slot.into(), sha256: Sha256::digest(data).to_vec(), size: data.len() as u64, info: None }
}
