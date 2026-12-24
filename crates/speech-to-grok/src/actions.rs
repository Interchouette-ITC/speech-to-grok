//! Desk actions triggered by button and voice-assistant events.

use crate::error::Error;

/// What to do when a button gesture arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskAction {
    /// Activate the configured window and send the configured chord.
    Hotkey,
    /// Send Escape to the configured window.
    Escape,
    /// Send Return to the configured window.
    Return,
    /// Raise the default sink volume.
    VolumeUp,
    /// Lower the default sink volume.
    VolumeDown,
    /// Toggle the microphone and speaker bridge.
    Call,
    /// Record the event and do nothing else.
    Ignore,
}

impl DeskAction {
    /// Parse a configuration token.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Config`] when `value` is not a known action name.
    pub fn parse(value: &str) -> Result<Self, Error> {
        match value.trim().to_ascii_lowercase().as_str() {
            "hotkey" => Ok(Self::Hotkey),
            "escape" | "esc" => Ok(Self::Escape),
            "return" | "enter" => Ok(Self::Return),
            "volume_up" => Ok(Self::VolumeUp),
            "volume_down" => Ok(Self::VolumeDown),
            "call" => Ok(Self::Call),
            "ignore" => Ok(Self::Ignore),
            other => Err(Error::Config(format!("unknown action '{other}'"))),
        }
    }
}

/// Side effect of a desk action, independent of process spawning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Key chord for `xdotool`, after the window is focused.
    Key(String),
    /// Relative volume step understood by `wpctl` (`5%+` or `5%-`).
    Volume(&'static str),
    /// Start or stop the audio bridge.
    ToggleCall,
    /// No process is spawned.
    None,
}

/// Map a desk action to a concrete effect.
#[must_use]
pub fn effect_for(action: DeskAction, hotkey_combo: &str) -> Effect {
    match action {
        DeskAction::Hotkey => Effect::Key(hotkey_combo.to_owned()),
        DeskAction::Escape => Effect::Key("Escape".to_owned()),
        DeskAction::Return => Effect::Key("Return".to_owned()),
        DeskAction::VolumeUp => Effect::Volume("5%+"),
        DeskAction::VolumeDown => Effect::Volume("5%-"),
        DeskAction::Call => Effect::ToggleCall,
        DeskAction::Ignore => Effect::None,
    }
}

/// Action configured for a button event name.
#[must_use]
pub fn action_for_button(
    event_type: &str,
    single: DeskAction,
    double: DeskAction,
    triple: DeskAction,
    long: DeskAction,
) -> Option<DeskAction> {
    match event_type {
        "click" | "press" | "single_press" | "single" => Some(single),
        "double_press" | "double_click" | "double" => Some(double),
        "triple_press" | "triple_click" | "triple" => Some(triple),
        "long_press" | "long_click" | "long" => Some(long),
        // Desk push-to-talk edges always toggle dictation with the hotkey.
        "press_start" | "press_end" => Some(DeskAction::Hotkey),
        // Desk dial turn sends the dictated text.
        "dial_turn" => Some(DeskAction::Return),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_actions_and_maps_button_names() {
        assert_eq!(
            DeskAction::parse("volume_up").expect("up"),
            DeskAction::VolumeUp
        );
        assert_eq!(
            action_for_button(
                "double_press",
                DeskAction::Hotkey,
                DeskAction::Ignore,
                DeskAction::Call,
                DeskAction::Escape
            ),
            Some(DeskAction::Ignore)
        );
        assert_eq!(
            effect_for(DeskAction::VolumeDown, "ctrl+d"),
            Effect::Volume("5%-")
        );
        assert_eq!(
            effect_for(DeskAction::Hotkey, "ctrl+d"),
            Effect::Key("ctrl+d".to_owned())
        );
    }

    #[test]
    fn desk_push_to_talk_and_dial_events_are_fixed() {
        let map = |event: &str| {
            action_for_button(
                event,
                DeskAction::Ignore,
                DeskAction::Call,
                DeskAction::Call,
                DeskAction::Escape,
            )
        };
        assert_eq!(map("press_start"), Some(DeskAction::Hotkey));
        assert_eq!(map("press_end"), Some(DeskAction::Hotkey));
        assert_eq!(map("dial_turn"), Some(DeskAction::Return));
        assert_eq!(
            effect_for(DeskAction::Return, "ctrl+d"),
            Effect::Key("Return".to_owned())
        );
    }
}
