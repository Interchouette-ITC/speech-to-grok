//! In-process native API device for tests.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::BytesMut;
use esphome_native_api::parser::ProtoMessage;
use noise_protocol::CipherState;
use noise_rust_crypto::ChaCha20Poly1305;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::connection::{read_loop, write_loop};
use crate::error::Error;
use crate::frame::{encode_noise_frame, pop_frame};
use crate::messages::{
    disconnect_response, hello_response, legacy_connect_response, list_done, sample_device_info,
    sample_entities,
};
use crate::noise;

const DEVICE_NAME: &str = "ha-voice-pe";
const DEVICE_MAC: &str = "20:F8:3B:0A:67:44";

/// What the test device should accept.
#[derive(Clone)]
pub struct MockOptions {
    /// Complete a Noise handshake before protobuf messages.
    pub encrypted: bool,
    /// 32-byte pre-shared key used when `encrypted` is set.
    pub psk: Vec<u8>,
    /// Close after the hello response so the client must reconnect.
    pub drop_after_hello: bool,
}

/// Messages the client sent, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum Seen {
    /// `HelloRequest`.
    Hello,
    /// Legacy connect / authentication request.
    Auth,
    /// `DeviceInfoRequest`.
    DeviceInfo,
    /// `ListEntitiesRequest`.
    List,
    /// `SubscribeStatesRequest`.
    SubscribeStates,
    /// `SubscribeVoiceAssistantRequest`.
    SubscribeVoice,
    /// `PingResponse` from the client.
    PingResponse,
    /// `VoiceAssistantResponse`.
    VoiceResponse {
        /// Device should treat the pipeline as failed when set.
        error: bool,
    },
    /// `VoiceAssistantEventResponse.event_type`.
    VoiceEvent(i32),
    /// `MediaPlayerCommandRequest`.
    Media {
        /// Command enum value.
        command: i32,
        /// Media URL, empty when the command has none.
        url: String,
    },
    /// `DisconnectRequest`.
    Disconnect,
}

/// TCP device bound on localhost.
pub struct MockDevice {
    addr: std::net::SocketAddr,
    inject: mpsc::Sender<ProtoMessage>,
    seen: Arc<Mutex<Vec<Seen>>>,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl MockDevice {
    /// Bind `127.0.0.1:0` and serve until dropped.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] when the socket cannot be bound.
    pub async fn bind(options: MockOptions) -> Result<Self, Error> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (inject, inject_rx) = mpsc::channel(16);
        let (shutdown, stop) = watch::channel(false);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_task = Arc::clone(&seen);
        let task = tokio::spawn(accept_loop(listener, options, inject_rx, seen_task, stop));
        Ok(Self {
            addr,
            inject,
            seen,
            shutdown,
            task,
        })
    }

    /// Address of the listener.
    #[must_use]
    pub const fn addr(&self) -> std::net::SocketAddr {
        self.addr
    }

    /// Queue a device-originated message for the active connection.
    pub async fn inject(&self, message: ProtoMessage) {
        let _ = self.inject.send(message).await;
    }

    /// Client messages recorded so far.
    #[must_use]
    pub fn seen(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl Drop for MockDevice {
    fn drop(&mut self) {
        let _ = self.shutdown.send(true);
        self.task.abort();
    }
}

async fn accept_loop(
    listener: TcpListener,
    options: MockOptions,
    mut inject: mpsc::Receiver<ProtoMessage>,
    seen: Arc<Mutex<Vec<Seen>>>,
    mut stop: watch::Receiver<bool>,
) {
    let mut current: Option<mpsc::Sender<ProtoMessage>> = None;
    let mut peers = 0_u32;
    loop {
        tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { break };
                let _ = stream.set_nodelay(true);
                let (tx, rx) = mpsc::channel(16);
                current = Some(tx);
                peers = peers.saturating_add(1);
                let seen = Arc::clone(&seen);
                let stop = stop.clone();
                let mut options = options.clone();
                options.drop_after_hello = options.drop_after_hello && peers == 1;
                tokio::spawn(async move {
                    if let Err(error) = handle_connection(stream, rx, seen, stop, &options).await {
                        tracing::debug!(%error, "mock peer closed");
                    }
                });
            }
            Some(message) = inject.recv() => {
                if let Some(tx) = &current {
                    if tx.send(message).await.is_err() {
                        current = None;
                    }
                }
            }
        }
    }
}

async fn handle_connection(
    stream: TcpStream,
    inject: mpsc::Receiver<ProtoMessage>,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: watch::Receiver<bool>,
    options: &MockOptions,
) -> Result<(), Error> {
    if options.encrypted {
        let (read, write, encrypt, decrypt) = accept_noise(stream, &options.psk).await?;
        pump(PumpLink {
            read,
            write,
            encrypted: true,
            encrypt: Some(encrypt),
            decrypt: Some(decrypt),
            inject,
            seen,
            stop,
            drop_after_hello: options.drop_after_hello,
        })
        .await;
    } else {
        let (read, write) = tokio::io::split(stream);
        pump(PumpLink {
            read,
            write,
            encrypted: false,
            encrypt: None,
            decrypt: None,
            inject,
            seen,
            stop,
            drop_after_hello: options.drop_after_hello,
        })
        .await;
    }
    Ok(())
}

async fn accept_noise(
    mut stream: TcpStream,
    psk: &[u8],
) -> Result<
    (
        tokio::io::ReadHalf<TcpStream>,
        tokio::io::WriteHalf<TcpStream>,
        CipherState<ChaCha20Poly1305>,
        CipherState<ChaCha20Poly1305>,
    ),
    Error,
> {
    let mut buf = BytesMut::new();
    let hello = read_noise_frame(&mut stream, &mut buf).await?;
    if !hello.is_empty() {
        return Err(Error::Handshake("expected an empty noise hello".to_owned()));
    }
    let handshake = read_noise_frame(&mut stream, &mut buf).await?;
    if handshake.first().copied() != Some(0x00) {
        return Err(Error::Handshake(
            "noise handshake marker was not 0".to_owned(),
        ));
    }
    let (reply, transport) = noise::responder_reply(psk, &handshake[1..])?;
    if !buf.is_empty() {
        return Err(Error::Handshake(
            "bytes followed the noise handshake".to_owned(),
        ));
    }
    let server_hello = noise::server_hello_payload(DEVICE_NAME, DEVICE_MAC);
    stream
        .write_all(&encode_noise_frame(&server_hello)?)
        .await?;
    let mut marked = vec![0x00];
    marked.extend(reply);
    stream.write_all(&encode_noise_frame(&marked)?).await?;
    stream.flush().await?;
    let (read, write) = tokio::io::split(stream);
    Ok((read, write, transport.encrypt, transport.decrypt))
}

async fn read_noise_frame(stream: &mut TcpStream, buf: &mut BytesMut) -> Result<Vec<u8>, Error> {
    let mut scratch = [0_u8; 2048];
    loop {
        if let Some(frame) = pop_frame(buf, true)? {
            return Ok(frame);
        }
        let size = timeout(Duration::from_secs(2), stream.read(&mut scratch))
            .await
            .map_err(|_| Error::Timeout("mock noise"))??;
        if size == 0 {
            return Err(Error::Disconnected);
        }
        buf.extend_from_slice(&scratch[..size]);
    }
}

struct PumpLink {
    read: tokio::io::ReadHalf<TcpStream>,
    write: tokio::io::WriteHalf<TcpStream>,
    encrypted: bool,
    encrypt: Option<CipherState<ChaCha20Poly1305>>,
    decrypt: Option<CipherState<ChaCha20Poly1305>>,
    inject: mpsc::Receiver<ProtoMessage>,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: watch::Receiver<bool>,
    drop_after_hello: bool,
}

async fn pump(link: PumpLink) {
    let PumpLink {
        read,
        write,
        encrypted,
        encrypt,
        decrypt,
        mut inject,
        seen,
        mut stop,
        drop_after_hello,
    } = link;
    let (outbound, outbound_rx) = mpsc::channel(32);
    let (inbound_tx, mut inbound) = mpsc::channel(64);
    let writer = tokio::spawn(write_loop(write, outbound_rx, encrypted, encrypt));
    let reader = tokio::spawn(read_loop(
        read,
        inbound_tx,
        outbound.clone(),
        encrypted,
        decrypt,
    ));
    loop {
        tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    break;
                }
            }
            Some(message) = inject.recv() => {
                if outbound.send(message).await.is_err() {
                    break;
                }
            }
            incoming = inbound.recv() => {
                let Some(item) = incoming else { break };
                let Ok(message) = item.message else { break };
                if !answer(&outbound, &seen, message, drop_after_hello).await {
                    break;
                }
            }
        }
    }
    drop(outbound);
    reader.abort();
    let _ = reader.await;
    let _ = timeout(Duration::from_secs(1), writer).await;
}

async fn answer(
    outbound: &mpsc::Sender<ProtoMessage>,
    seen: &Arc<Mutex<Vec<Seen>>>,
    message: ProtoMessage,
    drop_after_hello: bool,
) -> bool {
    remember(seen, &message);
    if matches!(message, ProtoMessage::DisconnectRequest(_)) {
        let _ = outbound.send(disconnect_response()).await;
        return false;
    }
    let replies = replies_for(&message);
    for reply in replies {
        if outbound.send(reply).await.is_err() {
            return false;
        }
    }
    !(drop_after_hello && matches!(message, ProtoMessage::HelloRequest(_)))
}

fn replies_for(message: &ProtoMessage) -> Vec<ProtoMessage> {
    match message {
        ProtoMessage::HelloRequest(_) => vec![hello_response(DEVICE_NAME)],
        ProtoMessage::AuthenticationRequest(_) => vec![legacy_connect_response()],
        ProtoMessage::DeviceInfoRequest(_) => vec![sample_device_info(DEVICE_NAME)],
        ProtoMessage::ListEntitiesRequest(_) => {
            let mut messages = sample_entities();
            messages.push(list_done());
            messages
        }
        _ => Vec::new(),
    }
}

fn remember(seen: &Arc<Mutex<Vec<Seen>>>, message: &ProtoMessage) {
    let Some(item) = classify(message) else {
        return;
    };
    seen.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(item);
}

fn classify(message: &ProtoMessage) -> Option<Seen> {
    Some(match message {
        ProtoMessage::HelloRequest(_) => Seen::Hello,
        ProtoMessage::AuthenticationRequest(_) => Seen::Auth,
        ProtoMessage::DeviceInfoRequest(_) => Seen::DeviceInfo,
        ProtoMessage::ListEntitiesRequest(_) => Seen::List,
        ProtoMessage::SubscribeStatesRequest(_) => Seen::SubscribeStates,
        ProtoMessage::SubscribeVoiceAssistantRequest(_) => Seen::SubscribeVoice,
        ProtoMessage::PingResponse(_) => Seen::PingResponse,
        ProtoMessage::VoiceAssistantResponse(body) => Seen::VoiceResponse { error: body.error },
        ProtoMessage::VoiceAssistantEventResponse(body) => Seen::VoiceEvent(body.event_type),
        ProtoMessage::MediaPlayerCommandRequest(body) => Seen::Media {
            command: body.command,
            url: body.media_url.clone(),
        },
        ProtoMessage::DisconnectRequest(_) => Seen::Disconnect,
        _ => return None,
    })
}
