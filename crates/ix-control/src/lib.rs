//! The gRPC service between the control plane and the media functions.

pub mod v1 {
    tonic::include_proto!("ix.control.v1");
}

impl From<v1::function_message::Message> for v1::FunctionMessage {
    fn from(message: v1::function_message::Message) -> Self {
        Self { message: Some(message) }
    }
}
