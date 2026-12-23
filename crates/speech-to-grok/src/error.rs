//! Failures returned by the desk-control library.

use std::io;

use thiserror::Error;

/// Failure from configuration, the native API, audio, or the window helper.
#[derive(Debug, Error)]
pub enum Error {
    /// A setting is missing or not usable.
    #[error("configuration: {0}")]
    Config(String),

    /// `STG_NOISE_KEY` is not a base64-encoded 32-byte key.
    #[error("noise key is not valid base64 or is not 32 bytes")]
    NoiseKey,

    /// TCP connect to the device failed.
    #[error("connection to {host}:{port} failed")]
    Connect {
        /// Device host.
        host: String,
        /// Device port.
        port: u16,
        /// Underlying socket error.
        #[source]
        source: io::Error,
    },

    /// The Noise or hello exchange did not finish.
    #[error("native API handshake failed: {0}")]
    Handshake(String),

    /// A frame could not be parsed.
    #[error("native API frame is malformed")]
    Frame,

    /// A protobuf body could not be decoded.
    #[error("native API message could not be decoded")]
    Decode,

    /// A protobuf body could not be encoded.
    #[error("native API message could not be encoded")]
    Encode,

    /// The peer closed the socket or the read task ended.
    #[error("native API peer closed the connection")]
    Disconnected,

    /// A reply did not arrive before the deadline.
    #[error("timed out waiting for {0}")]
    Timeout(&'static str),

    /// Filesystem or process I/O failed.
    #[error("i/o: {0}")]
    Io(#[from] io::Error),

    /// `PipeWire`, the encoder, or the HTTP stream failed.
    #[error("audio bridge: {0}")]
    Audio(String),

    /// No X11 window matched the configured title and class.
    #[error("target window was not found")]
    WindowNotFound,

    /// mDNS browse failed.
    #[error("discovery failed: {0}")]
    Discovery(String),
}
