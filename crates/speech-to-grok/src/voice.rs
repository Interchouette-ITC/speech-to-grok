//! Voice-assistant session state.
//!
//! `Idle` waits for a start request. `Active` forwards microphone audio.
//! `Stopping` has sent the closing events and returns to `Idle`.

use esphome_native_api::proto::VoiceAssistantEvent;

use crate::actions::DeskAction;

/// Phase of one voice-assistant capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoicePhase {
    /// No capture is open on the device.
    Idle,
    /// Microphone frames are expected.
    Active,
    /// Closing events have been produced.
    Stopping,
}

/// Message or local effect produced by a transition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VoiceStep {
    /// `VoiceAssistantResponse`. `error` is set when the pipeline cannot run.
    Response { error: bool },
    /// `VoiceAssistantEventResponse` event type.
    Event(VoiceAssistantEvent),
    /// Local desk action for a button-triggered pipeline.
    Desk(DeskAction),
    /// Microphone PCM to forward into the virtual source.
    Pcm(Vec<u8>),
}

/// Tracks one voice-assistant pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceMachine {
    phase: VoicePhase,
    /// When false, a start request is a button gesture and the pipeline is closed immediately.
    audio: bool,
    single: DeskAction,
}

impl VoiceMachine {
    /// Create a machine. `audio` selects capture versus an immediate close.
    #[must_use]
    pub fn new(audio: bool, single: DeskAction) -> Self {
        Self {
            phase: VoicePhase::Idle,
            audio,
            single,
        }
    }

    /// Current phase.
    #[cfg(test)]
    #[must_use]
    pub const fn phase(&self) -> VoicePhase {
        self.phase
    }

    /// Enable or disable microphone forwarding for the next pipeline.
    pub const fn set_audio(&mut self, audio: bool) {
        self.audio = audio;
    }

    /// Handle `VoiceAssistantRequest.start`.
    #[must_use]
    pub fn on_start(&mut self, start: bool) -> Vec<VoiceStep> {
        if start {
            return self.begin();
        }
        self.end()
    }

    /// Handle one `VoiceAssistantAudio` message.
    #[must_use]
    pub fn on_audio(&mut self, pcm: &[u8], end: bool) -> Vec<VoiceStep> {
        if self.phase != VoicePhase::Active {
            return Vec::new();
        }
        let mut steps = Vec::new();
        if !pcm.is_empty() {
            steps.push(VoiceStep::Pcm(pcm.to_vec()));
        }
        if end {
            steps.extend(self.finish_events());
        }
        steps
    }

    /// Close an active pipeline, for example when the process is stopping.
    #[must_use]
    pub fn stop(&mut self) -> Vec<VoiceStep> {
        self.end()
    }

    fn begin(&mut self) -> Vec<VoiceStep> {
        if self.phase == VoicePhase::Active {
            return vec![VoiceStep::Response { error: false }];
        }
        if !self.audio {
            self.phase = VoicePhase::Idle;
            return vec![
                VoiceStep::Response { error: false },
                VoiceStep::Event(VoiceAssistantEvent::VoiceAssistantRunEnd),
                VoiceStep::Desk(self.single),
            ];
        }
        self.phase = VoicePhase::Active;
        vec![
            VoiceStep::Response { error: false },
            VoiceStep::Event(VoiceAssistantEvent::VoiceAssistantRunStart),
            VoiceStep::Event(VoiceAssistantEvent::VoiceAssistantSttStart),
        ]
    }

    fn end(&mut self) -> Vec<VoiceStep> {
        if self.phase != VoicePhase::Active {
            self.phase = VoicePhase::Idle;
            return Vec::new();
        }
        self.finish_events()
    }

    fn finish_events(&mut self) -> Vec<VoiceStep> {
        self.phase = VoicePhase::Stopping;
        let steps = vec![
            VoiceStep::Event(VoiceAssistantEvent::VoiceAssistantSttEnd),
            VoiceStep::Event(VoiceAssistantEvent::VoiceAssistantRunEnd),
        ];
        self.phase = VoicePhase::Idle;
        steps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn button_mode_closes_the_pipeline_and_emits_the_desk_action() {
        let mut machine = VoiceMachine::new(false, DeskAction::Hotkey);
        let steps = machine.on_start(true);
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert_eq!(
            steps,
            vec![
                VoiceStep::Response { error: false },
                VoiceStep::Event(VoiceAssistantEvent::VoiceAssistantRunEnd),
                VoiceStep::Desk(DeskAction::Hotkey),
            ]
        );
        assert_eq!(machine.on_audio(&[1, 2], true), []);
    }

    #[test]
    fn audio_mode_streams_then_returns_to_idle() {
        let mut machine = VoiceMachine::new(true, DeskAction::Hotkey);
        let start = machine.on_start(true);
        assert_eq!(machine.phase(), VoicePhase::Active);
        assert!(start.iter().any(|step| matches!(
            step,
            VoiceStep::Event(VoiceAssistantEvent::VoiceAssistantSttStart)
        )));
        let audio = machine.on_audio(&[9, 8, 7, 6], false);
        assert_eq!(audio, vec![VoiceStep::Pcm(vec![9, 8, 7, 6])]);
        let end = machine.on_start(false);
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert_eq!(
            end,
            vec![
                VoiceStep::Event(VoiceAssistantEvent::VoiceAssistantSttEnd),
                VoiceStep::Event(VoiceAssistantEvent::VoiceAssistantRunEnd),
            ]
        );
        assert_eq!(machine.stop(), []);
    }

    #[test]
    fn audio_end_flag_closes_once() {
        let mut machine = VoiceMachine::new(true, DeskAction::Ignore);
        let _ = machine.on_start(true);
        let steps = machine.on_audio(&[], true);
        assert_eq!(machine.phase(), VoicePhase::Idle);
        assert_eq!(steps.len(), 2);
        assert_eq!(machine.on_start(false), []);
    }
}
