//! Constructors for the native API messages this program sends.

use std::time::{SystemTime, UNIX_EPOCH};

use esphome_native_api::parser::ProtoMessage;
use esphome_native_api::proto::{
    AuthenticationRequest, DisconnectRequest, DisconnectResponse, GetTimeResponse, HelloRequest,
    ListEntitiesRequest, MediaPlayerCommand, MediaPlayerCommandRequest, ParsedTimezone,
    PingRequest, PingResponse, SubscribeStatesRequest, SubscribeVoiceAssistantRequest,
    VoiceAssistantEvent, VoiceAssistantEventResponse, VoiceAssistantResponse,
};
#[cfg(test)]
use esphome_native_api::proto::{
    AuthenticationResponse, DeviceInfoResponse, HelloResponse, ListEntitiesButtonResponse,
    ListEntitiesDoneResponse, ListEntitiesEventResponse, ListEntitiesMediaPlayerResponse,
    ListEntitiesNumberResponse, ListEntitiesSelectResponse, ListEntitiesSensorResponse,
    ListEntitiesSwitchResponse,
};

/// Client hello. API 1.10 is understood by current Voice Preview Edition firmware.
#[must_use]
pub fn hello_request() -> ProtoMessage {
    ProtoMessage::HelloRequest(HelloRequest {
        client_info: "speech-to-grok".to_owned(),
        api_version_major: 1,
        api_version_minor: 10,
        outgoing_connection_target: false,
    })
}

/// Historical connect message (wire id 3) with an empty password.
#[must_use]
pub fn legacy_connect_request() -> ProtoMessage {
    ProtoMessage::AuthenticationRequest(AuthenticationRequest {
        password: String::new(),
    })
}

/// Successful historical connect reply (wire id 4).
#[cfg(test)]
#[must_use]
pub fn legacy_connect_response() -> ProtoMessage {
    ProtoMessage::AuthenticationResponse(AuthenticationResponse {
        invalid_password: false,
    })
}

/// Empty ping.
#[must_use]
pub fn ping_request() -> ProtoMessage {
    ProtoMessage::PingRequest(PingRequest {})
}

/// Empty pong.
#[must_use]
pub fn ping_response() -> ProtoMessage {
    ProtoMessage::PingResponse(PingResponse {})
}

/// Ask the device to close the socket after its acknowledgement.
#[must_use]
pub fn disconnect_request() -> ProtoMessage {
    ProtoMessage::DisconnectRequest(DisconnectRequest { reason: 0 })
}

/// Acknowledgement of a disconnect.
#[must_use]
pub fn disconnect_response() -> ProtoMessage {
    ProtoMessage::DisconnectResponse(DisconnectResponse {})
}

/// Device identity query.
#[must_use]
pub fn device_info_request() -> ProtoMessage {
    ProtoMessage::DeviceInfoRequest(esphome_native_api::proto::DeviceInfoRequest {})
}

/// Entity list query.
#[must_use]
pub fn list_entities_request() -> ProtoMessage {
    ProtoMessage::ListEntitiesRequest(ListEntitiesRequest {})
}

/// Subscribe to state and event updates.
#[must_use]
pub fn subscribe_states_request() -> ProtoMessage {
    ProtoMessage::SubscribeStatesRequest(SubscribeStatesRequest {})
}

/// Subscribe to voice-assistant triggers and API microphone audio.
///
/// Flag bit 0 (`VOICE_ASSISTANT_SUBSCRIBE_API_AUDIO`) asks the device to send
/// PCM in `VoiceAssistantAudio` instead of opening a UDP socket.
#[must_use]
pub fn subscribe_voice_assistant() -> ProtoMessage {
    ProtoMessage::SubscribeVoiceAssistantRequest(SubscribeVoiceAssistantRequest {
        subscribe: true,
        flags: 1,
    })
}

/// Tell the device where, or whether, to stream audio.
#[must_use]
pub fn voice_assistant_response(error: bool) -> ProtoMessage {
    ProtoMessage::VoiceAssistantResponse(VoiceAssistantResponse { port: 0, error })
}

/// Pipeline event sent back to the device.
#[must_use]
pub fn voice_event(event: VoiceAssistantEvent) -> ProtoMessage {
    ProtoMessage::VoiceAssistantEventResponse(VoiceAssistantEventResponse {
        event_type: event as i32,
        data: Vec::new(),
    })
}

/// Play or stop a URL on a media-player entity.
#[must_use]
pub fn media_command(key: u32, command: MediaPlayerCommand, url: Option<&str>) -> ProtoMessage {
    ProtoMessage::MediaPlayerCommandRequest(MediaPlayerCommandRequest {
        key,
        has_command: true,
        command: command as i32,
        has_volume: false,
        volume: 0.0,
        has_media_url: url.is_some(),
        media_url: url.unwrap_or("").to_owned(),
        has_announcement: false,
        announcement: false,
        device_id: 0,
    })
}

/// Current UTC time for `GetTimeRequest`.
#[must_use]
pub fn get_time_response() -> ProtoMessage {
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let epoch_seconds = u32::try_from(epoch).unwrap_or(u32::MAX);
    #[allow(deprecated)]
    ProtoMessage::GetTimeResponse(GetTimeResponse {
        epoch_seconds,
        timezone: "UTC".to_owned(),
        parsed_timezone: Some(ParsedTimezone {
            std_offset_seconds: 0,
            dst_offset_seconds: 0,
            dst_start: None,
            dst_end: None,
        }),
    })
}

/// Hello reply used by the test server.
#[cfg(test)]
#[must_use]
pub fn hello_response(name: &str) -> ProtoMessage {
    ProtoMessage::HelloResponse(HelloResponse {
        api_version_major: 1,
        api_version_minor: 10,
        server_info: "test-device".to_owned(),
        name: name.to_owned(),
    })
}

/// Small device-info reply used by the test server.
#[cfg(test)]
#[must_use]
#[allow(deprecated)]
pub fn sample_device_info(name: &str) -> ProtoMessage {
    ProtoMessage::DeviceInfoResponse(DeviceInfoResponse {
        uses_password: false,
        name: name.to_owned(),
        mac_address: "20:F8:3B:0A:67:44".to_owned(),
        esphome_version: "2026.10.2".to_owned(),
        compilation_time: String::new(),
        model: "voice-pe".to_owned(),
        has_deep_sleep: false,
        project_name: String::new(),
        project_version: String::new(),
        webserver_port: 0,
        legacy_bluetooth_proxy_version: 0,
        bluetooth_proxy_feature_flags: 0,
        manufacturer: "home-assistant".to_owned(),
        friendly_name: "Voice PE".to_owned(),
        legacy_voice_assistant_version: 0,
        voice_assistant_feature_flags: 1,
        suggested_area: String::new(),
        bluetooth_mac_address: String::new(),
        api_encryption_supported: false,
        devices: Vec::new(),
        areas: Vec::new(),
        area: None,
        zwave_proxy_feature_flags: 0,
        zwave_home_id: 0,
        serial_proxies: Vec::new(),
        api_encryption_provisionable: false,
        api_outgoing_connection_supported: false,
    })
}

/// Entity list used by the test server, followed by the caller with `list_done`.
#[cfg(test)]
#[must_use]
#[allow(deprecated)]
pub fn sample_entities() -> Vec<ProtoMessage> {
    vec![
        ProtoMessage::ListEntitiesEventResponse(ListEntitiesEventResponse {
            object_id: "center_button".to_owned(),
            key: 1,
            name: "Center Button".to_owned(),
            icon: String::new(),
            disabled_by_default: false,
            entity_category: 0,
            device_class: "button".to_owned(),
            event_types: vec![
                "double_press".to_owned(),
                "triple_press".to_owned(),
                "long_press".to_owned(),
            ],
            device_id: 0,
        }),
        ProtoMessage::ListEntitiesButtonResponse(ListEntitiesButtonResponse {
            object_id: "factory_reset".to_owned(),
            key: 2,
            name: "Factory Reset".to_owned(),
            icon: String::new(),
            disabled_by_default: true,
            entity_category: 2,
            device_class: "restart".to_owned(),
            device_id: 0,
        }),
        ProtoMessage::ListEntitiesMediaPlayerResponse(ListEntitiesMediaPlayerResponse {
            object_id: "media_player".to_owned(),
            key: 3,
            name: "Speaker".to_owned(),
            icon: String::new(),
            disabled_by_default: false,
            entity_category: 0,
            supports_pause: true,
            supported_formats: Vec::new(),
            device_id: 0,
            feature_flags: 0,
        }),
        ProtoMessage::ListEntitiesNumberResponse(ListEntitiesNumberResponse {
            object_id: "dial".to_owned(),
            key: 4,
            name: "Dial".to_owned(),
            icon: String::new(),
            min_value: 0.0,
            max_value: 100.0,
            step: 1.0,
            disabled_by_default: false,
            entity_category: 0,
            unit_of_measurement: String::new(),
            mode: 0,
            device_class: String::new(),
            device_id: 0,
        }),
        ProtoMessage::ListEntitiesSelectResponse(ListEntitiesSelectResponse {
            object_id: "wake_word".to_owned(),
            key: 5,
            name: "Wake word".to_owned(),
            icon: String::new(),
            options: vec!["okay_nabu".to_owned()],
            disabled_by_default: false,
            entity_category: 0,
            device_id: 0,
        }),
        ProtoMessage::ListEntitiesSwitchResponse(ListEntitiesSwitchResponse {
            object_id: "mute".to_owned(),
            key: 6,
            name: "Mute".to_owned(),
            icon: String::new(),
            assumed_state: false,
            disabled_by_default: false,
            entity_category: 0,
            device_class: String::new(),
            device_id: 0,
        }),
        ProtoMessage::ListEntitiesSensorResponse(ListEntitiesSensorResponse {
            object_id: "led_ring".to_owned(),
            key: 7,
            name: "LED ring".to_owned(),
            icon: String::new(),
            unit_of_measurement: String::new(),
            accuracy_decimals: 0,
            force_update: false,
            device_class: String::new(),
            state_class: 0,
            legacy_last_reset_type: 0,
            disabled_by_default: false,
            entity_category: 0,
            device_id: 0,
        }),
    ]
}

/// Marks the end of `ListEntities*Response`.
#[cfg(test)]
#[must_use]
pub fn list_done() -> ProtoMessage {
    ProtoMessage::ListEntitiesDoneResponse(ListEntitiesDoneResponse {})
}
