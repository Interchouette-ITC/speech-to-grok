//! Reconnecting device session.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use esphome_native_api::parser::ProtoMessage;
use esphome_native_api::proto::{
    EventResponse, MediaPlayerCommand, VoiceAssistantAudio, VoiceAssistantRequest,
};
use tokio::sync::{mpsc, watch};
use tokio::time::{MissedTickBehavior, interval, sleep};

use crate::actions::{self, Effect};
use crate::audio::AudioBridge;
use crate::config::Config;
use crate::connection::ApiConnection;
use crate::debounce::Debounce;
use crate::entities::{self, Catalog};
use crate::error::Error;
use crate::hotkey;
use crate::messages::{self, ping_request};
use crate::voice::{VoiceMachine, VoiceStep};

const PING_EVERY: Duration = Duration::from_secs(15);
const INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Knobs for [`serve`].
pub struct SessionOptions {
    /// Log actions and skip key, volume, and media side effects.
    pub dry_run: bool,
    /// Forward microphone audio. Dry-run does not open `PipeWire`.
    pub audio: bool,
}

/// Observation emitted for tests and dry-run tracing.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    /// Subscriptions were sent.
    Ready(String),
    /// A desk effect passed the debounce window.
    Effect(Effect),
    /// A dial or rotary entity changed.
    Dial { key: u32, state: f32 },
    /// Microphone bytes accepted while audio mode is on.
    Pcm(usize),
}

enum LoopControl {
    Stop,
    Again,
}

enum Wake {
    Stop(Result<(), watch::error::RecvError>),
    Ping,
    Message(Box<Result<ProtoMessage, Error>>),
}

struct Desk<'a> {
    config: &'a Config,
    dry_run: bool,
    bridge: &'a mut Option<AudioBridge>,
    call_on: &'a mut bool,
    notes: Option<&'a mpsc::Sender<Note>>,
    catalog: &'a Catalog,
    voice: &'a mut VoiceMachine,
    debounce: &'a mut Debounce,
    dial_debounce: &'a mut Debounce,
}

/// Run until Ctrl-C or SIGTERM, then remove virtual audio devices.
///
/// # Errors
///
/// Returns [`Error::Config`] when the host is missing, [`Error::NoiseKey`] when
/// the key is unusable, and [`Error::Audio`] when the bridge cannot start.
pub async fn serve(config: &Config, options: SessionOptions) -> Result<(), Error> {
    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn(watch_signals(stop_tx));
    run_session(config, options, stop_rx, None).await
}

/// Connect, dispatch events, and reconnect until `stop` is set.
///
/// # Errors
///
/// Returns [`Error::Config`], [`Error::NoiseKey`], or [`Error::Audio`]. Connection
/// loss is logged and retried.
pub async fn run_session(
    config: &Config,
    options: SessionOptions,
    mut stop: watch::Receiver<bool>,
    notes: Option<mpsc::Sender<Note>>,
) -> Result<(), Error> {
    config.require_host()?;
    let mut bridge = if options.audio && !options.dry_run {
        Some(AudioBridge::start(config).await?)
    } else {
        None
    };
    let mut delay = INITIAL_BACKOFF;
    let result = session_loop(
        config,
        &options,
        &mut stop,
        notes.as_ref(),
        &mut bridge,
        &mut delay,
    )
    .await;
    if let Some(active) = bridge.take() {
        active.shutdown().await?;
    }
    result
}

async fn session_loop(
    config: &Config,
    options: &SessionOptions,
    stop: &mut watch::Receiver<bool>,
    notes: Option<&mpsc::Sender<Note>>,
    bridge: &mut Option<AudioBridge>,
    delay: &mut Duration,
) -> Result<(), Error> {
    loop {
        if *stop.borrow() {
            return Ok(());
        }
        match connect_once(config, options, stop, notes, bridge).await {
            Ok(LoopControl::Stop) => return Ok(()),
            Ok(LoopControl::Again) => {
                tracing::warn!("device connection closed");
                if sleep_or_stop(stop, INITIAL_BACKOFF).await {
                    return Ok(());
                }
                *delay = INITIAL_BACKOFF;
            }
            Err(error) => {
                tracing::warn!(%error, "device session failed");
                if sleep_or_stop(stop, *delay).await {
                    return Ok(());
                }
                *delay = (*delay * 2).min(MAX_BACKOFF);
            }
        }
    }
}

async fn connect_once(
    config: &Config,
    options: &SessionOptions,
    stop: &mut watch::Receiver<bool>,
    notes: Option<&mpsc::Sender<Note>>,
    bridge: &mut Option<AudioBridge>,
) -> Result<LoopControl, Error> {
    let addr = resolve(config).await?;
    let psk = config.noise_psk()?;
    let mut conn = ApiConnection::connect(addr, psk.as_deref()).await?;
    let identity = conn.device_info().await?;
    let catalog = conn.list_entities().await?;
    conn.subscribe().await?;
    tracing::info!(name = %identity.name, "device ready");
    notify(notes, Note::Ready(identity.name));
    if options.audio && !options.dry_run {
        if let Some(active) = bridge.as_ref() {
            send_media(
                &mut conn,
                &catalog,
                MediaPlayerCommand::Play,
                Some(&active.url),
            )
            .await?;
        }
    }
    let mut call_on = options.audio;
    let mut voice = VoiceMachine::new(call_on, config.single_press);
    let mut debounce = Debounce::new(config.debounce);
    let mut dial_debounce = Debounce::new(config.dial_debounce);
    let mut ping = interval(PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let _ = ping.tick().await;
    loop {
        let wake = tokio::select! {
            changed = stop.changed() => Wake::Stop(changed),
            _ = ping.tick() => Wake::Ping,
            incoming = conn.recv() => Wake::Message(Box::new(incoming)),
        };
        match wake {
            Wake::Stop(changed) => {
                if changed.is_err() || *stop.borrow() {
                    finish_call(
                        &mut conn,
                        &catalog,
                        &mut voice,
                        bridge.as_ref(),
                        options.dry_run,
                    )
                    .await;
                    conn.close().await;
                    return Ok(LoopControl::Stop);
                }
            }
            Wake::Ping => conn.send(ping_request()).await?,
            Wake::Message(message) => match *message {
                Err(Error::Disconnected) => return Ok(LoopControl::Again),
                Err(error) => return Err(error),
                Ok(message) => {
                    let mut desk = Desk {
                        config,
                        dry_run: options.dry_run,
                        bridge,
                        call_on: &mut call_on,
                        notes,
                        catalog: &catalog,
                        voice: &mut voice,
                        debounce: &mut debounce,
                        dial_debounce: &mut dial_debounce,
                    };
                    if dispatch(&mut conn, &mut desk, message).await? {
                        return Ok(LoopControl::Again);
                    }
                }
            },
        }
    }
}

async fn finish_call(
    conn: &mut ApiConnection,
    catalog: &Catalog,
    voice: &mut VoiceMachine,
    bridge: Option<&AudioBridge>,
    dry_run: bool,
) {
    if bridge.is_some() && !dry_run {
        let _ = send_media(conn, catalog, MediaPlayerCommand::Stop, None).await;
    }
    send_protocol(conn, voice.stop()).await;
}

async fn dispatch(
    conn: &mut ApiConnection,
    desk: &mut Desk<'_>,
    message: ProtoMessage,
) -> Result<bool, Error> {
    match message {
        ProtoMessage::DisconnectRequest(_) => Ok(true),
        ProtoMessage::EventResponse(event) => {
            on_button(conn, desk, &event).await;
            Ok(false)
        }
        ProtoMessage::VoiceAssistantRequest(request) => {
            on_voice_request(conn, desk, &request).await?;
            Ok(false)
        }
        ProtoMessage::VoiceAssistantAudio(audio) => {
            on_voice_audio(conn, desk, &audio).await?;
            Ok(false)
        }
        ProtoMessage::NumberStateResponse(state) => {
            if !state.missing_state {
                on_level(desk, state.key, state.state);
            }
            Ok(false)
        }
        ProtoMessage::SensorStateResponse(state) => {
            if !state.missing_state {
                on_level(desk, state.key, state.state);
            }
            Ok(false)
        }
        other => {
            tracing::debug!(?other, "ignored device message");
            Ok(false)
        }
    }
}

async fn on_button(conn: &mut ApiConnection, desk: &mut Desk<'_>, event: &EventResponse) {
    let Some(action) = actions::action_for_button(
        &event.event_type,
        desk.config.single_press,
        desk.config.double_press,
        desk.config.triple_press,
        desk.config.long_press,
    ) else {
        tracing::debug!(event = %event.event_type, "unmapped button event");
        return;
    };
    let now = Instant::now();
    let allowed = match event.event_type.as_str() {
        // Push-to-talk edges are never dropped: a lost edge would leave dictation out of sync.
        "press_start" | "press_end" => true,
        // One turn gesture sends once; further dial events inside the gap are ignored.
        "dial_turn" => desk.dial_debounce.allow("dial_turn", now),
        _ => desk.debounce.allow(&event.event_type, now),
    };
    if !allowed {
        tracing::debug!(event = %event.event_type, "debounced button event");
        return;
    }
    tracing::info!(event = %event.event_type, "button event");
    if let Err(error) = perform(conn, desk, action).await {
        tracing::warn!(%error, "desk action failed");
    }
}

async fn on_voice_request(
    conn: &mut ApiConnection,
    desk: &mut Desk<'_>,
    request: &VoiceAssistantRequest,
) -> Result<(), Error> {
    let steps = desk.voice.on_start(request.start);
    apply_steps(conn, desk, steps).await
}

async fn on_voice_audio(
    conn: &mut ApiConnection,
    desk: &mut Desk<'_>,
    audio: &VoiceAssistantAudio,
) -> Result<(), Error> {
    let mut pcm = audio.data.clone();
    pcm.extend_from_slice(&audio.data2);
    let steps = desk.voice.on_audio(&pcm, audio.end);
    apply_steps(conn, desk, steps).await
}

async fn apply_steps(
    conn: &mut ApiConnection,
    desk: &mut Desk<'_>,
    steps: Vec<VoiceStep>,
) -> Result<(), Error> {
    for step in steps {
        match step {
            VoiceStep::Response { error } => {
                conn.send(messages::voice_assistant_response(error)).await?;
            }
            VoiceStep::Event(event) => conn.send(messages::voice_event(event)).await?,
            VoiceStep::Desk(action) => {
                if desk.debounce.allow("single", Instant::now()) {
                    if let Err(error) = perform(conn, desk, action).await {
                        tracing::warn!(%error, "desk action failed");
                    }
                }
            }
            VoiceStep::Pcm(pcm) => forward_pcm(desk, &pcm).await?,
        }
    }
    Ok(())
}

async fn forward_pcm(desk: &mut Desk<'_>, pcm: &[u8]) -> Result<(), Error> {
    notify(desk.notes, Note::Pcm(pcm.len()));
    if let Some(bridge) = desk.bridge.as_mut() {
        if let Err(error) = bridge.push_pcm(pcm).await {
            tracing::warn!(%error, "microphone forward failed");
        }
    }
    Ok(())
}

async fn perform(
    conn: &mut ApiConnection,
    desk: &mut Desk<'_>,
    action: crate::actions::DeskAction,
) -> Result<(), Error> {
    let effect = actions::effect_for(action, &desk.config.key_combo);
    notify(desk.notes, Note::Effect(effect.clone()));
    match &effect {
        Effect::None => Ok(()),
        Effect::Key(combo) => {
            match hotkey::trigger(
                &desk.config.window_name,
                &desk.config.window_class,
                combo,
                desk.dry_run,
            )
            .await
            {
                Ok(summary) => {
                    tracing::info!("{summary}");
                    Ok(())
                }
                Err(error) => {
                    tracing::warn!(%error, "window action failed");
                    Ok(())
                }
            }
        }
        Effect::Volume(step) => {
            if let Err(error) = hotkey::change_volume(step, desk.dry_run).await {
                tracing::warn!(%error, "volume action failed");
            }
            Ok(())
        }
        Effect::ToggleCall => toggle_call(conn, desk).await,
    }
}

async fn toggle_call(conn: &mut ApiConnection, desk: &mut Desk<'_>) -> Result<(), Error> {
    if desk.dry_run {
        *desk.call_on = !*desk.call_on;
        desk.voice.set_audio(*desk.call_on);
        tracing::info!(call_on = *desk.call_on, "dry-run call toggle");
        return Ok(());
    }
    if desk.bridge.is_some() {
        if let Some(active) = desk.bridge.take() {
            active.shutdown().await?;
        }
        *desk.call_on = false;
        desk.voice.set_audio(false);
        return send_media(conn, desk.catalog, MediaPlayerCommand::Stop, None).await;
    }
    let active = AudioBridge::start(desk.config).await?;
    let url = active.url.clone();
    *desk.bridge = Some(active);
    *desk.call_on = true;
    desk.voice.set_audio(true);
    send_media(conn, desk.catalog, MediaPlayerCommand::Play, Some(&url)).await
}

fn on_level(desk: &Desk<'_>, key: u32, state: f32) {
    let Some(entity) = desk.catalog.find(key) else {
        return;
    };
    if !entities::looks_like_dial(entity) {
        return;
    }
    tracing::info!(key, state, name = %entity.name, "dial");
    notify(desk.notes, Note::Dial { key, state });
}

async fn send_media(
    conn: &mut ApiConnection,
    catalog: &Catalog,
    command: MediaPlayerCommand,
    url: Option<&str>,
) -> Result<(), Error> {
    let Some(key) = catalog.media_player_key() else {
        tracing::warn!("device has no media player");
        return Ok(());
    };
    conn.send(messages::media_command(key, command, url)).await
}

async fn send_protocol(conn: &mut ApiConnection, steps: Vec<VoiceStep>) {
    for step in steps {
        let message = match step {
            VoiceStep::Response { error } => messages::voice_assistant_response(error),
            VoiceStep::Event(event) => messages::voice_event(event),
            VoiceStep::Desk(_) | VoiceStep::Pcm(_) => continue,
        };
        if conn.send(message).await.is_err() {
            break;
        }
    }
}

/// Connect, print identity and entities, then disconnect.
///
/// # Errors
///
/// Returns [`Error::Config`] when the host is missing, [`Error::Connect`] or
/// [`Error::Handshake`] when the device cannot be reached, and [`Error::Timeout`]
/// when a reply does not arrive.
pub async fn print_info(config: &Config) -> Result<String, Error> {
    config.require_host()?;
    let addr = resolve(config).await?;
    let psk = config.noise_psk()?;
    let mut conn = ApiConnection::connect(addr, psk.as_deref()).await?;
    let identity = conn.device_info().await?;
    let catalog = conn.list_entities().await?;
    conn.close().await;
    let mut text = identity.report();
    let entities = catalog.report();
    if !entities.is_empty() {
        text.push('\n');
        text.push_str(&entities);
    }
    Ok(text)
}

async fn resolve(config: &Config) -> Result<SocketAddr, Error> {
    let label = config.endpoint_label();
    let mut addresses = tokio::net::lookup_host(&label)
        .await
        .map_err(|source| Error::Connect {
            host: config.host.clone(),
            port: config.port,
            source,
        })?;
    addresses
        .next()
        .ok_or_else(|| Error::Config(format!("no address for {label}")))
}

fn notify(notes: Option<&mpsc::Sender<Note>>, note: Note) {
    if let Some(sender) = notes {
        let _ = sender.try_send(note);
    }
}

async fn sleep_or_stop(stop: &mut watch::Receiver<bool>, delay: Duration) -> bool {
    if *stop.borrow() {
        return true;
    }
    tokio::select! {
        changed = stop.changed() => changed.is_err() || *stop.borrow(),
        () = sleep(delay) => false,
    }
}

async fn watch_signals(stop: watch::Sender<bool>) {
    use tokio::signal::unix::{SignalKind, signal};
    let mut terminate = signal(SignalKind::terminate()).ok();
    tokio::select! {
        result = tokio::signal::ctrl_c() => {
            if let Err(error) = result {
                tracing::warn!(%error, "interrupt handler failed");
            }
        }
        () = async {
            if let Some(sig) = terminate.as_mut() {
                sig.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {}
    }
    let _ = stop.send(true);
}
