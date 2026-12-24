//! `PipeWire` virtual microphone and speaker, removed on drop.

use std::net::UdpSocket;
use std::process::Stdio;

use bytes::Bytes;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};

use super::http::SpeakerServer;
use crate::config::Config;
use crate::error::Error;

const MIC_SINK: &str = "speech_to_grok_mic";
const MIC_SOURCE: &str = "speech_to_grok_mic_src";
const SPEAKER_SINK: &str = "speech_to_grok_speaker";

/// Virtual devices plus the HTTP stream the device plays.
pub struct AudioBridge {
    module_ids: Vec<u32>,
    children: Vec<Child>,
    mic: Option<ChildStdin>,
    server: Option<SpeakerServer>,
    /// URL passed to the device media player.
    pub url: String,
}

impl AudioBridge {
    /// Create the virtual devices, encoder, and HTTP server.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Audio`] when `pactl`, `pw-play`, `pw-record`, or `ffmpeg` fails.
    pub async fn start(config: &Config) -> Result<Self, Error> {
        unload_stale().await?;
        let mut module_ids = Vec::new();
        let bridge = async {
            module_ids.push(load_sink(MIC_SINK, &config.virtual_mic_name).await?);
            module_ids.push(load_remap(&config.virtual_mic_name).await?);
            module_ids.push(load_sink(SPEAKER_SINK, &config.virtual_speaker_name).await?);
            let server = SpeakerServer::bind(config.audio_bind_addr()?).await?;
            let host = advertise_host(&config.audio_advertise_host)?;
            let url = speaker_url(&host, server.local_addr().port());
            let mut children = Vec::new();
            children.extend(spawn_speaker(&server)?);
            let (play, mic) = spawn_player()?;
            children.push(play);
            Ok::<_, Error>(Self {
                module_ids: module_ids.clone(),
                children,
                mic: Some(mic),
                server: Some(server),
                url,
            })
        }
        .await;
        match bridge {
            Ok(bridge) => Ok(bridge),
            Err(error) => {
                unload_ids(&module_ids).await;
                Err(error)
            }
        }
    }

    /// Write 16 kHz mono s16le PCM into the virtual microphone.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Audio`] when `pw-play` has exited.
    pub async fn push_pcm(&mut self, pcm: &[u8]) -> Result<(), Error> {
        let Some(mic) = self.mic.as_mut() else {
            return Err(Error::Audio("microphone player is not running".to_owned()));
        };
        mic.write_all(pcm)
            .await
            .map_err(|err| Error::Audio(err.to_string()))
    }

    /// Stop processes and unload `PipeWire` modules.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Audio`] when a module cannot be unloaded. Processes are
    /// still signalled first.
    pub async fn shutdown(mut self) -> Result<(), Error> {
        drop(self.mic.take());
        for child in &mut self.children {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        if let Some(server) = self.server.take() {
            server.shutdown().await;
        }
        let ids = std::mem::take(&mut self.module_ids);
        unload_ids(&ids).await;
        Ok(())
    }
}

impl Drop for AudioBridge {
    fn drop(&mut self) {
        for child in &mut self.children {
            let _ = child.start_kill();
        }
        for id in self.module_ids.iter().rev() {
            let _ = std::process::Command::new("pactl")
                .args(["unload-module", &id.to_string()])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
}

fn spawn_player() -> Result<(Child, ChildStdin), Error> {
    let mut child = Command::new("pw-play")
        .args([
            "--target",
            MIC_SINK,
            "--raw",
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "s16",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| Error::Audio(format!("pw-play: {err}")))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| Error::Audio("pw-play stdin was not piped".to_owned()))?;
    Ok((child, stdin))
}

fn spawn_speaker(server: &SpeakerServer) -> Result<Vec<Child>, Error> {
    let mut recorder = Command::new("pw-record")
        .args([
            "--target",
            &format!("{SPEAKER_SINK}.monitor"),
            "--raw",
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "s16",
            "-",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| Error::Audio(format!("pw-record: {err}")))?;
    let mut encoder = ffmpeg_command()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| Error::Audio(format!("ffmpeg: {err}")))?;
    let record_out = recorder
        .stdout
        .take()
        .ok_or_else(|| Error::Audio("pw-record stdout was not piped".to_owned()))?;
    let encode_in = encoder
        .stdin
        .take()
        .ok_or_else(|| Error::Audio("ffmpeg stdin was not piped".to_owned()))?;
    let encode_out = encoder
        .stdout
        .take()
        .ok_or_else(|| Error::Audio("ffmpeg stdout was not piped".to_owned()))?;
    tokio::spawn(async move {
        let mut record_out = record_out;
        let mut encode_in = encode_in;
        let _ = tokio::io::copy(&mut record_out, &mut encode_in).await;
        let _ = encode_in.shutdown().await;
    });
    let tx = server.audio_sender();
    tokio::spawn(async move {
        let mut encode_out = encode_out;
        let mut buf = vec![0_u8; 4096];
        loop {
            match encode_out.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(size) => {
                    let _ = tx.send(Bytes::copy_from_slice(&buf[..size]));
                }
            }
        }
    });
    Ok(vec![recorder, encoder])
}

/// `ffmpeg` invocation that encodes 16 kHz mono s16le PCM to 64 kbit MP3 on pipes.
#[must_use]
pub fn ffmpeg_command() -> Command {
    let mut command = Command::new("ffmpeg");
    command.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "s16le",
        "-ar",
        "16000",
        "-ac",
        "1",
        "-i",
        "pipe:0",
        "-c:a",
        "libmp3lame",
        "-b:a",
        "64k",
        "-f",
        "mp3",
        "-write_xing",
        "0",
        "-id3v2_version",
        "0",
        "pipe:1",
    ]);
    command
}

fn speaker_url(host: &str, port: u16) -> String {
    format!("http://{}:{port}/speaker.mp3", bracket_host(host))
}

fn description_property(description: &str) -> String {
    let cleaned = description.replace('"', "'");
    format!("device.description=\"{cleaned}\"")
}

async fn load_sink(name: &str, description: &str) -> Result<u32, Error> {
    let properties = format!("sink_properties={}", description_property(description));
    let output = pactl(&[
        "load-module".to_owned(),
        "module-null-sink".to_owned(),
        format!("sink_name={name}"),
        properties,
    ])
    .await?;
    parse_module_id(&output)
}

async fn load_remap(description: &str) -> Result<u32, Error> {
    let properties = format!("source_properties={}", description_property(description));
    let output = pactl(&[
        "load-module".to_owned(),
        "module-remap-source".to_owned(),
        format!("master={MIC_SINK}.monitor"),
        format!("source_name={MIC_SOURCE}"),
        properties,
    ])
    .await?;
    parse_module_id(&output)
}

async fn unload_stale() -> Result<(), Error> {
    let listed = pactl(&["list".to_owned(), "short".to_owned(), "modules".to_owned()]).await?;
    let mut ids = Vec::new();
    for line in listed.lines() {
        if line.contains(MIC_SINK) || line.contains(MIC_SOURCE) || line.contains(SPEAKER_SINK) {
            if let Some(id) = line
                .split_whitespace()
                .next()
                .and_then(|token| token.parse().ok())
            {
                ids.push(id);
            }
        }
    }
    ids.sort_unstable();
    ids.reverse();
    unload_ids(&ids).await;
    Ok(())
}

async fn unload_ids(ids: &[u32]) {
    for id in ids.iter().rev() {
        let _ = pactl(&["unload-module".to_owned(), id.to_string()]).await;
    }
}

fn parse_module_id(output: &str) -> Result<u32, Error> {
    output
        .trim()
        .parse()
        .map_err(|_| Error::Audio(format!("pactl did not return a module id: {output}")))
}

async fn pactl(args: &[String]) -> Result<String, Error> {
    let output = Command::new("pactl")
        .args(args)
        .output()
        .await
        .map_err(|err| Error::Audio(format!("pactl: {err}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(Error::Audio(format!("pactl failed: {stderr}")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn advertise_host(configured: &str) -> Result<String, Error> {
    if !configured.is_empty() {
        return Ok(configured.to_owned());
    }
    let socket = UdpSocket::bind("0.0.0.0:0").map_err(|err| Error::Audio(err.to_string()))?;
    socket
        .connect("192.0.2.1:9")
        .map_err(|err| Error::Audio(err.to_string()))?;
    Ok(socket
        .local_addr()
        .map_err(|err| Error::Audio(err.to_string()))?
        .ip()
        .to_string())
}

fn bracket_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    }
}

/// Encode a PCM buffer to MP3. Used by tests.
///
/// # Errors
///
/// Returns [`Error::Audio`] when `ffmpeg` cannot be started or exits with an error.
#[cfg(test)]
pub async fn encode_pcm_mp3(pcm: &[u8]) -> Result<Vec<u8>, Error> {
    let mut child = ffmpeg_command()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|err| Error::Audio(err.to_string()))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| Error::Audio("ffmpeg stdin missing".to_owned()))?;
    stdin.write_all(pcm).await?;
    drop(stdin);
    let output = child.wait_with_output().await?;
    if !output.status.success() {
        return Err(Error::Audio(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use super::{
        AudioBridge, MIC_SINK, MIC_SOURCE, SPEAKER_SINK, bracket_host, description_property,
        encode_pcm_mp3, speaker_url,
    };
    use crate::config::Config;
    use tokio::process::Command;

    #[tokio::test]
    #[ignore = "needs ffmpeg on the host; run with --include-ignored"]
    async fn ffmpeg_encodes_silence_to_mp3() {
        let pcm = vec![0_u8; 32_000];
        let mp3 = encode_pcm_mp3(&pcm).await.expect("ffmpeg");
        assert!(mp3.len() > 4, "short output {}", mp3.len());
        assert_eq!(mp3[0], 0xff);
    }

    #[test]
    fn quotes_descriptions_and_brackets_ipv6() {
        assert_eq!(
            description_property("Voice PE Mic"),
            "device.description=\"Voice PE Mic\""
        );
        assert_eq!(bracket_host("2001:db8::1"), "[2001:db8::1]");
        assert_eq!(
            speaker_url("127.0.0.1", 8095),
            "http://127.0.0.1:8095/speaker.mp3"
        );
    }

    #[tokio::test]
    #[ignore = "needs PipeWire (pactl) on the host; run with --include-ignored"]
    async fn bridge_unloads_its_modules() {
        let config = Config::from_pairs([
            ("STG_AUDIO_BIND", "127.0.0.1"),
            ("STG_AUDIO_PORT", "0"),
            ("STG_AUDIO_ADVERTISE_HOST", "127.0.0.1"),
        ])
        .expect("config");
        let bridge = AudioBridge::start(&config).await.expect("start");
        assert!(bridge.url.starts_with("http://127.0.0.1:"));
        assert!(bridge.url.ends_with("/speaker.mp3"));
        bridge.shutdown().await.expect("shutdown");
        let output = Command::new("pactl")
            .args(["list", "short", "modules"])
            .output()
            .await
            .expect("pactl");
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(!text.contains(MIC_SINK), "{text}");
        assert!(!text.contains(MIC_SOURCE), "{text}");
        assert!(!text.contains(SPEAKER_SINK), "{text}");
    }
}
