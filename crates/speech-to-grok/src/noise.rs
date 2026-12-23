//! Noise `NNpsk0` handshake used by the native API.
//!
//! The client is the initiator. The prologue is the fixed 13-byte value used
//! by the device firmware for the empty opening hello.

use noise_protocol::patterns::noise_nn_psk0;
use noise_protocol::{CipherState, HandshakeState};
use noise_rust_crypto::{ChaCha20Poly1305, Sha256, X25519};

use crate::error::Error;

const PROLOGUE: &[u8] = b"NoiseAPIInit\x00\x00";

type NoiseHandshake = HandshakeState<X25519, ChaCha20Poly1305, Sha256>;

/// Transport ciphers after the handshake.
pub struct Transport {
    /// Cipher for messages this side sends.
    pub encrypt: CipherState<ChaCha20Poly1305>,
    /// Cipher for messages this side receives.
    pub decrypt: CipherState<ChaCha20Poly1305>,
}

/// Start an initiator handshake and return the first handshake message.
///
/// # Errors
///
/// Returns [`Error::Handshake`] when the local handshake message cannot be built.
pub fn initiator_message(psk: &[u8]) -> Result<(NoiseHandshake, Vec<u8>), Error> {
    let mut state = handshake(true, psk)?;
    let message = state
        .write_message_vec(&[])
        .map_err(|err| Error::Handshake(err.to_string()))?;
    Ok((state, message))
}

/// Finish an initiator handshake with the responder payload (without the leading 0x00).
///
/// # Errors
///
/// Returns [`Error::Handshake`] when the responder message does not authenticate.
pub fn finish_initiator(mut state: NoiseHandshake, response: &[u8]) -> Result<Transport, Error> {
    state
        .read_message_vec(response)
        .map_err(|err| Error::Handshake(err.to_string()))?;
    if !state.completed() {
        return Err(Error::Handshake("handshake did not complete".to_owned()));
    }
    let (to_responder, from_responder) = state.get_ciphers();
    Ok(Transport {
        encrypt: to_responder,
        decrypt: from_responder,
    })
}

/// Responder half of the handshake, used by the in-process test server.
///
/// # Errors
///
/// Returns [`Error::Handshake`] when the initiator message does not authenticate.
#[cfg(test)]
pub fn responder_reply(
    psk: &[u8],
    initiator_message: &[u8],
) -> Result<(Vec<u8>, Transport), Error> {
    let mut state = handshake(false, psk)?;
    state
        .read_message_vec(initiator_message)
        .map_err(|err| Error::Handshake(err.to_string()))?;
    let reply = state
        .write_message_vec(&[])
        .map_err(|err| Error::Handshake(err.to_string()))?;
    if !state.completed() {
        return Err(Error::Handshake("handshake did not complete".to_owned()));
    }
    let (to_responder, from_responder) = state.get_ciphers();
    Ok((
        reply,
        Transport {
            encrypt: from_responder,
            decrypt: to_responder,
        },
    ))
}

/// Build the cleartext server-hello payload carried in a Noise frame.
#[cfg(test)]
#[must_use]
pub fn server_hello_payload(name: &str, mac: &str) -> Vec<u8> {
    let mut payload = Vec::with_capacity(2 + name.len() + mac.len());
    payload.push(0x01);
    payload.extend_from_slice(name.as_bytes());
    payload.push(0);
    payload.extend_from_slice(mac.as_bytes());
    payload.push(0);
    payload
}

/// Read the device name and MAC from a server-hello payload.
///
/// # Errors
///
/// Returns [`Error::Handshake`] when the chosen protocol byte or the name is missing.
pub fn parse_server_hello(payload: &[u8]) -> Result<(String, String), Error> {
    if payload.first().copied() != Some(0x01) {
        return Err(Error::Handshake(
            "device selected an unknown noise protocol".to_owned(),
        ));
    }
    let rest = &payload[1..];
    let name_end = rest
        .iter()
        .position(|byte| *byte == 0)
        .ok_or_else(|| Error::Handshake("server hello has no device name".to_owned()))?;
    let name = String::from_utf8_lossy(&rest[..name_end]).into_owned();
    let after = &rest[name_end + 1..];
    let mac_end = after
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(after.len());
    let mac = String::from_utf8_lossy(&after[..mac_end]).into_owned();
    Ok((name, mac))
}

fn handshake(initiator: bool, psk: &[u8]) -> Result<NoiseHandshake, Error> {
    if psk.len() != 32 {
        return Err(Error::NoiseKey);
    }
    let mut state =
        NoiseHandshake::new(noise_nn_psk0(), initiator, PROLOGUE, None, None, None, None);
    state.push_psk(psk);
    Ok(state)
}

/// Encrypt a protobuf packet into a Noise transport body.
///
/// # Errors
///
/// Returns [`Error::Frame`] when the protobuf is larger than a `u16`.
pub fn seal(
    transport: &mut CipherState<ChaCha20Poly1305>,
    message_type: u16,
    proto: &[u8],
) -> Result<Vec<u8>, Error> {
    let len = u16::try_from(proto.len()).map_err(|_| Error::Frame)?;
    let mut plain = Vec::with_capacity(4 + proto.len());
    plain.extend_from_slice(&message_type.to_be_bytes());
    plain.extend_from_slice(&len.to_be_bytes());
    plain.extend_from_slice(proto);
    Ok(transport.encrypt_vec(&plain))
}

/// Decrypt a Noise transport body into `(message_type, protobuf)`.
///
/// # Errors
///
/// Returns [`Error::Handshake`] when the tag check fails and [`Error::Frame`]
/// when the cleartext header is short.
pub fn open(
    transport: &mut CipherState<ChaCha20Poly1305>,
    body: &[u8],
) -> Result<(u16, Vec<u8>), Error> {
    let plain = transport
        .decrypt_vec(body)
        .map_err(|()| Error::Handshake("transport frame failed authentication".to_owned()))?;
    if plain.len() < 4 {
        return Err(Error::Frame);
    }
    let message_type = u16::from_be_bytes([plain[0], plain[1]]);
    let proto = plain[4..].to_vec();
    Ok((message_type, proto))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn psk() -> [u8; 32] {
        [0x11; 32]
    }

    #[test]
    fn handshake_roundtrip_seals_a_payload() {
        let (state, first) = initiator_message(&psk()).expect("initiator");
        let (reply, mut server) = responder_reply(&psk(), &first).expect("responder");
        let mut client = finish_initiator(state, &reply).expect("finish");
        let sealed = seal(&mut client.encrypt, 7, b"ping").expect("seal");
        let (kind, proto) = open(&mut server.decrypt, &sealed).expect("open");
        assert_eq!(kind, 7);
        assert_eq!(proto, b"ping");
        let back = seal(&mut server.encrypt, 8, b"").expect("seal");
        let (kind, proto) = open(&mut client.decrypt, &back).expect("open");
        assert_eq!(kind, 8);
        assert_eq!(proto, b"");
    }

    #[test]
    fn wrong_psk_fails_the_handshake() {
        let (_state, first) = initiator_message(&psk()).expect("initiator");
        let mut other = psk();
        other[0] = 0x22;
        assert!(responder_reply(&other, &first).is_err());
    }

    #[test]
    fn server_hello_roundtrip() {
        let payload = server_hello_payload("voice-pe", "20:F8:3B:0A:67:44");
        let (name, mac) = parse_server_hello(&payload).expect("hello");
        assert_eq!(name, "voice-pe");
        assert_eq!(mac, "20:F8:3B:0A:67:44");
    }
}
