//! Encode and decode native API messages with the bundled protobuf types.

use esphome_native_api::error::FrameError;
use esphome_native_api::parser::{self, ProtoMessage};

use crate::error::Error;

/// Plaintext body: one type byte followed by protobuf bytes.
///
/// # Errors
///
/// Returns [`Error::Encode`] when the message type does not fit in the plaintext header.
pub fn encode_plain_body(message: &ProtoMessage) -> Result<Vec<u8>, Error> {
    let proto = parser::proto_to_vec(message).map_err(|_| Error::Encode)?;
    let kind = parser::message_to_num(message).map_err(|_| Error::Encode)?;
    let mut body = Vec::with_capacity(1 + proto.len());
    body.push(kind);
    body.extend(proto);
    Ok(body)
}

/// Split a plaintext body into a message.
///
/// `Ok(None)` means the type is newer than this build and should be skipped.
///
/// # Errors
///
/// Returns [`Error::Frame`] or [`Error::Decode`] for a broken body.
pub fn decode_plain_body(body: &[u8]) -> Result<Option<ProtoMessage>, Error> {
    let kind = *body.first().ok_or(Error::Frame)? as usize;
    match parser::parse_proto_message(kind, &body[1..]) {
        Ok(message) => Ok(Some(message)),
        Err(FrameError::UnknownMessageType(_)) => Ok(None),
        Err(FrameError::Decode { .. }) => Err(Error::Decode),
        Err(_) => Err(Error::Frame),
    }
}

/// Protobuf bytes and the numeric type, for a Noise transport packet.
///
/// # Errors
///
/// Returns [`Error::Encode`] when the message cannot be serialized.
pub fn encode_parts(message: &ProtoMessage) -> Result<(u16, Vec<u8>), Error> {
    let proto = parser::proto_to_vec(message).map_err(|_| Error::Encode)?;
    let kind = u16::from(parser::message_to_num(message).map_err(|_| Error::Encode)?);
    Ok((kind, proto))
}

/// Decode a Noise transport plaintext.
///
/// `Ok(None)` means the type should be skipped.
///
/// # Errors
///
/// Returns [`Error::Decode`] when the protobuf does not match the type.
pub fn decode_parts(message_type: u16, proto: &[u8]) -> Result<Option<ProtoMessage>, Error> {
    match parser::parse_proto_message(usize::from(message_type), proto) {
        Ok(message) => Ok(Some(message)),
        Err(FrameError::UnknownMessageType(_)) => Ok(None),
        Err(FrameError::Decode { .. }) => Err(Error::Decode),
        Err(_) => Err(Error::Frame),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::hello_request;
    use esphome_native_api::proto::HelloRequest;

    #[test]
    fn hello_request_roundtrip() {
        let message = hello_request();
        let body = encode_plain_body(&message).expect("encode");
        let decoded = decode_plain_body(&body).expect("decode").expect("known");
        match decoded {
            ProtoMessage::HelloRequest(HelloRequest {
                client_info,
                api_version_major,
                api_version_minor,
                outgoing_connection_target,
            }) => {
                assert_eq!(client_info, "speech-to-grok");
                assert_eq!(api_version_major, 1);
                assert_eq!(api_version_minor, 10);
                assert!(!outgoing_connection_target);
            }
            other => panic!("unexpected message {other:?}"),
        }
    }
}
