//! Push-to-talk filter and spacing between keystrokes sent to the window.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Minimum gap between two consecutive keystrokes sent to the window.
pub const MIN_KEY_GAP: Duration = Duration::from_millis(250);

/// Phase of the desk push-to-talk button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Not pressed.
    Idle,
    /// Pressed, but the press has not reached `min_press` yet.
    Pending { since: Instant },
    /// Held for at least `min_press`; the start hotkey was sent.
    Held,
    /// Held for at least `min_press` while latched; nothing was sent yet.
    /// Releasing it turns the latch off and sends the closing hotkey.
    HeldLatched,
}

/// Hotkeys and latch change produced by one button event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PressOutcome {
    /// Number of hotkeys to send.
    pub keys: u8,
    /// `Some(true)` when the latch turned on, `Some(false)` when it turned off.
    pub latch: Option<bool>,
    /// The latch turned off because of a long hold while latched.
    pub long_hold_exit: bool,
}

impl PressOutcome {
    const fn keys(keys: u8) -> Self {
        Self {
            keys,
            latch: None,
            long_hold_exit: false,
        }
    }

    const fn latch_off_by_hold() -> Self {
        Self {
            keys: 1,
            latch: Some(false),
            long_hold_exit: true,
        }
    }
}

/// Drops presses shorter than `min_press`, such as single clicks, and turns two
/// short taps into a latched dictation (long mode).
#[derive(Debug)]
pub struct PressFilter {
    min_press: Duration,
    double_tap: Duration,
    latch_idle: Duration,
    phase: Phase,
    /// Whether the current press follows a short tap closely enough to be a double tap.
    candidate: bool,
    /// End of the last short tap that may start a double tap.
    last_short_end: Option<Instant>,
    latched: bool,
    /// Last button or dial event while latched, for the idle timeout.
    latch_activity: Option<Instant>,
    /// End of a single short tap outside long mode that becomes a like when no
    /// second press starts within the double click window.
    like_pending: Option<Instant>,
}

impl PressFilter {
    /// Create a filter that needs a press of at least `min_press`, and treats two
    /// short taps as a double click when the second starts at most `double_tap`
    /// after the first release, like a normal mouse double click. While latched,
    /// if no button or dial event happens for `latch_idle`, the latch turns off
    /// on its own.
    #[must_use]
    pub const fn new(min_press: Duration, double_tap: Duration, latch_idle: Duration) -> Self {
        Self {
            min_press,
            double_tap,
            latch_idle,
            phase: Phase::Idle,
            candidate: false,
            last_short_end: None,
            latched: false,
            latch_activity: None,
            like_pending: None,
        }
    }

    /// Record `press_start`. A start while already pressed is ignored.
    pub fn on_start(&mut self, now: Instant) {
        if self.latched {
            self.latch_activity = Some(now);
        }
        if self.phase == Phase::Idle {
            self.phase = Phase::Pending { since: now };
            self.candidate = self
                .last_short_end
                .is_some_and(|end| now.saturating_duration_since(end) <= self.double_tap);
            self.last_short_end = None;
            if self.candidate {
                // The second press of a double click, short or held, cancels the like.
                self.like_pending = None;
            }
        }
    }

    /// Record `press_end`. A short press sends nothing, unless it completes a
    /// double tap, which toggles the latch with one hotkey. A held press sends
    /// one closing hotkey, or two when the release arrived after `min_press`
    /// but before the timer was handled. While latched, a long hold turns the
    /// latch off and sends one closing hotkey; it does not start push-to-talk.
    pub fn on_end(&mut self, now: Instant) -> PressOutcome {
        let phase = self.phase;
        self.phase = Phase::Idle;
        let outcome = match phase {
            Phase::Pending { since } if now.saturating_duration_since(since) < self.min_press => {
                if self.candidate {
                    self.candidate = false;
                    self.latched = !self.latched;
                    PressOutcome {
                        keys: 1,
                        latch: Some(self.latched),
                        long_hold_exit: false,
                    }
                } else {
                    self.last_short_end = Some(now);
                    self.like_pending = if self.latched { None } else { Some(now) };
                    PressOutcome::keys(0)
                }
            }
            Phase::Pending { .. } => {
                self.candidate = false;
                if self.latched {
                    self.latched = false;
                    PressOutcome::latch_off_by_hold()
                } else {
                    PressOutcome::keys(2)
                }
            }
            Phase::Held => PressOutcome::keys(1),
            Phase::HeldLatched => {
                self.latched = false;
                PressOutcome::latch_off_by_hold()
            }
            Phase::Idle => PressOutcome::keys(0),
        };
        if self.latched {
            if phase != Phase::Idle {
                self.latch_activity = Some(now);
            }
        } else {
            self.latch_activity = None;
        }
        outcome
    }

    /// Handle the pending timer. Returns true when the start hotkey must be sent.
    pub fn on_timer(&mut self, now: Instant) -> bool {
        if let Phase::Pending { since } = self.phase {
            if now.saturating_duration_since(since) >= self.min_press {
                self.candidate = false;
                if self.latched {
                    self.phase = Phase::HeldLatched;
                    return false;
                }
                self.phase = Phase::Held;
                return true;
            }
        }
        false
    }

    /// When the pending timer should be checked.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        let press = match self.phase {
            Phase::Pending { since } => Some(since + self.min_press),
            Phase::Idle | Phase::Held | Phase::HeldLatched => None,
        };
        [press, self.idle_deadline(), self.like_deadline()]
            .into_iter()
            .flatten()
            .min()
    }

    /// When a pending single short tap can be decided to be a like: just after
    /// the double click window, which is inclusive.
    fn like_deadline(&self) -> Option<Instant> {
        self.like_pending
            .map(|at| at + self.double_tap + Duration::from_millis(1))
    }

    /// Check a pending single short tap. Returns true when it was a single short
    /// tap outside long mode and no second press started within the double click
    /// window, so the like must be sent.
    pub fn on_like_timeout(&mut self, now: Instant) -> bool {
        let Some(deadline) = self.like_deadline() else {
            return false;
        };
        if now < deadline {
            return false;
        }
        self.like_pending = None;
        !self.latched
    }

    /// When the latch idle timeout expires, if the latch is on and the button
    /// is not pressed.
    fn idle_deadline(&self) -> Option<Instant> {
        if !self.latched || self.phase != Phase::Idle {
            return None;
        }
        self.latch_activity.map(|at| at + self.latch_idle)
    }

    /// A dial turn that sent. While latched, it ends the latch, and the closing
    /// hotkey must follow the `Return`. Returns true when the latch was on.
    pub fn on_dial(&mut self) -> bool {
        if !self.latched {
            return false;
        }
        self.latched = false;
        self.latch_activity = None;
        self.last_short_end = None;
        true
    }

    /// Check the latch idle timeout. Returns true when the latch was on and
    /// idle for `latch_idle`, so the closing hotkey must be sent once. The latch is
    /// then off.
    pub fn on_idle_timeout(&mut self, now: Instant) -> bool {
        let Some(deadline) = self.idle_deadline() else {
            return false;
        };
        if now < deadline {
            return false;
        }
        self.latched = false;
        self.latch_activity = None;
        self.last_short_end = None;
        true
    }

    /// The session ended. Returns true when dictation is on, because the start
    /// hotkey was sent or the latch is on, so the closing hotkey must follow.
    /// The latch is cleared.
    pub fn on_disconnect(&mut self) -> bool {
        let close = self.phase == Phase::Held || self.latched;
        self.phase = Phase::Idle;
        self.candidate = false;
        self.last_short_end = None;
        self.latched = false;
        self.latch_activity = None;
        self.like_pending = None;
        close
    }
}

/// One output sent to the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyStroke {
    /// Key chord for `xdotool key`, such as `ctrl+d` or `Return`.
    Chord(String),
    /// Text typed with `xdotool type`, which supports Unicode such as 👍.
    Text(String),
}

/// Spaces keystrokes so two consecutive ones are at least `gap` apart.
#[derive(Debug)]
pub struct KeySpacer {
    gap: Duration,
    last: Option<Instant>,
    /// Queued chords, each with the minimum gap to keep after the previous one.
    queue: VecDeque<(KeyStroke, Duration)>,
}

impl KeySpacer {
    /// Create a spacer with minimum `gap`.
    #[must_use]
    pub fn new(gap: Duration) -> Self {
        Self {
            gap,
            last: None,
            queue: VecDeque::new(),
        }
    }

    /// Queue a key chord.
    pub fn push(&mut self, stroke: KeyStroke) {
        let gap = self.gap;
        self.push_after(stroke, gap);
    }

    /// Queue a keystroke that is sent at least `gap` after the previous one.
    pub fn push_after(&mut self, stroke: KeyStroke, gap: Duration) {
        self.queue.push_back((stroke, gap));
    }

    /// Gap required before the next queued chord.
    fn next_gap(&self) -> Duration {
        self.queue.front().map_or(self.gap, |(_, gap)| *gap)
    }

    /// Take the next chord when it may be sent at `now`.
    pub fn pop_ready(&mut self, now: Instant) -> Option<KeyStroke> {
        if self.queue.is_empty() || self.wait(now) > Duration::ZERO {
            return None;
        }
        let (stroke, _) = self.queue.pop_front()?;
        self.last = Some(now);
        Some(stroke)
    }

    /// Time left before the next queued chord may be sent.
    #[must_use]
    pub fn wait(&self, now: Instant) -> Duration {
        match self.last {
            Some(last) => self
                .next_gap()
                .saturating_sub(now.saturating_duration_since(last)),
            None => Duration::ZERO,
        }
    }

    /// When the next queued chord may be sent.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        if self.queue.is_empty() {
            return None;
        }
        Some(
            self.last
                .map_or_else(Instant::now, |last| last + self.next_gap()),
        )
    }

    /// Whether chords are waiting.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_millis(300);
    const DOUBLE: Duration = Duration::from_millis(500);
    const IDLE: Duration = Duration::from_secs(60);

    fn new_filter() -> PressFilter {
        PressFilter::new(MIN, DOUBLE, IDLE)
    }

    fn chord(value: &str) -> KeyStroke {
        KeyStroke::Chord(value.to_owned())
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn keys(count: u8) -> PressOutcome {
        PressOutcome::keys(count)
    }

    fn latch(on: bool) -> PressOutcome {
        PressOutcome {
            keys: 1,
            latch: Some(on),
            long_hold_exit: false,
        }
    }

    fn hold_exit() -> PressOutcome {
        PressOutcome::latch_off_by_hold()
    }

    /// Latch on with two short taps ending at 420 ms.
    fn latch_on(filter: &mut PressFilter, t0: Instant) {
        assert_eq!(tap(filter, t0, 0, 100), keys(0));
        assert_eq!(tap(filter, t0, 300, 420), latch(true));
    }

    /// Press and release between `start` and `end` ms after `t0`, handling the timer.
    fn tap(filter: &mut PressFilter, t0: Instant, start: u64, end: u64) -> PressOutcome {
        filter.on_start(t0 + ms(start));
        let timer_sent = u8::from(filter.on_timer(t0 + ms(end.min(start + 300))));
        let mut outcome = filter.on_end(t0 + ms(end));
        outcome.keys += timer_sent;
        outcome
    }

    #[test]
    fn short_press_alone_sends_nothing_at_once() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        filter.on_start(t0);
        assert_eq!(filter.deadline(), Some(t0 + MIN));
        assert_eq!(filter.on_end(t0 + ms(120)), keys(0));
        assert!(!filter.on_timer(t0 + MIN));
        // The like is decided once the double click window has passed.
        assert_eq!(filter.deadline(), Some(t0 + ms(120) + DOUBLE + ms(1)));
    }

    #[test]
    fn long_press_sends_start_then_end() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        filter.on_start(t0);
        assert!(!filter.on_timer(t0 + ms(299)));
        assert!(filter.on_timer(t0 + MIN));
        assert!(!filter.on_timer(t0 + ms(400)));
        assert_eq!(filter.on_end(t0 + ms(2000)), keys(1));
    }

    #[test]
    fn release_after_deadline_before_timer_sends_both() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        filter.on_start(t0);
        assert_eq!(filter.on_end(t0 + ms(350)), keys(2));
    }

    #[test]
    fn double_click_with_102_ms_gap_latches() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 80), keys(0));
        // Second press starts 102 ms after the first release.
        assert_eq!(tap(&mut filter, t0, 182, 260), latch(true));
        assert!(filter.on_disconnect());
    }

    #[test]
    fn press_after_short_tap_held_past_min_press_is_a_hold() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 80), keys(0));
        filter.on_start(t0 + ms(150));
        assert_eq!(filter.deadline(), Some(t0 + ms(450)));
        assert!(filter.on_timer(t0 + ms(450)));
        assert_eq!(filter.on_end(t0 + ms(1500)), keys(1));
        // Released after the deadline but before the timer.
        filter.on_start(t0 + ms(1600));
        assert_eq!(filter.on_end(t0 + ms(1950)), keys(2));
    }

    #[test]
    fn disconnect_while_held_closes() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        filter.on_start(t0);
        assert!(filter.on_timer(t0 + MIN));
        assert!(filter.on_disconnect());
        assert!(!filter.on_disconnect());
        assert_eq!(filter.on_end(t0 + ms(900)), keys(0));
    }

    #[test]
    fn disconnect_before_start_was_sent_sends_nothing() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        filter.on_start(t0);
        assert!(!filter.on_disconnect());
    }

    #[test]
    fn double_tap_toggles_the_latch_on_then_off() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        assert_eq!(tap(&mut filter, t0, 300, 420), latch(true));
        // A single short tap while latched does nothing.
        assert_eq!(tap(&mut filter, t0, 3000, 3100), keys(0));
        assert_eq!(tap(&mut filter, t0, 3300, 3400), latch(false));
        assert!(!filter.on_disconnect());
    }

    #[test]
    fn slow_second_tap_is_not_a_double_tap() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        assert_eq!(tap(&mut filter, t0, 601, 700), keys(0));
        assert!(!filter.on_disconnect());
    }

    #[test]
    fn long_hold_while_latched_turns_the_latch_off() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        latch_on(&mut filter, t0);
        filter.on_start(t0 + ms(2000));
        // The timer sends nothing: the closing hotkey comes on release.
        assert!(!filter.on_timer(t0 + ms(2300)));
        assert_eq!(filter.on_end(t0 + ms(4000)), hold_exit());
        assert!(!filter.on_disconnect());
        // Afterwards a hold is normal push-to-talk again.
        filter.on_start(t0 + ms(5000));
        assert!(filter.on_timer(t0 + ms(5300)));
        assert_eq!(filter.on_end(t0 + ms(6000)), keys(1));
    }

    #[test]
    fn long_hold_released_before_timer_while_latched_turns_the_latch_off() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        latch_on(&mut filter, t0);
        filter.on_start(t0 + ms(2000));
        assert_eq!(filter.on_end(t0 + ms(2350)), hold_exit());
        assert!(!filter.on_disconnect());
    }

    #[test]
    fn press_held_past_min_press_while_latched_turns_the_latch_off() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        latch_on(&mut filter, t0);
        // A short tap, then a press 100 ms later held long.
        assert_eq!(tap(&mut filter, t0, 2000, 2080), keys(0));
        filter.on_start(t0 + ms(2180));
        assert!(!filter.on_timer(t0 + ms(2480)));
        assert_eq!(filter.on_end(t0 + ms(3000)), hold_exit());
        assert!(!filter.on_disconnect());
    }

    #[test]
    fn short_tap_while_latched_keeps_the_latch() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        latch_on(&mut filter, t0);
        assert_eq!(tap(&mut filter, t0, 2000, 2100), keys(0));
        assert!(filter.on_disconnect());
    }

    #[test]
    fn double_click_gap_limit_is_inclusive() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        assert_eq!(tap(&mut filter, t0, 600, 680), latch(true));
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        assert_eq!(tap(&mut filter, t0, 601, 680), keys(0));
        assert!(!filter.on_disconnect());
    }

    #[test]
    fn dial_while_latched_turns_the_latch_off() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        latch_on(&mut filter, t0);
        assert!(filter.on_dial());
        assert!(!filter.on_dial());
        assert!(!filter.on_disconnect());
        // Afterwards a hold is normal push-to-talk again.
        filter.on_start(t0 + ms(5000));
        assert!(filter.on_timer(t0 + ms(5300)));
        assert_eq!(filter.on_end(t0 + ms(6000)), keys(1));
    }

    #[test]
    fn disconnect_while_latched_closes_and_clears_the_latch() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        assert_eq!(tap(&mut filter, t0, 300, 420), latch(true));
        assert!(filter.on_disconnect());
        assert!(!filter.on_disconnect());
    }

    #[test]
    fn latch_turns_off_after_idle_timeout() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        latch_on(&mut filter, t0);
        assert_eq!(filter.deadline(), Some(t0 + ms(420) + IDLE));
        assert!(!filter.on_idle_timeout((t0 + ms(420) + IDLE).checked_sub(ms(1)).unwrap()));
        assert!(filter.on_idle_timeout(t0 + ms(420) + IDLE));
        assert!(!filter.on_idle_timeout(t0 + ms(420) + IDLE + ms(1000)));
        assert_eq!(filter.deadline(), None);
        assert!(!filter.on_disconnect());
    }

    #[test]
    fn press_resets_the_latch_idle_timeout() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        latch_on(&mut filter, t0);
        // A single short tap 30 s later.
        assert_eq!(tap(&mut filter, t0, 30_420, 30_520), keys(0));
        assert!(!filter.on_idle_timeout(t0 + ms(60_520)));
        assert!(filter.on_idle_timeout(t0 + ms(90_520)));
    }

    #[test]
    fn idle_timeout_waits_while_the_button_is_pressed() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        latch_on(&mut filter, t0);
        filter.on_start(t0 + ms(50_000));
        assert!(!filter.on_idle_timeout(t0 + ms(70_000)));
        // Released as a long hold: the hold exits the latch instead.
        assert!(!filter.on_timer(t0 + ms(70_000)));
        assert_eq!(filter.on_end(t0 + ms(75_000)), hold_exit());
    }

    #[test]
    fn no_idle_timeout_when_not_latched() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        assert!(!filter.on_idle_timeout(t0 + ms(120_000)));
        assert!(filter.on_like_timeout(t0 + ms(120_000)));
        assert_eq!(filter.deadline(), None);
    }

    #[test]
    fn single_short_tap_becomes_a_like_after_the_double_click_window() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        assert_eq!(filter.deadline(), Some(t0 + ms(601)));
        assert!(!filter.on_like_timeout(t0 + ms(600)));
        assert!(filter.on_like_timeout(t0 + ms(601)));
        assert!(!filter.on_like_timeout(t0 + ms(700)));
        assert_eq!(filter.deadline(), None);
    }

    #[test]
    fn double_click_cancels_the_like() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        assert_eq!(tap(&mut filter, t0, 600, 680), latch(true));
        assert!(!filter.on_like_timeout(t0 + ms(5000)));
    }

    #[test]
    fn hold_after_short_tap_inside_the_window_cancels_the_like() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        filter.on_start(t0 + ms(300));
        assert!(filter.on_timer(t0 + ms(600)));
        assert!(!filter.on_like_timeout(t0 + ms(650)));
        assert_eq!(filter.on_end(t0 + ms(2000)), keys(1));
        assert!(!filter.on_like_timeout(t0 + ms(5000)));
    }

    #[test]
    fn single_short_tap_while_latched_is_not_a_like() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        latch_on(&mut filter, t0);
        assert_eq!(tap(&mut filter, t0, 2000, 2100), keys(0));
        assert!(!filter.on_like_timeout(t0 + ms(5000)));
    }

    #[test]
    fn like_then_hold_is_push_to_talk() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        assert!(filter.on_like_timeout(t0 + ms(601)));
        filter.on_start(t0 + ms(2000));
        assert!(filter.on_timer(t0 + ms(2300)));
        assert_eq!(filter.on_end(t0 + ms(3000)), keys(1));
        assert!(!filter.on_like_timeout(t0 + ms(5000)));
    }

    #[test]
    fn two_single_taps_apart_are_two_likes() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        // A press after the window starts its own single tap.
        filter.on_start(t0 + ms(700));
        assert_eq!(filter.on_end(t0 + ms(780)), keys(0));
        assert!(filter.on_like_timeout(t0 + ms(1281)));
        assert!(!filter.on_like_timeout(t0 + ms(5000)));
    }

    #[test]
    fn disconnect_drops_a_pending_like() {
        let t0 = Instant::now();
        let mut filter = new_filter();
        assert_eq!(tap(&mut filter, t0, 0, 100), keys(0));
        assert!(!filter.on_disconnect());
        assert!(!filter.on_like_timeout(t0 + ms(5000)));
    }

    #[test]
    fn spacer_keeps_the_minimum_gap_and_order() {
        let t0 = Instant::now();
        let mut spacer = KeySpacer::new(MIN_KEY_GAP);
        spacer.push(chord("ctrl+d"));
        spacer.push(chord("Return"));
        assert_eq!(spacer.pop_ready(t0), Some(chord("ctrl+d")));
        assert_eq!(spacer.pop_ready(t0 + ms(100)), None);
        assert_eq!(spacer.wait(t0 + ms(100)), ms(150));
        assert_eq!(spacer.pop_ready(t0 + ms(250)), Some(chord("Return")));
        assert!(spacer.is_empty());
    }

    #[test]
    fn spacer_honors_a_longer_gap_for_one_chord() {
        let t0 = Instant::now();
        let mut spacer = KeySpacer::new(MIN_KEY_GAP);
        spacer.push(chord("ctrl+d"));
        spacer.push_after(chord("Return"), ms(800));
        spacer.push(chord("ctrl+d"));
        assert_eq!(spacer.pop_ready(t0), Some(chord("ctrl+d")));
        assert_eq!(spacer.pop_ready(t0 + ms(799)), None);
        assert_eq!(spacer.deadline(), Some(t0 + ms(800)));
        assert_eq!(spacer.pop_ready(t0 + ms(800)), Some(chord("Return")));
        assert_eq!(spacer.pop_ready(t0 + ms(1049)), None);
        assert_eq!(spacer.pop_ready(t0 + ms(1050)), Some(chord("ctrl+d")));
    }
}
