//! Process configuration from the environment and a local env file.

use std::fmt;
use std::fs::File;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use crate::actions::DeskAction;
use crate::error::Error;

/// Runtime settings. The Noise key is redacted in [`Debug`].
pub struct Config {
    /// Device host name or address. Empty until `run` or `info` needs it.
    pub host: String,
    /// Native API port.
    pub port: u16,
    /// Base64 Noise pre-shared key, when the device requires encryption.
    pub noise_key: Option<String>,
    /// Expected window title.
    pub window_name: String,
    /// Expected `WM_CLASS` instance or class.
    pub window_class: String,
    /// Key chord sent to the matched window.
    pub key_combo: String,
    /// Minimum gap between repeated desk actions.
    pub debounce: Duration,
    /// Center-button voice-assistant trigger.
    pub single_press: DeskAction,
    /// Button event `double_press`.
    pub double_press: DeskAction,
    /// Button event `triple_press`.
    pub triple_press: DeskAction,
    /// Button event `long_press`.
    pub long_press: DeskAction,
    /// Quiet gap after a dial turn before another `dial_turn` may send.
    pub dial_debounce: Duration,
    /// Shortest press that starts dictation. Shorter presses are ignored.
    pub min_press: Duration,
    /// Longest gap between a short tap release and the next short tap start
    /// that still counts as a double tap.
    pub double_tap: Duration,
    /// Idle time while latched after which the latch turns off on its own.
    pub latch_idle: Duration,
    /// Delay between the closing hotkey and the send key when the dial ends long mode.
    pub long_mode_send_delay: Duration,
    /// Text typed, then sent with Return, by a single short tap outside dictation.
    /// Empty disables the like.
    pub like_text: String,
    /// Open the audio bridge when the daemon starts.
    pub audio_enabled: bool,
    /// HTTP bind address for the speaker stream.
    pub audio_bind: String,
    /// HTTP port for the speaker stream.
    pub audio_port: u16,
    /// Host name placed in the media URL. Empty means detect a local address.
    pub audio_advertise_host: String,
    /// `PipeWire` description of the virtual microphone.
    pub virtual_mic_name: String,
    /// `PipeWire` description of the virtual speaker.
    pub virtual_speaker_name: String,
    /// Tracing filter directive.
    pub log_level: String,
}

impl fmt::Debug for Config {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Config")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("noise_key", &self.noise_key.as_ref().map(|_| "<redacted>"))
            .field("window_name", &self.window_name)
            .field("window_class", &self.window_class)
            .field("key_combo", &self.key_combo)
            .field("debounce_ms", &self.debounce.as_millis())
            .field("single_press", &self.single_press)
            .field("double_press", &self.double_press)
            .field("triple_press", &self.triple_press)
            .field("long_press", &self.long_press)
            .field("dial_debounce_ms", &self.dial_debounce.as_millis())
            .field("min_press_ms", &self.min_press.as_millis())
            .field("double_tap_ms", &self.double_tap.as_millis())
            .field("latch_idle_ms", &self.latch_idle.as_millis())
            .field(
                "long_mode_send_delay_ms",
                &self.long_mode_send_delay.as_millis(),
            )
            .field("like_text", &self.like_text)
            .field("audio_enabled", &self.audio_enabled)
            .field("audio_bind", &self.audio_bind)
            .field("audio_port", &self.audio_port)
            .field("audio_advertise_host", &self.audio_advertise_host)
            .field("virtual_mic_name", &self.virtual_mic_name)
            .field("virtual_speaker_name", &self.virtual_speaker_name)
            .field("log_level", &self.log_level)
            .finish()
    }
}

impl Config {
    /// Load `.env` files, then read `STG_*` variables.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`] when a value is present but invalid, and
    /// [`Error::NoiseKey`] when a Noise key is set but not 32 decoded bytes.
    pub fn from_env() -> Result<Self, Error> {
        load_env_files();
        Self::from_pairs(std::env::vars())
    }

    /// Build a configuration from explicit pairs. Useful in tests.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`] or [`Error::NoiseKey`] for invalid values.
    pub fn from_pairs<I, K, V>(pairs: I) -> Result<Self, Error>
    where
        I: IntoIterator<Item = (K, V)>,
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut host = String::new();
        let mut port = 6053_u16;
        let mut noise_key = None;
        let mut window_name = "Grok Bot".to_owned();
        let mut window_class = "grok-bot".to_owned();
        let mut key_combo = "ctrl+d".to_owned();
        let mut debounce_ms = 400_u64;
        let mut single_press = DeskAction::Hotkey;
        let mut double_press = DeskAction::Hotkey;
        let mut triple_press = DeskAction::Hotkey;
        let mut long_press = DeskAction::Hotkey;
        let mut dial_debounce_ms = 1500_u64;
        let mut min_press_ms = 300_u64;
        let mut double_tap_ms = 500_u64;
        let mut latch_idle_ms = 60_000_u64;
        let mut long_mode_send_delay_ms = 800_u64;
        let mut like_text = "👍 ok".to_owned();
        let mut audio_enabled = false;
        let mut audio_bind = "0.0.0.0".to_owned();
        let mut audio_port = 8095_u16;
        let mut audio_advertise_host = String::new();
        let mut virtual_mic_name = "Voice PE Mic".to_owned();
        let mut virtual_speaker_name = "Voice PE Speaker".to_owned();
        let mut log_level = "info".to_owned();

        for (key, value) in pairs {
            let key = key.as_ref();
            let value = value.as_ref().trim();
            if value.is_empty() && key != "STG_AUDIO_ADVERTISE_HOST" && key != "STG_LIKE_TEXT" {
                continue;
            }
            match key {
                "STG_HOST" => value.clone_into(&mut host),
                "STG_PORT" => port = parse_u16(value, "STG_PORT")?,
                "STG_NOISE_KEY" => noise_key = Some(value.to_owned()),
                "STG_WINDOW_NAME" => value.clone_into(&mut window_name),
                "STG_WINDOW_CLASS" => value.clone_into(&mut window_class),
                "STG_KEY_COMBO" => value.clone_into(&mut key_combo),
                "STG_DEBOUNCE_MS" => debounce_ms = parse_u64(value, "STG_DEBOUNCE_MS")?,
                "STG_SINGLE_PRESS_ACTION" => single_press = DeskAction::parse(value)?,
                "STG_DOUBLE_PRESS_ACTION" => double_press = DeskAction::parse(value)?,
                "STG_TRIPLE_PRESS_ACTION" => triple_press = DeskAction::parse(value)?,
                "STG_LONG_PRESS_ACTION" => long_press = DeskAction::parse(value)?,
                "STG_DIAL_DEBOUNCE_MS" => {
                    dial_debounce_ms = parse_u64(value, "STG_DIAL_DEBOUNCE_MS")?;
                }
                "STG_DOUBLE_TAP_MAX_GAP_MS" | "STG_DOUBLE_TAP_MS" => {
                    double_tap_ms = parse_u64(value, key)?;
                }
                "STG_LATCH_IDLE_MS" => latch_idle_ms = parse_u64(value, "STG_LATCH_IDLE_MS")?,
                "STG_LONG_MODE_SEND_DELAY_MS" => {
                    long_mode_send_delay_ms = parse_u64(value, "STG_LONG_MODE_SEND_DELAY_MS")?;
                }
                "STG_LIKE_TEXT" => value.clone_into(&mut like_text),
                "STG_MIN_PRESS_MS" => min_press_ms = parse_u64(value, "STG_MIN_PRESS_MS")?,
                "STG_AUDIO_ENABLED" => audio_enabled = parse_bool(value, "STG_AUDIO_ENABLED")?,
                "STG_AUDIO_BIND" => value.clone_into(&mut audio_bind),
                "STG_AUDIO_PORT" => audio_port = parse_u16(value, "STG_AUDIO_PORT")?,
                "STG_AUDIO_ADVERTISE_HOST" => value.clone_into(&mut audio_advertise_host),
                "STG_VIRTUAL_MIC_NAME" => value.clone_into(&mut virtual_mic_name),
                "STG_VIRTUAL_SPEAKER_NAME" => value.clone_into(&mut virtual_speaker_name),
                "STG_LOG_LEVEL" => value.clone_into(&mut log_level),
                _ => {}
            }
        }

        if let Some(key) = noise_key.as_deref() {
            decode_noise_key(key)?;
        }
        if key_combo.is_empty() || key_combo.chars().any(char::is_control) {
            return Err(Error::Config(
                "STG_KEY_COMBO is empty or contains control characters".to_owned(),
            ));
        }

        Ok(Self {
            host,
            port,
            noise_key,
            window_name,
            window_class,
            key_combo,
            debounce: Duration::from_millis(debounce_ms),
            single_press,
            double_press,
            triple_press,
            long_press,
            dial_debounce: Duration::from_millis(dial_debounce_ms),
            min_press: Duration::from_millis(min_press_ms),
            double_tap: Duration::from_millis(double_tap_ms),
            latch_idle: Duration::from_millis(latch_idle_ms),
            long_mode_send_delay: Duration::from_millis(long_mode_send_delay_ms),
            like_text,
            audio_enabled,
            audio_bind,
            audio_port,
            audio_advertise_host,
            virtual_mic_name,
            virtual_speaker_name,
            log_level,
        })
    }

    /// Host and port required by commands that open a device connection.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`] when `STG_HOST` is empty.
    pub fn require_host(&self) -> Result<(), Error> {
        if self.host.is_empty() {
            return Err(Error::Config("STG_HOST is not set".to_owned()));
        }
        Ok(())
    }

    /// `host:port` text. IPv6 hosts are wrapped in brackets.
    #[must_use]
    pub fn endpoint_label(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// Decoded Noise key, when configured.
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoiseKey`] when the stored key is not valid.
    pub fn noise_psk(&self) -> Result<Option<Vec<u8>>, Error> {
        self.noise_key.as_deref().map(decode_noise_key).transpose()
    }

    /// Bind address of the speaker HTTP server.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`] when `STG_AUDIO_BIND` and `STG_AUDIO_PORT` do not parse.
    pub fn audio_bind_addr(&self) -> Result<SocketAddr, Error> {
        format!("{}:{}", self.audio_bind, self.audio_port)
            .parse()
            .map_err(|_| Error::Config("STG_AUDIO_BIND or STG_AUDIO_PORT is invalid".to_owned()))
    }
}

/// Decode a base64 Noise key into 32 raw bytes.
///
/// # Errors
///
/// Returns [`Error::NoiseKey`] when decoding fails or the length is not 32.
pub fn decode_noise_key(value: &str) -> Result<Vec<u8>, Error> {
    let bytes = STANDARD.decode(value.trim()).map_err(|_| Error::NoiseKey)?;
    if bytes.len() != 32 {
        return Err(Error::NoiseKey);
    }
    Ok(bytes)
}

fn load_env_files() {
    if let Some(path) = user_env_path() {
        load_file(&path);
    }
    load_file(Path::new(".env"));
}

fn load_file(path: &Path) {
    if File::open(path).is_ok() {
        let _ = dotenvy::from_path(path);
    }
}

fn user_env_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("speech-to-grok").join("env"))
}

fn parse_u16(value: &str, name: &str) -> Result<u16, Error> {
    value
        .parse()
        .map_err(|_| Error::Config(format!("{name} is not a port number")))
}

fn parse_u64(value: &str, name: &str) -> Result<u64, Error> {
    value
        .parse()
        .map_err(|_| Error::Config(format!("{name} is not an integer")))
}

fn parse_bool(value: &str, name: &str) -> Result<bool, Error> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err(Error::Config(format!("{name} is not a boolean"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_the_noise_key() {
        let key = STANDARD.encode([0x22_u8; 32]);
        let config = Config::from_pairs([
            ("STG_HOST", "10.0.0.8"),
            ("STG_NOISE_KEY", key.as_str()),
            ("STG_DEBOUNCE_MS", "250"),
            ("STG_LONG_PRESS_ACTION", "call"),
        ])
        .expect("config");
        let rendered = format!("{config:?}");
        assert!(rendered.contains("<redacted>"));
        assert!(!rendered.contains(&key));
        assert_eq!(config.debounce, Duration::from_millis(250));
        assert_eq!(config.long_press, DeskAction::Call);
        assert_eq!(config.noise_psk().expect("psk").expect("some").len(), 32);
    }

    #[test]
    fn rejects_a_short_noise_key() {
        let err = Config::from_pairs([("STG_NOISE_KEY", "aaaa")]).expect_err("key");
        assert!(matches!(err, Error::NoiseKey));
    }

    #[test]
    fn defaults_do_not_require_a_host() {
        let config = Config::from_pairs(Vec::<(&str, &str)>::new()).expect("defaults");
        assert_eq!(config.host, "");
        assert_eq!(config.port, 6053);
        assert_eq!(config.window_name, "Grok Bot");
        assert_eq!(config.key_combo, "ctrl+d");
        assert!(!config.audio_enabled);
        assert_eq!(config.dial_debounce, Duration::from_millis(1500));
        assert_eq!(config.min_press, Duration::from_millis(300));
        assert_eq!(config.double_tap, Duration::from_millis(500));
        assert_eq!(config.latch_idle, Duration::from_secs(60));
        assert_eq!(config.long_mode_send_delay, Duration::from_millis(800));
        assert_eq!(config.like_text, "👍 ok");
    }

    #[test]
    fn like_text_is_configurable_and_can_be_disabled() {
        let config = Config::from_pairs([("STG_LIKE_TEXT", "yes")]).expect("like text");
        assert_eq!(config.like_text, "yes");
        let config = Config::from_pairs([("STG_LIKE_TEXT", "")]).expect("empty like text");
        assert_eq!(config.like_text, "");
    }

    #[test]
    fn min_press_is_configurable() {
        let config = Config::from_pairs([("STG_MIN_PRESS_MS", "450")]).expect("min press");
        assert_eq!(config.min_press, Duration::from_millis(450));
    }

    #[test]
    fn dial_debounce_is_configurable() {
        let config = Config::from_pairs([("STG_DIAL_DEBOUNCE_MS", "2000")]).expect("dial debounce");
        assert_eq!(config.dial_debounce, Duration::from_millis(2000));
    }

    #[test]
    fn brackets_an_ipv6_host() {
        let config = Config::from_pairs([("STG_HOST", "::1")]).expect("config");
        assert_eq!(config.endpoint_label(), "[::1]:6053");
    }
}
