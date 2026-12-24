//! Session tests against an in-process native API device.

use std::net::SocketAddr;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use esphome_native_api::parser::ProtoMessage;
use esphome_native_api::proto::{
    EventResponse, NumberStateResponse, SensorStateResponse, VoiceAssistantAudio,
    VoiceAssistantEvent, VoiceAssistantRequest,
};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

use crate::actions::Effect;
use crate::config::Config;
use crate::connection::ApiConnection;
use crate::error::Error;
use crate::messages::ping_request;
use crate::mock::{MockDevice, MockOptions, Seen};
use crate::session::{Note, SessionOptions, run_session};

const PSK: [u8; 32] = [0x11; 32];

struct Running {
    mock: MockDevice,
    stop: watch::Sender<bool>,
    notes: mpsc::Receiver<Note>,
    task: JoinHandle<Result<(), Error>>,
}

fn pairs(addr: SocketAddr, psk: Option<&[u8]>) -> Vec<(String, String)> {
    let mut values = vec![
        ("STG_HOST".to_owned(), "127.0.0.1".to_owned()),
        ("STG_PORT".to_owned(), addr.port().to_string()),
        ("STG_SINGLE_PRESS_ACTION".to_owned(), "ignore".to_owned()),
        ("STG_DOUBLE_PRESS_ACTION".to_owned(), "ignore".to_owned()),
        ("STG_TRIPLE_PRESS_ACTION".to_owned(), "ignore".to_owned()),
        ("STG_LONG_PRESS_ACTION".to_owned(), "ignore".to_owned()),
        ("STG_DEBOUNCE_MS".to_owned(), "300".to_owned()),
    ];
    if let Some(raw) = psk {
        values.push(("STG_NOISE_KEY".to_owned(), STANDARD.encode(raw)));
    }
    values
}

fn set_pair(values: &mut [(String, String)], key: &str, value: &str) {
    if let Some(slot) = values.iter_mut().find(|(name, _)| name == key) {
        slot.1 = value.to_owned();
    }
}

fn start(mock: MockDevice, config: Config, audio: bool) -> Running {
    let (notes_tx, notes) = mpsc::channel(32);
    let (stop, stop_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        run_session(
            &config,
            SessionOptions {
                dry_run: true,
                audio,
                key_send_delay: Duration::ZERO,
            },
            stop_rx,
            Some(notes_tx),
        )
        .await
    });
    Running {
        mock,
        stop,
        notes,
        task,
    }
}

async fn open(encrypted: bool, drop_after_hello: bool, audio: bool) -> Running {
    let mock = MockDevice::bind(MockOptions {
        encrypted,
        psk: PSK.to_vec(),
        drop_after_hello,
    })
    .await
    .expect("mock");
    let config = Config::from_pairs(pairs(mock.addr(), encrypted.then_some(PSK.as_slice())))
        .expect("config");
    start(mock, config, audio)
}

async fn wait_ready(running: &mut Running) -> String {
    match next_note(running).await {
        Note::Ready(name) => name,
        other => panic!("expected ready, got {other:?}"),
    }
}

async fn next_note(running: &mut Running) -> Note {
    timeout(Duration::from_secs(5), running.notes.recv())
        .await
        .expect("note timeout")
        .expect("notes closed")
}

async fn wait_for(mock: &MockDevice, pred: impl Fn(&[Seen]) -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let seen = mock.seen();
        if pred(&seen) {
            return;
        }
        assert!(
            tokio::time::Instant::now() <= deadline,
            "seen timeout: {seen:?}"
        );
        sleep(Duration::from_millis(20)).await;
    }
}

async fn finish(running: Running) {
    let _ = running.stop.send(true);
    let joined = timeout(Duration::from_secs(2), running.task)
        .await
        .expect("session hung")
        .expect("join");
    joined.expect("session");
}

fn event_code(event: VoiceAssistantEvent) -> i32 {
    event as i32
}

fn voice_start(start: bool) -> ProtoMessage {
    ProtoMessage::VoiceAssistantRequest(VoiceAssistantRequest {
        start,
        conversation_id: String::new(),
        flags: 0,
        audio_settings: None,
        wake_word_phrase: String::new(),
    })
}

fn voice_audio(data: Vec<u8>, end: bool) -> ProtoMessage {
    ProtoMessage::VoiceAssistantAudio(VoiceAssistantAudio {
        data,
        end,
        data2: Vec::new(),
    })
}

fn button(event_type: &str) -> ProtoMessage {
    ProtoMessage::EventResponse(EventResponse {
        key: 1,
        event_type: event_type.to_owned(),
        device_id: 0,
    })
}

#[tokio::test]
async fn plaintext_reconnects_and_answers_ping() {
    let mut running = open(false, true, false).await;
    let name = wait_ready(&mut running).await;
    assert_eq!(name, "ha-voice-pe");
    wait_for(&running.mock, |items| items.contains(&Seen::SubscribeVoice)).await;
    let seen = running.mock.seen();
    assert!(
        seen.iter()
            .filter(|item| matches!(item, Seen::Hello))
            .count()
            >= 2
    );
    assert!(seen.contains(&Seen::DeviceInfo));
    assert!(seen.contains(&Seen::List));
    assert!(seen.contains(&Seen::SubscribeVoice));
    running.mock.inject(ping_request()).await;
    wait_for(&running.mock, |items| items.contains(&Seen::PingResponse)).await;
    finish(running).await;
}

#[tokio::test]
async fn button_is_debounced_and_voice_pipeline_closes() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    running.mock.inject(button("double_press")).await;
    assert_eq!(next_note(&mut running).await, Note::Effect(Effect::None));
    running.mock.inject(button("double_press")).await;
    sleep(Duration::from_millis(40)).await;
    assert!(running.notes.try_recv().is_err());
    sleep(Duration::from_millis(320)).await;
    running.mock.inject(button("double_press")).await;
    assert_eq!(next_note(&mut running).await, Note::Effect(Effect::None));
    running.mock.inject(voice_start(true)).await;
    let run_end = event_code(VoiceAssistantEvent::VoiceAssistantRunEnd);
    let stt_start = event_code(VoiceAssistantEvent::VoiceAssistantSttStart);
    wait_for(&running.mock, |items| {
        items.contains(&Seen::VoiceResponse { error: false })
            && items.contains(&Seen::VoiceEvent(run_end))
    })
    .await;
    assert!(!running.mock.seen().contains(&Seen::VoiceEvent(stt_start)));
    finish(running).await;
}

#[tokio::test]
async fn audio_mode_forwards_pcm_and_closes() {
    let mut running = open(false, false, true).await;
    let _ = wait_ready(&mut running).await;
    running.mock.inject(voice_start(true)).await;
    running
        .mock
        .inject(voice_audio(vec![9, 8, 7, 6], false))
        .await;
    assert_eq!(next_note(&mut running).await, Note::Pcm(4));
    running.mock.inject(voice_start(false)).await;
    let stt_end = event_code(VoiceAssistantEvent::VoiceAssistantSttEnd);
    let run_end = event_code(VoiceAssistantEvent::VoiceAssistantRunEnd);
    let stt_start = event_code(VoiceAssistantEvent::VoiceAssistantSttStart);
    wait_for(&running.mock, |items| {
        items.contains(&Seen::VoiceEvent(stt_end)) && items.contains(&Seen::VoiceEvent(run_end))
    })
    .await;
    assert!(running.mock.seen().contains(&Seen::VoiceEvent(stt_start)));
    finish(running).await;
}

#[tokio::test]
async fn noise_session_reports_the_device_name() {
    let mut running = open(true, false, false).await;
    let name = wait_ready(&mut running).await;
    assert_eq!(name, "ha-voice-pe");
    wait_for(&running.mock, |items| items.contains(&Seen::SubscribeVoice)).await;
    finish(running).await;
}

#[tokio::test]
async fn noise_rejects_the_wrong_key() {
    let mock = MockDevice::bind(MockOptions {
        encrypted: true,
        psk: PSK.to_vec(),
        drop_after_hello: false,
    })
    .await
    .expect("mock");
    let err = match timeout(
        Duration::from_secs(3),
        ApiConnection::connect(mock.addr(), Some(&[0x22; 32])),
    )
    .await
    {
        Ok(Err(err)) => err,
        Ok(Ok(_)) => panic!("wrong key was accepted"),
        Err(elapsed) => panic!("connect hung: {elapsed}"),
    };
    assert!(
        matches!(
            err,
            Error::Handshake(_) | Error::Disconnected | Error::Timeout(_)
        ),
        "{err}"
    );
}

#[tokio::test]
async fn dial_is_logged_and_call_toggle_enables_audio() {
    let mock = MockDevice::bind(MockOptions {
        encrypted: false,
        psk: PSK.to_vec(),
        drop_after_hello: false,
    })
    .await
    .expect("mock");
    let mut values = pairs(mock.addr(), None);
    set_pair(&mut values, "STG_LONG_PRESS_ACTION", "call");
    let config = Config::from_pairs(values).expect("config");
    let mut running = start(mock, config, false);
    let _ = wait_ready(&mut running).await;
    running
        .mock
        .inject(ProtoMessage::SensorStateResponse(SensorStateResponse {
            key: 7,
            state: 1.0,
            missing_state: false,
            device_id: 0,
        }))
        .await;
    running
        .mock
        .inject(ProtoMessage::NumberStateResponse(NumberStateResponse {
            key: 4,
            state: 2.5,
            missing_state: false,
            device_id: 0,
        }))
        .await;
    assert_eq!(
        next_note(&mut running).await,
        Note::Dial { key: 4, state: 2.5 }
    );
    running.mock.inject(button("long_press")).await;
    assert_eq!(
        next_note(&mut running).await,
        Note::Effect(Effect::ToggleCall)
    );
    running.mock.inject(voice_start(true)).await;
    running.mock.inject(voice_audio(vec![1, 2], false)).await;
    assert_eq!(next_note(&mut running).await, Note::Pcm(2));
    assert!(
        running
            .mock
            .seen()
            .iter()
            .all(|item| !matches!(item, Seen::Media { .. }))
    );
    finish(running).await;
}

#[tokio::test]
async fn push_to_talk_edges_toggle_and_dial_turn_sends_once() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    running.mock.inject(button("press_start")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    // A quick second press right after the release is not debounced away.
    running.mock.inject(button("press_start")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    let send = Note::Effect(Effect::Key("Return".to_owned()));
    running.mock.inject(button("dial_turn")).await;
    assert_eq!(next_note(&mut running).await, send);
    for _ in 0..3 {
        running.mock.inject(button("dial_turn")).await;
    }
    sleep(Duration::from_millis(100)).await;
    assert!(running.notes.try_recv().is_err());
    finish(running).await;
}

async fn no_note_within(running: &mut Running, wait: Duration) {
    let note = timeout(wait, running.notes.recv()).await;
    assert!(note.is_err(), "unexpected note: {note:?}");
}

#[tokio::test]
async fn single_short_press_sends_like_then_return_after_the_double_click_window() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    let like = Note::Effect(Effect::Key("👍 ok".to_owned()));
    let send = Note::Effect(Effect::Key("Return".to_owned()));
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    running.mock.inject(button("press_start")).await;
    sleep(Duration::from_millis(100)).await;
    running.mock.inject(button("press_end")).await;
    let released_at = tokio::time::Instant::now();
    // Nothing during the double click window (500 ms).
    no_note_within(&mut running, Duration::from_millis(400)).await;
    assert_eq!(next_note(&mut running).await, like);
    assert!(released_at.elapsed() >= Duration::from_millis(500));
    assert_eq!(next_note(&mut running).await, send);
    no_note_within(&mut running, Duration::from_millis(400)).await;
    // After a like, a hold is normal push-to-talk.
    running.mock.inject(button("press_start")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    sleep(Duration::from_millis(400)).await;
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    no_note_within(&mut running, Duration::from_millis(600)).await;
    finish(running).await;
}

#[tokio::test]
async fn custom_like_text_is_typed_and_empty_like_text_disables_it() {
    let like = Note::Effect(Effect::Key("yes".to_owned()));
    let send = Note::Effect(Effect::Key("Return".to_owned()));
    let mut running = open_with(&[("STG_LIKE_TEXT", "yes")]).await;
    let _ = wait_ready(&mut running).await;
    tap(&running).await;
    assert_eq!(next_note(&mut running).await, like);
    assert_eq!(next_note(&mut running).await, send);
    finish(running).await;

    let mut running = open_with(&[("STG_LIKE_TEXT", "")]).await;
    let _ = wait_ready(&mut running).await;
    tap(&running).await;
    no_note_within(&mut running, Duration::from_millis(900)).await;
    finish(running).await;
}

#[tokio::test]
async fn single_short_press_in_long_mode_sends_nothing() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    tap(&running).await;
    sleep(Duration::from_millis(250)).await;
    tap(&running).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    sleep(Duration::from_millis(300)).await;
    tap(&running).await;
    no_note_within(&mut running, Duration::from_millis(900)).await;
    finish(running).await;
}

#[tokio::test]
async fn short_press_then_hold_inside_the_window_is_push_to_talk_without_like() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    tap(&running).await;
    sleep(Duration::from_millis(150)).await;
    running.mock.inject(button("press_start")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    sleep(Duration::from_millis(700)).await;
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    no_note_within(&mut running, Duration::from_millis(600)).await;
    finish(running).await;
}

#[tokio::test]
async fn long_press_sends_start_and_end() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    running.mock.inject(button("press_start")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    sleep(Duration::from_millis(400)).await;
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    no_note_within(&mut running, Duration::from_millis(400)).await;
    finish(running).await;
}

#[tokio::test]
async fn double_click_with_102_ms_gap_latches() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    running.mock.inject(button("press_start")).await;
    sleep(Duration::from_millis(80)).await;
    running.mock.inject(button("press_end")).await;
    sleep(Duration::from_millis(102)).await;
    running.mock.inject(button("press_start")).await;
    sleep(Duration::from_millis(80)).await;
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    no_note_within(&mut running, Duration::from_millis(400)).await;
    finish(running).await;
}

async fn tap(running: &Running) {
    running.mock.inject(button("press_start")).await;
    sleep(Duration::from_millis(80)).await;
    running.mock.inject(button("press_end")).await;
}

#[tokio::test]
async fn double_tap_latches_on_and_off_and_a_hold_while_latched_unlatches() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    tap(&running).await;
    sleep(Duration::from_millis(250)).await;
    tap(&running).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    // A double click in long mode closes it.
    sleep(Duration::from_millis(300)).await;
    tap(&running).await;
    sleep(Duration::from_millis(250)).await;
    tap(&running).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    no_note_within(&mut running, Duration::from_millis(500)).await;

    // Latch again, then a long hold sends one closing hotkey on release.
    sleep(Duration::from_millis(300)).await;
    tap(&running).await;
    sleep(Duration::from_millis(250)).await;
    tap(&running).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    running.mock.inject(button("press_start")).await;
    sleep(Duration::from_millis(600)).await;
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    no_note_within(&mut running, Duration::from_millis(500)).await;
    // The latch is off, so a hold is normal push-to-talk: start and end.
    running.mock.inject(button("press_start")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    sleep(Duration::from_millis(400)).await;
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    no_note_within(&mut running, Duration::from_millis(500)).await;
    finish(running).await;
}

#[tokio::test]
async fn dial_in_long_mode_closes_it_then_sends() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    let send = Note::Effect(Effect::Key("Return".to_owned()));
    tap(&running).await;
    sleep(Duration::from_millis(250)).await;
    tap(&running).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    sleep(Duration::from_millis(400)).await;
    running.mock.inject(button("dial_turn")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    let closed_at = tokio::time::Instant::now();
    assert_eq!(next_note(&mut running).await, send);
    // Return follows the closing hotkey after STG_LONG_MODE_SEND_DELAY_MS (800).
    assert!(closed_at.elapsed() >= Duration::from_millis(750));
    no_note_within(&mut running, Duration::from_millis(500)).await;
    // Long mode is off: the next hold is push-to-talk.
    running.mock.inject(button("press_start")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    sleep(Duration::from_millis(400)).await;
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    no_note_within(&mut running, Duration::from_millis(500)).await;
    finish(running).await;
}

/// Start a session whose keystroke sends each take `key_send_delay` extra.
async fn open_slow_keys(key_send_delay: Duration) -> Running {
    let mock = MockDevice::bind(MockOptions {
        encrypted: false,
        psk: PSK.to_vec(),
        drop_after_hello: false,
    })
    .await
    .expect("mock");
    let config = Config::from_pairs(pairs(mock.addr(), None)).expect("config");
    let (notes_tx, notes) = mpsc::channel(32);
    let (stop, stop_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        run_session(
            &config,
            SessionOptions {
                dry_run: true,
                audio: false,
                key_send_delay,
            },
            stop_rx,
            Some(notes_tx),
        )
        .await
    });
    Running {
        mock,
        stop,
        notes,
        task,
    }
}

async fn drain_notes(running: &mut Running, wait: Duration) -> Vec<Note> {
    let mut notes = Vec::new();
    let end = tokio::time::Instant::now() + wait;
    while let Ok(Some(note)) = timeout(
        end.saturating_duration_since(tokio::time::Instant::now()),
        running.notes.recv(),
    )
    .await
    {
        notes.push(note);
    }
    notes
}

#[tokio::test]
async fn short_click_while_keys_are_sent_is_not_a_false_double_click() {
    // Each keystroke send takes 700 ms, longer than the double click window.
    let mut running = open_slow_keys(Duration::from_millis(700)).await;
    let _ = wait_ready(&mut running).await;
    let like = Note::Effect(Effect::Key("👍 ok".to_owned()));
    let send = Note::Effect(Effect::Key("Return".to_owned()));
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    // First single click: its like and Return are sent slowly.
    tap(&running).await;
    sleep(Duration::from_millis(650)).await;
    // Second single click while the like is being typed.
    tap(&running).await;
    sleep(Duration::from_millis(800)).await;
    // Third single click right after the sends finish: more than 500 ms after the
    // second release, so it is not a double click.
    tap(&running).await;
    let notes = drain_notes(&mut running, Duration::from_millis(6000)).await;
    assert!(!notes.contains(&hotkey), "false double click: {notes:?}");
    assert_eq!(
        notes.iter().filter(|note| **note == like).count(),
        3,
        "{notes:?}"
    );
    assert_eq!(
        notes.iter().filter(|note| **note == send).count(),
        3,
        "{notes:?}"
    );
    finish(running).await;
}

#[tokio::test]
async fn short_click_while_keys_are_sent_is_not_a_false_long_hold() {
    let mut running = open_slow_keys(Duration::from_millis(700)).await;
    let _ = wait_ready(&mut running).await;
    let like = Note::Effect(Effect::Key("👍 ok".to_owned()));
    let send = Note::Effect(Effect::Key("Return".to_owned()));
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    // Enter long mode with a double click.
    tap(&running).await;
    sleep(Duration::from_millis(250)).await;
    tap(&running).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    // A short click in long mode while that ctrl+d is being sent stays a short click.
    sleep(Duration::from_millis(100)).await;
    tap(&running).await;
    let notes = drain_notes(&mut running, Duration::from_millis(2000)).await;
    assert!(notes.is_empty(), "short click changed long mode: {notes:?}");
    // Long mode is still on: the dial closes it and sends.
    running.mock.inject(button("dial_turn")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    assert_eq!(next_note(&mut running).await, send);
    // Outside long mode, a single click is a like again.
    sleep(Duration::from_millis(300)).await;
    tap(&running).await;
    assert_eq!(next_note(&mut running).await, like);
    assert_eq!(next_note(&mut running).await, send);
    finish(running).await;
}

async fn open_with(extra: &[(&str, &str)]) -> Running {
    let mock = MockDevice::bind(MockOptions {
        encrypted: false,
        psk: PSK.to_vec(),
        drop_after_hello: false,
    })
    .await
    .expect("mock");
    let mut values = pairs(mock.addr(), None);
    values.extend(
        extra
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned())),
    );
    let config = Config::from_pairs(values).expect("config");
    start(mock, config, false)
}

#[tokio::test]
async fn latch_turns_off_after_idle() {
    let mut running = open_with(&[("STG_LATCH_IDLE_MS", "1500")]).await;
    let _ = wait_ready(&mut running).await;
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    tap(&running).await;
    sleep(Duration::from_millis(250)).await;
    tap(&running).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    // A single short tap 800 ms later postpones the idle timeout.
    sleep(Duration::from_millis(800)).await;
    tap(&running).await;
    no_note_within(&mut running, Duration::from_millis(1000)).await;
    // 1500 ms after that tap, the latch turns off with one closing hotkey.
    assert_eq!(next_note(&mut running).await, hotkey);
    no_note_within(&mut running, Duration::from_millis(500)).await;
    // The latch is off: a hold is normal push-to-talk.
    running.mock.inject(button("press_start")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    sleep(Duration::from_millis(400)).await;
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    finish(running).await;
}

#[tokio::test]
async fn slow_double_tap_does_not_latch() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    // Two short presses 700 ms apart are not a double click: each is a like.
    let like = Note::Effect(Effect::Key("👍 ok".to_owned()));
    let send = Note::Effect(Effect::Key("Return".to_owned()));
    running.mock.inject(button("press_start")).await;
    sleep(Duration::from_millis(150)).await;
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, like);
    assert_eq!(next_note(&mut running).await, send);
    sleep(Duration::from_millis(150)).await;
    running.mock.inject(button("press_start")).await;
    sleep(Duration::from_millis(140)).await;
    running.mock.inject(button("press_end")).await;
    assert_eq!(next_note(&mut running).await, like);
    assert_eq!(next_note(&mut running).await, send);
    no_note_within(&mut running, Duration::from_millis(500)).await;
    finish(running).await;
}

#[tokio::test]
async fn disconnect_while_latched_sends_the_closing_hotkey() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    tap(&running).await;
    sleep(Duration::from_millis(250)).await;
    tap(&running).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    running
        .mock
        .inject(ProtoMessage::DisconnectRequest(
            esphome_native_api::proto::DisconnectRequest { reason: 0 },
        ))
        .await;
    assert_eq!(next_note(&mut running).await, hotkey);
    let _ = wait_ready(&mut running).await;
    no_note_within(&mut running, Duration::from_millis(400)).await;
    finish(running).await;
}

#[tokio::test]
async fn disconnect_while_held_sends_the_closing_hotkey() {
    let mut running = open(false, false, false).await;
    let _ = wait_ready(&mut running).await;
    let hotkey = Note::Effect(Effect::Key("ctrl+d".to_owned()));
    running.mock.inject(button("press_start")).await;
    assert_eq!(next_note(&mut running).await, hotkey);
    running
        .mock
        .inject(ProtoMessage::DisconnectRequest(
            esphome_native_api::proto::DisconnectRequest { reason: 0 },
        ))
        .await;
    assert_eq!(next_note(&mut running).await, hotkey);
    // The release that never arrived must not close dictation a second time.
    let _ = wait_ready(&mut running).await;
    running.mock.inject(button("press_end")).await;
    no_note_within(&mut running, Duration::from_millis(500)).await;
    finish(running).await;
}
