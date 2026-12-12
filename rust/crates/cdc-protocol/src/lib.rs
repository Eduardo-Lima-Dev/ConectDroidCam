mod aac;
mod error;
mod frame;
mod message;

pub use aac::{ADTS_HEADER_LEN, AacConfig};
pub use error::ProtocolError;
pub use frame::{
    FLAG_KEYFRAME, Frame, FrameHeader, FrameType, HEADER_LEN, MAX_CONTROL_PAYLOAD, MAX_PAYLOAD,
};
pub use message::{
    CapabilityMode, ErrorCode, Facing, Message, PROTOCOL_VERSION, Platform, ProfileAvailability,
    VideoProfile,
};
