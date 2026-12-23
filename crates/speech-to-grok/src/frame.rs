//! Plaintext and Noise outer frames for the native API.

use bytes::BytesMut;

use crate::error::Error;

/// Pull one frame body from `buf`.
///
/// Plaintext bodies are `[type byte][protobuf]`. Noise bodies are the raw
/// payload after the 3-byte header. Returns `Ok(None)` when more bytes are
/// required.
///
/// # Errors
///
/// Returns [`Error::Frame`] when the header is inconsistent.
pub fn pop_frame(buf: &mut BytesMut, encrypted: bool) -> Result<Option<Vec<u8>>, Error> {
    if buf.is_empty() {
        return Ok(None);
    }
    if encrypted {
        return pop_noise_frame(buf);
    }
    pop_plain_frame(buf)
}

fn pop_noise_frame(buf: &mut BytesMut) -> Result<Option<Vec<u8>>, Error> {
    if buf[0] != 0x01 {
        return Err(Error::Frame);
    }
    if buf.len() < 3 {
        return Ok(None);
    }
    let len = u16::from_be_bytes([buf[1], buf[2]]) as usize;
    if buf.len() < 3 + len {
        return Ok(None);
    }
    let body = buf.split_to(3 + len).split_off(3).to_vec();
    Ok(Some(body))
}

fn pop_plain_frame(buf: &mut BytesMut) -> Result<Option<Vec<u8>>, Error> {
    if buf[0] != 0x00 {
        return Err(Error::Frame);
    }
    let Some((proto_len, varint_len)) = read_varint(&buf[1..]) else {
        if buf.len() > 5 {
            return Err(Error::Frame);
        }
        return Ok(None);
    };
    let header = 1 + varint_len;
    let total = header + 1 + proto_len;
    if buf.len() < total {
        return Ok(None);
    }
    let body = buf.split_to(total).split_off(header).to_vec();
    Ok(Some(body))
}

/// Encode a plaintext frame. `body` is `[type byte][protobuf]`.
///
/// # Errors
///
/// Returns [`Error::Frame`] when `body` is empty.
pub fn encode_plain_frame(body: &[u8]) -> Result<Vec<u8>, Error> {
    if body.is_empty() {
        return Err(Error::Frame);
    }
    let mut out = Vec::with_capacity(body.len() + 4);
    out.push(0x00);
    write_varint(body.len() - 1, &mut out);
    out.extend_from_slice(body);
    Ok(out)
}

/// Encode a Noise outer frame. `body` is the raw payload, which may be empty.
///
/// # Errors
///
/// Returns [`Error::Frame`] when `body` is longer than 65535 bytes.
pub fn encode_noise_frame(body: &[u8]) -> Result<Vec<u8>, Error> {
    let len = u16::try_from(body.len()).map_err(|_| Error::Frame)?;
    let mut out = Vec::with_capacity(3 + body.len());
    out.push(0x01);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(body);
    Ok(out)
}

fn write_varint(mut value: usize, out: &mut Vec<u8>) {
    loop {
        let mut byte = u8::try_from(value & 0x7f).expect("varint byte is masked to 7 bits");
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            break;
        }
    }
}

/// Returns `(value, bytes_consumed)` or `None` when the varint is incomplete.
fn read_varint(buf: &[u8]) -> Option<(usize, usize)> {
    let mut value = 0usize;
    let mut shift = 0;
    for (index, byte) in buf.iter().copied().enumerate().take(4) {
        value |= usize::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some((value, index + 1));
        }
        shift += 7;
        if shift > 28 {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_hello_frame_matches_known_bytes() {
        let body = vec![
            0x01, 0x0a, 0x0d, 0x61, 0x69, 0x6f, 0x65, 0x73, 0x70, 0x68, 0x6f, 0x6d, 0x65, 0x61,
            0x70, 0x69, 0x10, 0x01, 0x18, 0x0a,
        ];
        let frame = encode_plain_frame(&body).expect("frame");
        assert_eq!(
            frame,
            vec![
                0x00, 0x13, 0x01, 0x0a, 0x0d, 0x61, 0x69, 0x6f, 0x65, 0x73, 0x70, 0x68, 0x6f, 0x6d,
                0x65, 0x61, 0x70, 0x69, 0x10, 0x01, 0x18, 0x0a,
            ]
        );
        let mut buf = BytesMut::from(frame.as_slice());
        let decoded = pop_frame(&mut buf, false).expect("pop").expect("frame");
        assert_eq!(decoded, body);
        assert!(buf.is_empty());
    }

    #[test]
    fn plain_frame_waits_for_the_rest_of_the_body() {
        let body = vec![0x08, 0x01, 0x02, 0x03];
        let frame = encode_plain_frame(&body).expect("frame");
        let mut buf = BytesMut::from(&frame[..3]);
        assert!(pop_frame(&mut buf, false).expect("pop").is_none());
        buf.extend_from_slice(&frame[3..]);
        assert_eq!(
            pop_frame(&mut buf, false).expect("pop").expect("body"),
            body
        );
    }

    #[test]
    fn noise_empty_hello_and_roundtrip() {
        let hello = encode_noise_frame(&[]).expect("hello");
        assert_eq!(hello, vec![0x01, 0x00, 0x00]);
        let payload = vec![0x00, 0x11, 0x22];
        let frame = encode_noise_frame(&payload).expect("frame");
        let mut buf = BytesMut::new();
        buf.extend_from_slice(&hello);
        buf.extend_from_slice(&frame);
        assert_eq!(
            pop_frame(&mut buf, true).expect("pop").expect("empty"),
            Vec::<u8>::new()
        );
        assert_eq!(
            pop_frame(&mut buf, true).expect("pop").expect("body"),
            payload
        );
    }

    #[test]
    fn rejects_the_wrong_preamble() {
        let mut buf = BytesMut::from(&b"\x01\x00"[..]);
        assert!(pop_frame(&mut buf, false).is_err());
    }
}
