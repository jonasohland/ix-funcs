//! The gRPC service between the control plane and the media functions.

pub mod v1 {
    tonic::include_proto!("ix.control.v1");
}
