//! Chunked HTTP server for the speaker stream.

use std::net::SocketAddr;

use bytes::Bytes;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;

use crate::error::Error;

/// Serves `GET /speaker.mp3` as a chunked MP3 stream.
pub struct SpeakerServer {
    local_addr: SocketAddr,
    audio: broadcast::Sender<Bytes>,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl SpeakerServer {
    /// Bind `addr` and accept clients until [`Self::shutdown`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] when the socket cannot be bound.
    pub async fn bind(addr: SocketAddr) -> Result<Self, Error> {
        let listener = TcpListener::bind(addr).await?;
        let local_addr = listener.local_addr()?;
        let (audio, _) = broadcast::channel(32);
        let (shutdown, mut shutdown_rx) = watch::channel(false);
        let audio_task = audio.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((socket, _)) = accepted else { break };
                        let rx = audio_task.subscribe();
                        tokio::spawn(serve_client(socket, rx));
                    }
                }
            }
        });
        Ok(Self {
            local_addr,
            audio,
            shutdown,
            task,
        })
    }

    /// Address the listener actually bound.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Sender used by the encoder task.
    #[must_use]
    pub fn audio_sender(&self) -> broadcast::Sender<Bytes> {
        self.audio.clone()
    }

    /// Publish one block of encoded audio.
    #[cfg(test)]
    pub fn publish(&self, chunk: Bytes) {
        let _ = self.audio.send(chunk);
    }

    /// Active stream subscribers. Tests wait for this before publishing.
    #[cfg(test)]
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.audio.receiver_count()
    }

    /// Stop accepting clients.
    pub async fn shutdown(self) {
        let _ = self.shutdown.send(true);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), self.task).await;
    }
}

async fn serve_client(mut socket: TcpStream, mut audio: broadcast::Receiver<Bytes>) {
    let mut header = Vec::new();
    let mut scratch = [0_u8; 1024];
    loop {
        if header.windows(4).any(|window| window == b"\r\n\r\n") || header.len() > 8192 {
            break;
        }
        match socket.read(&mut scratch).await {
            Ok(0) | Err(_) => return,
            Ok(size) => header.extend_from_slice(&scratch[..size]),
        }
    }
    let request = String::from_utf8_lossy(&header);
    let path = request.split_whitespace().nth(1).unwrap_or("");
    if path != "/speaker.mp3" {
        let body = b"not found";
        let response = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.write_all(body).await;
        return;
    }
    let intro = b"HTTP/1.1 200 OK\r\nContent-Type: audio/mpeg\r\nTransfer-Encoding: chunked\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
    if socket.write_all(intro).await.is_err() {
        return;
    }
    loop {
        match audio.recv().await {
            Ok(chunk) => {
                if write_chunk(&mut socket, &chunk).await.is_err() {
                    break;
                }
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {}
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
    let _ = socket.write_all(b"0\r\n\r\n").await;
}

async fn write_chunk(socket: &mut TcpStream, chunk: &[u8]) -> std::io::Result<()> {
    if chunk.is_empty() {
        return Ok(());
    }
    socket
        .write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
        .await?;
    socket.write_all(chunk).await?;
    socket.write_all(b"\r\n").await?;
    socket.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[tokio::test]
    async fn streams_published_bytes() {
        let server = SpeakerServer::bind("127.0.0.1:0".parse().expect("addr"))
            .await
            .expect("bind");
        let addr = server.local_addr();
        let client = tokio::spawn(read_speaker(addr));
        let ready = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while server.subscriber_count() == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(ready.is_ok(), "client did not subscribe");
        server.publish(Bytes::from_static(b"hello"));
        let collected = tokio::time::timeout(std::time::Duration::from_secs(2), client)
            .await
            .expect("client timeout")
            .expect("client");
        server.shutdown().await;
        let text = String::from_utf8_lossy(&collected);
        assert!(text.contains("audio/mpeg"), "{text}");
        assert!(text.contains("5\r\nhello\r\n"), "{text}");
    }

    async fn read_speaker(addr: SocketAddr) -> Vec<u8> {
        let mut socket = TcpStream::connect(addr).await.expect("connect");
        socket
            .write_all(b"GET /speaker.mp3 HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .expect("request");
        let mut buf = vec![0_u8; 256];
        let mut collected = Vec::new();
        loop {
            let size =
                tokio::time::timeout(std::time::Duration::from_secs(2), socket.read(&mut buf))
                    .await
                    .expect("timeout")
                    .expect("read");
            if size == 0 {
                break;
            }
            collected.extend_from_slice(&buf[..size]);
            if collected.windows(5).any(|window| window == b"hello") {
                break;
            }
        }
        collected
    }
}
