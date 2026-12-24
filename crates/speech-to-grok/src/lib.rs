//! Desk control for a Voice Preview Edition over the local native API.

mod actions;
mod audio;
mod cli;
mod codec;
mod config;
mod connection;
mod debounce;
mod discover;
mod entities;
mod error;
mod frame;
mod hotkey;
mod messages;
mod noise;
mod press;
mod session;
mod voice;

#[cfg(test)]
mod mock;
#[cfg(test)]
mod suite;

pub use error::Error;

/// Parse arguments and run one command.
///
/// # Errors
///
/// Returns [`Error::Config`] for invalid arguments or settings, [`Error::NoiseKey`]
/// for a bad key, [`Error::Discovery`] when browse fails, [`Error::WindowNotFound`]
/// when the hotkey target is missing, and [`Error::Connect`], [`Error::Handshake`],
/// [`Error::Timeout`], or [`Error::Audio`] from a device or audio failure.
pub async fn execute() -> Result<(), Error> {
    cli::execute().await
}
