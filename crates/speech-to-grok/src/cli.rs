//! Process entry and subcommands.

use std::time::Duration;

use clap::{Parser, Subcommand};

use crate::config::Config;
use crate::discover;
use crate::error::Error;
use crate::hotkey;
use crate::session::{self, SessionOptions};

#[derive(Parser)]
#[command(
    name = "speech-to-grok",
    version,
    about = "Desk control for a Voice Preview Edition over the local native API"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Browse for native API devices on the local network.
    Discover {
        /// Seconds to listen for responses.
        #[arg(long, default_value_t = 5)]
        timeout: u64,
    },
    /// Connect, print device info and entities, then disconnect.
    Info,
    /// Locate the target window and optionally send the key chord.
    TestHotkey {
        /// Print the matched window and do not send keys.
        #[arg(long)]
        dry_run: bool,
    },
    /// Stay connected and dispatch button, dial, and voice-assistant events.
    Run {
        /// Log actions without keys, volume changes, or media commands.
        #[arg(long)]
        dry_run: bool,
        /// Open the microphone and speaker bridge.
        #[arg(long)]
        enable_audio: bool,
    },
    /// Stay connected with the audio bridge enabled.
    Call {
        /// Log actions without keys, volume changes, or media commands.
        #[arg(long)]
        dry_run: bool,
    },
}

/// Parse arguments, load settings, and run one command.
///
/// # Errors
///
/// Returns [`Error::Config`] for invalid arguments or settings, [`Error::NoiseKey`]
/// for a bad key, [`Error::Discovery`] when browse fails, [`Error::WindowNotFound`]
/// when the hotkey target is missing, and [`Error::Connect`], [`Error::Handshake`],
/// [`Error::Timeout`], or [`Error::Audio`] from a device or audio failure.
pub async fn execute() -> Result<(), Error> {
    let cli = parse_args()?;
    let config = Config::from_env()?;
    init_tracing(&config.log_level);
    match cli.command {
        Commands::Discover { timeout } => discover_cmd(timeout).await,
        Commands::Info => info_cmd(&config).await,
        Commands::TestHotkey { dry_run } => hotkey_cmd(&config, dry_run).await,
        Commands::Run {
            dry_run,
            enable_audio,
        } => run_cmd(&config, dry_run, config.audio_enabled || enable_audio).await,
        Commands::Call { dry_run } => run_cmd(&config, dry_run, true).await,
    }
}

fn parse_args() -> Result<Cli, Error> {
    match Cli::try_parse() {
        Ok(cli) => Ok(cli),
        Err(error) if error.use_stderr() => Err(Error::Config(error.to_string())),
        Err(error) => {
            print!("{error}");
            std::process::exit(0);
        }
    }
}

fn init_tracing(level: &str) {
    let filter = tracing_subscriber::EnvFilter::try_new(level)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .try_init();
}

async fn discover_cmd(timeout: u64) -> Result<(), Error> {
    let found = discover::browse(Duration::from_secs(timeout)).await?;
    if found.is_empty() {
        println!("no esphome devices found");
        return Ok(());
    }
    for item in found {
        println!("{}", item.line());
    }
    Ok(())
}

async fn info_cmd(config: &Config) -> Result<(), Error> {
    println!("{}", session::print_info(config).await?);
    Ok(())
}

async fn hotkey_cmd(config: &Config, dry_run: bool) -> Result<(), Error> {
    let summary = hotkey::trigger(
        &config.window_name,
        &config.window_class,
        &config.key_combo,
        dry_run,
    )
    .await?;
    println!("{summary}");
    Ok(())
}

async fn run_cmd(config: &Config, dry_run: bool, audio: bool) -> Result<(), Error> {
    session::serve(
        config,
        SessionOptions {
            dry_run,
            audio,
            key_send_delay: std::time::Duration::ZERO,
        },
    )
    .await
}
