//! Client connection to a device that speaks the native API.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use bytes::BytesMut;
use esphome_native_api::parser::ProtoMessage;
use esphome_native_api::proto::{AuthenticationResponse, HelloResponse};
use noise_protocol::CipherState;
use noise_rust_crypto::ChaCha20Poly1305;
use tokio::io::{AsyncReadExt, AsyncWriteExt, ReadHalf, WriteHalf};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::codec::{decode_parts, decode_plain_body, encode_parts, encode_plain_body};
use crate::entities::{Catalog, DeviceIdentity};
use crate::error::Error;
use crate::frame::{encode_noise_frame, encode_plain_frame, pop_frame};
use crate::messages::{
    device_info_request, disconnect_request, disconnect_response, get_time_response, hello_request,
    legacy_connect_request, list_entities_request, ping_response, subscribe_states_request,
    subscribe_voice_assistant,
};
use crate::noise::{self, Transport};

const SETUP_TIMEOUT: Duration = Duration::from_secs(8);
const LEGACY_CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

/// A device message with the time the reader task received it.
#[derive(Debug)]
pub struct Received {
    /// When the reader task decoded the message.
    pub at: Instant,
    /// The message, or the reader error.
    pub message: Result<ProtoMessage, Error>,
}

/// Live client session after hello.
pub struct ApiConnection {
    outbound: mpsc::Sender<ProtoMessage>,
    inbound: mpsc::Receiver<Received>,
    early: VecDeque<(Instant, ProtoMessage)>,
    writer: JoinHandle<()>,
    reader: JoinHandle<()>,
    /// Device name from the Noise hello, when encryption is used.
    pub peer_name: Option<String>,
}

impl ApiConnection {
    /// Open a plaintext or Noise connection and complete hello.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Connect`] when the TCP connection fails,
    /// [`Error::Handshake`] when Noise or hello fails, [`Error::NoiseKey`] when
    /// the key length is wrong, or [`Error::Timeout`] when the device stays silent.
    pub async fn connect(addr: SocketAddr, psk: Option<&[u8]>) -> Result<Self, Error> {
        let stream = TcpStream::connect(addr)
            .await
            .map_err(|source| Error::Connect {
                host: addr.ip().to_string(),
                port: addr.port(),
                source,
            })?;
        let _ = stream.set_nodelay(true);
        Self::from_stream(stream, psk).await
    }

    /// Handshake an existing stream, then exchange hello and the legacy connect message.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Handshake`], [`Error::Frame`], [`Error::Disconnected`], or
    /// [`Error::Timeout`].
    pub async fn from_stream(stream: TcpStream, psk: Option<&[u8]>) -> Result<Self, Error> {
        let opened = if let Some(key) = psk {
            split_noise(stream, key).await?
        } else {
            let (read, write) = tokio::io::split(stream);
            Opened {
                read,
                write,
                encrypted: false,
                encrypt: None,
                decrypt: None,
                peer_name: None,
            }
        };
        let (outbound, outbound_rx) = mpsc::channel(32);
        let (inbound_tx, inbound) = mpsc::channel(64);
        let writer = tokio::spawn(write_loop(
            opened.write,
            outbound_rx,
            opened.encrypted,
            opened.encrypt,
        ));
        let reader = tokio::spawn(read_loop(
            opened.read,
            inbound_tx,
            outbound.clone(),
            opened.encrypted,
            opened.decrypt,
        ));
        let mut connection = Self {
            outbound,
            inbound,
            early: VecDeque::new(),
            writer,
            reader,
            peer_name: opened.peer_name,
        };
        connection.finish_setup().await?;
        Ok(connection)
    }

    /// Send one message.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Disconnected`] when the writer has stopped.
    pub async fn send(&self, message: ProtoMessage) -> Result<(), Error> {
        self.outbound
            .send(message)
            .await
            .map_err(|_| Error::Disconnected)
    }

    /// Next application message, after automatic ping and time replies.
    ///
    /// # Errors
    ///
    /// Returns the reader error, or [`Error::Disconnected`] when the reader ends.
    pub async fn recv(&mut self) -> Result<ProtoMessage, Error> {
        self.recv_timed().await.message
    }

    /// Next application message with its reception time.
    pub async fn recv_timed(&mut self) -> Received {
        if let Some((at, message)) = self.early.pop_front() {
            return Received {
                at,
                message: Ok(message),
            };
        }
        match self.inbound.recv().await {
            Some(item) => item,
            None => Received {
                at: Instant::now(),
                message: Err(Error::Disconnected),
            },
        }
    }

    /// Next already received message with its reception time, if any.
    pub fn try_recv_timed(&mut self) -> Option<Received> {
        if let Some((at, message)) = self.early.pop_front() {
            return Some(Received {
                at,
                message: Ok(message),
            });
        }
        self.inbound.try_recv().ok()
    }

    /// Read until `deadline` for a message accepted by `pred`. Other messages are kept.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Timeout`] when nothing accepted arrives in time.
    pub async fn recv_where<F>(
        &mut self,
        label: &'static str,
        limit: Duration,
        mut pred: F,
    ) -> Result<ProtoMessage, Error>
    where
        F: FnMut(&ProtoMessage) -> bool,
    {
        let mut deferred = VecDeque::new();
        while let Some((_, message)) = self.early.pop_front() {
            if pred(&message) {
                self.early.append(&mut deferred);
                return Ok(message);
            }
            deferred.push_back((Instant::now(), message));
        }
        self.early.append(&mut deferred);
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(Error::Timeout(label));
            }
            let message = match timeout(remaining, self.recv_fresh()).await {
                Ok(item) => item?,
                Err(_) => return Err(Error::Timeout(label)),
            };
            if pred(&message) {
                return Ok(message);
            }
            self.early.push_back((Instant::now(), message));
        }
    }

    async fn recv_fresh(&mut self) -> Result<ProtoMessage, Error> {
        match self.inbound.recv().await {
            Some(item) => item.message,
            None => Err(Error::Disconnected),
        }
    }

    /// Query device identity.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Timeout`] or a connection error when the reply is missing.
    pub async fn device_info(&mut self) -> Result<DeviceIdentity, Error> {
        self.send(device_info_request()).await?;
        let message = self
            .recv_where("device info", SETUP_TIMEOUT, |item| {
                matches!(item, ProtoMessage::DeviceInfoResponse(_))
            })
            .await?;
        match message {
            ProtoMessage::DeviceInfoResponse(info) => Ok(DeviceIdentity::from_proto(&info)),
            _ => Err(Error::Decode),
        }
    }

    /// Query the entity list.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Timeout`] when `ListEntitiesDoneResponse` does not arrive.
    pub async fn list_entities(&mut self) -> Result<Catalog, Error> {
        self.send(list_entities_request()).await?;
        let mut catalog = Catalog::default();
        let mut deferred = VecDeque::new();
        let deadline = tokio::time::Instant::now() + SETUP_TIMEOUT;
        loop {
            let message = self.next_until(deadline, "entity list").await?;
            if matches!(message, ProtoMessage::ListEntitiesDoneResponse(_)) {
                break;
            }
            if !catalog.push(&message) {
                deferred.push_back((Instant::now(), message));
            }
        }
        self.early.append(&mut deferred);
        Ok(catalog)
    }

    async fn next_until(
        &mut self,
        deadline: tokio::time::Instant,
        label: &'static str,
    ) -> Result<ProtoMessage, Error> {
        if let Some((_, message)) = self.early.pop_front() {
            return Ok(message);
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(Error::Timeout(label));
        }
        match timeout(remaining, self.recv_fresh()).await {
            Ok(item) => item,
            Err(_) => Err(Error::Timeout(label)),
        }
    }

    /// Subscribe to states and voice-assistant audio.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Disconnected`] when the socket closes while sending.
    pub async fn subscribe(&self) -> Result<(), Error> {
        self.send(subscribe_states_request()).await?;
        self.send(subscribe_voice_assistant()).await
    }

    /// Ask the device to disconnect and stop the read and write tasks.
    pub async fn close(self) {
        let _ = self.outbound.send(disconnect_request()).await;
        drop(self.outbound);
        let _ = timeout(Duration::from_secs(1), self.writer).await;
        self.reader.abort();
    }

    async fn finish_setup(&mut self) -> Result<(), Error> {
        if let Some(peer) = &self.peer_name {
            tracing::debug!(%peer, "noise transport is up");
        }
        self.send(hello_request()).await?;
        let hello = self
            .recv_where("hello", SETUP_TIMEOUT, |item| {
                matches!(item, ProtoMessage::HelloResponse(_))
            })
            .await?;
        if let ProtoMessage::HelloResponse(HelloResponse {
            api_version_major,
            name,
            ..
        }) = hello
        {
            tracing::info!(api_version_major, name = %name, "native API hello complete");
        }
        self.send(legacy_connect_request()).await?;
        match timeout(LEGACY_CONNECT_TIMEOUT, self.recv()).await {
            Ok(Ok(ProtoMessage::AuthenticationResponse(AuthenticationResponse {
                invalid_password: true,
            }))) => Err(Error::Handshake(
                "device rejected the legacy connect message".to_owned(),
            )),
            Ok(Ok(ProtoMessage::AuthenticationResponse(_))) => Ok(()),
            Ok(Ok(other)) => {
                self.early.push_back((Instant::now(), other));
                Ok(())
            }
            Ok(Err(error)) => Err(error),
            Err(_) => {
                tracing::debug!("device did not answer the legacy connect message");
                Ok(())
            }
        }
    }
}

struct Opened {
    read: ReadHalf<TcpStream>,
    write: WriteHalf<TcpStream>,
    encrypted: bool,
    encrypt: Option<CipherState<ChaCha20Poly1305>>,
    decrypt: Option<CipherState<ChaCha20Poly1305>>,
    peer_name: Option<String>,
}

async fn split_noise(mut stream: TcpStream, psk: &[u8]) -> Result<Opened, Error> {
    let (state, message) = noise::initiator_message(psk)?;
    stream.write_all(&encode_noise_frame(&[])?).await?;
    let mut payload = vec![0x00];
    payload.extend(message);
    stream.write_all(&encode_noise_frame(&payload)?).await?;
    stream.flush().await?;

    let mut buf = BytesMut::new();
    let server_hello = read_noise_frame(&mut stream, &mut buf).await?;
    let (name, _mac) = noise::parse_server_hello(&server_hello)?;
    let handshake = read_noise_frame(&mut stream, &mut buf).await?;
    if handshake.first().copied() != Some(0x00) {
        return Err(Error::Handshake(
            "handshake response marker was not 0".to_owned(),
        ));
    }
    if !buf.is_empty() {
        return Err(Error::Handshake("bytes followed the handshake".to_owned()));
    }
    let Transport { encrypt, decrypt } = noise::finish_initiator(state, &handshake[1..])?;
    let (read, write) = tokio::io::split(stream);
    Ok(Opened {
        read,
        write,
        encrypted: true,
        encrypt: Some(encrypt),
        decrypt: Some(decrypt),
        peer_name: Some(name),
    })
}

async fn read_noise_frame(stream: &mut TcpStream, buf: &mut BytesMut) -> Result<Vec<u8>, Error> {
    let mut scratch = [0_u8; 2048];
    loop {
        if let Some(frame) = pop_frame(buf, true)? {
            return Ok(frame);
        }
        let read = timeout(SETUP_TIMEOUT, stream.read(&mut scratch))
            .await
            .map_err(|_| Error::Timeout("noise handshake"))??;
        if read == 0 {
            return Err(Error::Disconnected);
        }
        buf.extend_from_slice(&scratch[..read]);
    }
}

pub(crate) async fn write_loop(
    mut write: WriteHalf<TcpStream>,
    mut outbound: mpsc::Receiver<ProtoMessage>,
    encrypted: bool,
    mut encrypt: Option<CipherState<ChaCha20Poly1305>>,
) {
    while let Some(message) = outbound.recv().await {
        if write_message(&mut write, &message, encrypted, encrypt.as_mut())
            .await
            .is_err()
        {
            break;
        }
    }
}

pub(crate) async fn write_message(
    write: &mut WriteHalf<TcpStream>,
    message: &ProtoMessage,
    encrypted: bool,
    encrypt: Option<&mut CipherState<ChaCha20Poly1305>>,
) -> Result<(), Error> {
    let frame = if encrypted {
        let cipher =
            encrypt.ok_or_else(|| Error::Handshake("missing encrypt cipher".to_owned()))?;
        let (kind, proto) = encode_parts(message)?;
        encode_noise_frame(&noise::seal(cipher, kind, &proto)?)?
    } else {
        encode_plain_frame(&encode_plain_body(message)?)?
    };
    write.write_all(&frame).await?;
    write.flush().await?;
    Ok(())
}

pub(crate) async fn read_loop(
    mut read: ReadHalf<TcpStream>,
    inbound: mpsc::Sender<Received>,
    outbound: mpsc::Sender<ProtoMessage>,
    encrypted: bool,
    mut decrypt: Option<CipherState<ChaCha20Poly1305>>,
) {
    let mut buf = BytesMut::new();
    let mut scratch = [0_u8; 8192];
    loop {
        match next_frame(&mut read, &mut buf, &mut scratch, encrypted).await {
            Ok(None) => {
                let _ = inbound
                    .send(Received {
                        at: Instant::now(),
                        message: Err(Error::Disconnected),
                    })
                    .await;
                break;
            }
            Err(error) => {
                let _ = inbound
                    .send(Received {
                        at: Instant::now(),
                        message: Err(error),
                    })
                    .await;
                break;
            }
            Ok(Some(body)) => match decode_body(&body, encrypted, decrypt.as_mut()) {
                Ok(None) => {}
                Err(error) => {
                    let _ = inbound
                        .send(Received {
                            at: Instant::now(),
                            message: Err(error),
                        })
                        .await;
                    break;
                }
                Ok(Some(message)) => {
                    if let Some(reply) = automatic_reply(&message) {
                        if outbound.send(reply).await.is_err() {
                            break;
                        }
                        if matches!(message, ProtoMessage::DisconnectRequest(_)) {
                            let _ = inbound
                                .send(Received {
                                    at: Instant::now(),
                                    message: Ok(message),
                                })
                                .await;
                            break;
                        }
                        continue;
                    }
                    let received = Received {
                        at: Instant::now(),
                        message: Ok(message),
                    };
                    if inbound.send(received).await.is_err() {
                        break;
                    }
                }
            },
        }
    }
}

async fn next_frame(
    read: &mut ReadHalf<TcpStream>,
    buf: &mut BytesMut,
    scratch: &mut [u8],
    encrypted: bool,
) -> Result<Option<Vec<u8>>, Error> {
    loop {
        if let Some(frame) = pop_frame(buf, encrypted)? {
            return Ok(Some(frame));
        }
        let size = read.read(scratch).await?;
        if size == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&scratch[..size]);
    }
}

fn decode_body(
    body: &[u8],
    encrypted: bool,
    decrypt: Option<&mut CipherState<ChaCha20Poly1305>>,
) -> Result<Option<ProtoMessage>, Error> {
    if !encrypted {
        return decode_plain_body(body);
    }
    let cipher = decrypt.ok_or_else(|| Error::Handshake("missing decrypt cipher".to_owned()))?;
    let (kind, proto) = noise::open(cipher, body)?;
    decode_parts(kind, &proto)
}

fn automatic_reply(message: &ProtoMessage) -> Option<ProtoMessage> {
    match message {
        ProtoMessage::PingRequest(_) => Some(ping_response()),
        ProtoMessage::GetTimeRequest(_) => Some(get_time_response()),
        ProtoMessage::DisconnectRequest(_) => Some(disconnect_response()),
        _ => None,
    }
}
