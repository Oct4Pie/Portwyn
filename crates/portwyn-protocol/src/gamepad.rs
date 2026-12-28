//! Four stable controller slots. Each message replaces the entire state, so
//! disconnects and lost-focus releases cannot leave a held button behind.
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GamepadState {
    /// The buttons marked A, B, X and Y, then L1, R1, select, start, guide, L3, R3.
    pub buttons: u16,
    /// Left X/Y and right X/Y; Linux Y increases downwards.
    pub sticks: [i16; 4],
    pub triggers: [u16; 2],
    pub hat: [i8; 2],
}

pub type GamepadSnapshot = [Option<GamepadState>; 4];

#[must_use]
pub fn valid_gamepads(pads: &GamepadSnapshot) -> bool {
    pads.iter()
        .flatten()
        .all(|pad| pad.buttons & !0x7ff == 0 && pad.hat.iter().all(|axis| (-1..=1).contains(axis)))
}

#[must_use]
#[allow(clippy::cast_possible_truncation)] // Clamped finite normalized hardware value.
pub fn stick_axis(value: f32) -> i16 {
    if !value.is_finite() {
        return 0;
    }
    (value.clamp(-1.0, 1.0) * if value < 0.0 { 32768.0 } else { 32767.0 }).round() as i16
}

#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn trigger_axis(value: f32) -> u16 {
    if !value.is_finite() {
        return 0;
    }
    (value.clamp(0.0, 1.0) * 65535.0).round() as u16
}

/// How long Linux sees a press, or the gap between two presses, that ended
/// before it could be sent. A game at 30 frames a second reads every 33 ms.
const SHORT_PRESS: Duration = Duration::from_millis(50);
/// A trigger counts as pulled from an eighth of its travel.
const TRIGGER_PULLED: u16 = 8192;

/// One button, d-pad direction or trigger.
#[allow(clippy::struct_excessive_bools)] // Independent facts about one input.
#[derive(Debug, Clone, Copy, Default)]
struct Control {
    /// Down on the Mac now.
    down: bool,
    /// Down in the last update, and in the last one Linux confirmed.
    sent: bool,
    confirmed: bool,
    /// Pressed and released on the Mac since that was last sent.
    pressed: bool,
    released: bool,
    /// Keep `sent` until then, so that a game can read it.
    hold: Option<Instant>,
}

impl Control {
    fn set(&mut self, down: bool) {
        self.pressed |= down && !self.down;
        self.released |= !down && self.down;
        self.down = down;
    }

    /// Advances to the next state for Linux and returns it.
    fn next(&mut self, now: Instant) -> bool {
        if self.hold.is_some_and(|until| now < until) {
            return self.sent;
        }
        self.sent = if self.sent {
            self.down && !self.released
        } else {
            self.down || self.pressed
        };
        if self.sent {
            self.pressed = false;
        }
        self.released = self.sent && !self.down;
        self.hold = self.unsent().then(|| now + SHORT_PRESS);
        self.sent
    }

    const fn unsent(&self) -> bool {
        self.sent != self.down || self.pressed
    }

    /// Linux may not have seen the last update.
    fn restore(&mut self) {
        self.pressed |= self.sent && !self.confirmed;
        self.released |= !self.sent && self.confirmed;
        self.sent = self.confirmed;
        self.hold = None;
    }

    fn forget(&mut self) {
        self.pressed = false;
        self.released = self.sent && !self.down;
        self.hold = None;
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Trigger {
    control: Control,
    /// Highest value of the last pull and lowest one after it.
    peak: u16,
    low: u16,
}

impl Trigger {
    fn set(&mut self, value: u16) {
        let was_down = self.control.down;
        // Letting go halfway ends the pull, so a full pull is not lost. The
        // rest of the way down is not a new pull: that one has to rise.
        let least = if was_down {
            self.peak / 2
        } else {
            self.low.saturating_add(TRIGGER_PULLED / 2)
        };
        let down = value >= TRIGGER_PULLED.max(least);
        if down {
            let same_pull = was_down || self.control.pressed;
            self.peak = if same_pull {
                self.peak.max(value)
            } else {
                value
            };
        } else {
            self.low = if was_down { value } else { self.low.min(value) };
        }
        self.control.set(down);
    }

    fn next(&mut self, latest: u16, now: Instant) -> u16 {
        let was_sent = self.control.sent;
        match (self.control.next(now), self.control.down) {
            (true, true) if was_sent => latest,
            (true, _) => self.peak,
            (false, true) => self.low,
            (false, false) => latest,
        }
    }
}

const BUTTONS: usize = 11;

#[derive(Debug, Clone, Copy, Default)]
struct PadUpdates {
    latest: Option<GamepadState>,
    sent: Option<GamepadState>,
    confirmed: Option<GamepadState>,
    buttons: [Control; BUTTONS],
    /// Negative and positive direction of each d-pad axis.
    hat: [[Control; 2]; 2],
    triggers: [Trigger; 2],
}

impl PadUpdates {
    fn controls(&mut self) -> impl Iterator<Item = &mut Control> {
        self.buttons
            .iter_mut()
            .chain(self.hat.iter_mut().flatten())
            .chain(self.triggers.iter_mut().map(|trigger| &mut trigger.control))
    }

    fn unsent(&self) -> bool {
        self.latest != self.sent
            || self
                .buttons
                .iter()
                .chain(self.hat.iter().flatten())
                .chain(self.triggers.iter().map(|trigger| &trigger.control))
                .any(Control::unsent)
    }

    fn set(&mut self, pad: Option<GamepadState>) {
        self.latest = pad;
        let Some(pad) = pad else {
            for control in self.controls() {
                control.down = false;
                control.forget();
            }
            return;
        };
        for (bit, button) in self.buttons.iter_mut().enumerate() {
            button.set(pad.buttons & (1 << bit) != 0);
        }
        for (axis, value) in self.hat.iter_mut().zip(pad.hat) {
            axis[0].set(value < 0);
            axis[1].set(value > 0);
        }
        for (trigger, value) in self.triggers.iter_mut().zip(pad.triggers) {
            trigger.set(value);
        }
    }

    fn next(&mut self, now: Instant) -> Option<GamepadState> {
        let Some(mut pad) = self.latest else {
            for control in self.controls() {
                control.sent = false;
                control.released = false;
            }
            self.sent = None;
            return None;
        };
        pad.buttons = 0;
        for (bit, button) in self.buttons.iter_mut().enumerate() {
            pad.buttons |= u16::from(button.next(now)) << bit;
        }
        for (axis, value) in self.hat.iter_mut().zip(&mut pad.hat) {
            // Only one direction is down at a time. The one Linux has is
            // first, else one that has ended.
            let ended = |control: &Control| control.pressed && !control.down;
            let first =
                usize::from(axis[1].sent || !axis[0].sent && ended(&axis[1]) && !ended(&axis[0]));
            let direction = if axis[first].next(now) {
                Some(first)
            } else {
                axis[1 - first].next(now).then_some(1 - first)
            };
            // What ended before this direction went down is too late now.
            if let Some(held) = direction.filter(|&held| axis[held].down && !axis[held].released) {
                axis[1 - held].pressed = false;
            }
            *value = match direction {
                Some(0) => -1,
                Some(_) => 1,
                None => 0,
            };
        }
        for (trigger, value) in self.triggers.iter_mut().zip(&mut pad.triggers) {
            *value = trigger.next(*value, now);
        }
        self.sent = Some(pad);
        self.sent
    }

    fn confirm(&mut self) {
        self.confirmed = self.sent;
        for control in self.controls() {
            control.confirmed = control.sent;
        }
    }

    fn restore(&mut self) {
        if let Some(sent) = self.sent {
            for (trigger, value) in self.triggers.iter_mut().zip(sent.triggers) {
                if trigger.control.sent {
                    trigger.peak = trigger.peak.max(value);
                }
            }
        }
        self.sent = self.confirmed;
        self.controls().for_each(Control::restore);
    }

    fn forget(&mut self) {
        self.controls().for_each(Control::forget);
    }
}

/// Controller updates for Linux, one at a time. A press that ends while an
/// update waits for its reply is still sent, followed by its release. Several
/// presses of one button in that time count as one.
#[derive(Debug, Clone, Default)]
pub struct GamepadUpdates {
    pads: [PadUpdates; 4],
    failed: bool,
}

impl GamepadUpdates {
    pub fn set(&mut self, pads: &GamepadSnapshot) {
        for (updates, pad) in self.pads.iter_mut().zip(pads) {
            updates.set(*pad);
        }
    }

    #[must_use]
    pub fn latest(&self) -> GamepadSnapshot {
        self.pads.each_ref().map(|pad| pad.latest)
    }

    /// Whether an update now would change anything in Linux.
    #[must_use]
    pub fn due(&self, now: Instant) -> bool {
        self.pads.iter().any(|pad| {
            let mut next = *pad;
            pad.unsent() && next.next(now) != pad.sent
        })
    }

    /// The next update. Answer it with `confirm` or `fail`.
    pub fn next(&mut self, now: Instant) -> GamepadSnapshot {
        self.pads.each_mut().map(|pad| pad.next(now))
    }

    pub fn confirm(&mut self) {
        self.failed = false;
        self.pads.iter_mut().for_each(PadUpdates::confirm);
    }

    /// Sends the lost presses once more. After a second failure they are too
    /// old to be worth sending.
    pub fn fail(&mut self) {
        self.pads.iter_mut().for_each(PadUpdates::restore);
        if self.failed {
            self.forget_presses();
        }
        self.failed = true;
    }

    /// Drops presses that have ended. What is held now is still sent.
    pub fn forget_presses(&mut self) {
        self.pads.iter_mut().for_each(PadUpdates::forget);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn axes_clamp_and_neutralize_invalid_hardware_values() {
        assert_eq!(
            [stick_axis(-2.0), stick_axis(0.0), stick_axis(2.0)],
            [-32768, 0, 32767]
        );
        assert_eq!(
            [trigger_axis(-1.0), trigger_axis(0.5), trigger_axis(2.0)],
            [0, 32768, 65535]
        );
        assert_eq!(stick_axis(f32::NAN), 0);
        assert_eq!(trigger_axis(f32::INFINITY), 0);
    }
    #[test]
    fn snapshots_round_trip_and_reject_unknown_controls() {
        let mut pads = [Some(GamepadState::default()); 4];
        assert!(valid_gamepads(&pads));
        let encoded = serde_json::to_vec(&pads).unwrap();
        assert_eq!(
            pads,
            serde_json::from_slice::<GamepadSnapshot>(&encoded).unwrap()
        );
        pads[2].as_mut().unwrap().buttons = 0x8000;
        assert!(!valid_gamepads(&pads));
        pads[2] = Some(GamepadState {
            hat: [2, 0],
            ..GamepadState::default()
        });
        assert!(!valid_gamepads(&pads));
    }

    fn pad(buttons: u16, hat: [i8; 2], triggers: [u16; 2]) -> GamepadSnapshot {
        let state = GamepadState {
            buttons,
            triggers,
            hat,
            ..GamepadState::default()
        };
        [Some(state), None, None, None]
    }

    /// Every update Linux gets until nothing is left to send, with a reply
    /// after `reply` each time.
    fn drain(
        updates: &mut GamepadUpdates,
        now: &mut Instant,
        reply: Duration,
    ) -> Vec<GamepadState> {
        let mut seen = Vec::new();
        for _ in 0..1000 {
            if updates.due(*now) {
                seen.push(updates.next(*now)[0].expect("connected"));
                *now += reply;
                updates.confirm();
            } else {
                *now += Duration::from_millis(1);
            }
        }
        assert_eq!(seen.last().copied(), updates.latest()[0]);
        seen
    }

    fn connected() -> (GamepadUpdates, Instant) {
        let (mut updates, now) = (GamepadUpdates::default(), Instant::now());
        updates.set(&pad(0, [0; 2], [0; 2]));
        assert!(updates.due(now));
        assert_eq!(updates.next(now), pad(0, [0; 2], [0; 2]));
        (updates, now)
    }

    const FAST: Duration = Duration::from_millis(2);

    #[test]
    fn a_press_that_ends_before_the_reply_is_sent_and_released() {
        for short in [
            pad(1 << 3, [0; 2], [0; 2]),
            pad(0, [-1, 0], [0; 2]),
            pad(0, [0, 1], [0; 2]),
            pad(0, [0; 2], [0, 65535]),
        ] {
            let (mut updates, mut now) = connected();
            updates.set(&short);
            updates.set(&pad(0, [0; 2], [0; 2]));
            updates.confirm();
            let start = now;
            let seen = drain(&mut updates, &mut now, FAST);
            assert_eq!(seen, [short[0].unwrap(), GamepadState::default()]);
            assert!(now - start > SHORT_PRESS);
        }
    }

    #[test]
    fn a_game_can_read_a_short_press_while_the_sticks_keep_moving() {
        let (mut updates, now) = connected();
        updates.set(&pad(1, [0; 2], [0; 2]));
        updates.set(&pad(0, [0; 2], [0; 2]));
        updates.confirm();
        assert_eq!(updates.next(now)[0].unwrap().buttons, 1);
        updates.confirm();
        let mut moved = pad(0, [0; 2], [0; 2]);
        moved[0].as_mut().unwrap().sticks[0] = 900;
        assert!(!updates.due(now + SHORT_PRESS / 2));
        updates.set(&moved);
        assert!(updates.due(now + SHORT_PRESS / 2));
        let next = updates.next(now + SHORT_PRESS / 2)[0].unwrap();
        assert_eq!((next.buttons, next.sticks[0]), (1, 900));
        updates.confirm();
        assert!(!updates.due(now + SHORT_PRESS / 2));
        assert_eq!(updates.next(now + SHORT_PRESS), moved);
    }

    #[test]
    fn a_normal_press_and_release_are_sent_at_once() {
        let (mut updates, now) = connected();
        for held in [
            pad(1, [1, 0], [40000, 0]),
            pad(1, [-1, 0], [30000, 0]),
            pad(0, [0; 2], [500, 0]),
        ] {
            updates.confirm();
            updates.set(&held);
            assert!(updates.due(now));
            assert_eq!(updates.next(now), held);
            assert!(!updates.due(now + SHORT_PRESS * 2));
        }
    }

    #[test]
    fn repeated_taps_never_become_a_held_button() {
        let (mut updates, mut now) = connected();
        let mut seen = Vec::new();
        for _ in 0..20 {
            for _ in 0..2 {
                updates.set(&pad(1, [0; 2], [0; 2]));
                updates.set(&pad(0, [0; 2], [0; 2]));
            }
            now += Duration::from_millis(100);
            updates.confirm();
            seen.push(updates.next(now)[0].unwrap().buttons);
        }
        assert!(seen.chunks(2).all(|pair| pair == [1, 0]), "{seen:?}");
        updates.confirm();
        assert!(drain(&mut updates, &mut now, FAST).len() <= 2);

        // A second press that is held stays a second press.
        updates.set(&pad(1, [0; 2], [0; 2]));
        assert_eq!(updates.next(now), pad(1, [0; 2], [0; 2]));
        updates.set(&pad(0, [0; 2], [0; 2]));
        updates.set(&pad(1, [0; 2], [0; 2]));
        updates.confirm();
        let buttons: Vec<_> = drain(&mut updates, &mut now, FAST)
            .iter()
            .map(|pad| pad.buttons)
            .collect();
        assert_eq!(buttons, [0, 1]);
    }

    #[test]
    fn opposite_directions_are_never_down_together() {
        let (mut updates, mut now) = connected();
        for x in [-1, 0, 1, 0] {
            updates.set(&pad(0, [x, 0], [0; 2]));
        }
        updates.confirm();
        let seen: Vec<_> = drain(&mut updates, &mut now, FAST)
            .iter()
            .map(|pad| pad.hat[0])
            .collect();
        assert_eq!(seen, [-1, 1, 0]);
    }

    #[test]
    fn a_trigger_keeps_its_peak_only_for_a_pull_that_was_missed() {
        let values = |values: &[u16]| {
            let (mut updates, mut now) = connected();
            for value in values {
                updates.set(&pad(0, [0; 2], [*value, 0]));
            }
            updates.confirm();
            drain(&mut updates, &mut now, FAST)
                .iter()
                .map(|pad| pad.triggers[0])
                .collect::<Vec<_>>()
        };
        assert_eq!(values(&[30000, 65535, 9000]), [65535, 9000]);
        assert_eq!(values(&[20000, 40000]), [40000]);
        assert_eq!(values(&[4000, 100]), [100]);
    }

    /// What Linux has at each millisecond while the Mac reads `input` every
    /// `sample` ms and an update takes `reply` to `reply + 3` ms.
    fn play(
        input: impl Fn(u64) -> GamepadSnapshot,
        sample: u64,
        reply: u64,
        length: u64,
    ) -> Vec<GamepadState> {
        let (mut updates, start) = (GamepadUpdates::default(), Instant::now());
        let (mut linux, mut sent) = (GamepadState::default(), GamepadState::default());
        let mut answer = None;
        (0..length)
            .map(|ms| {
                let now = start + Duration::from_millis(ms);
                if ms % sample == 0 {
                    updates.set(&input(ms));
                }
                if answer == Some(ms) {
                    updates.confirm();
                    linux = sent;
                    answer = None;
                }
                if answer.is_none() && updates.due(now) {
                    sent = updates.next(now)[0].unwrap();
                    answer = Some(ms + reply + ms * 7 % 4);
                }
                linux
            })
            .collect()
    }

    #[test]
    fn letting_go_of_a_trigger_is_never_a_second_pull() {
        for (sample, reply) in [4, 8, 16]
            .into_iter()
            .flat_map(|sample| [2, 8, 12, 17, 25, 60].map(|reply| (sample, reply)))
        {
            for release in (30..=200_u64).step_by(10) {
                for phase in 0..sample * 3 {
                    let (start, end) = (60 + phase, 60 + phase + release);
                    let input = |ms: u64| {
                        let left = end.saturating_sub(ms).min(release);
                        let value = u16::try_from(65535 * left / release).unwrap();
                        pad(0, [0; 2], [value, 0])
                    };
                    let seen = play(input, sample, reply, end + 300);
                    let case = format!("{sample} {reply} {release} {phase}");
                    let falling = &seen[usize::try_from(start).unwrap()..];
                    let peak = falling.iter().position(|pad| pad.triggers[0] == 65535);
                    assert!(
                        falling[peak.unwrap_or(0)..]
                            .windows(2)
                            .all(|pair| pair[1].triggers[0] <= pair[0].triggers[0]),
                        "it rose: {case}"
                    );
                    // One update on its way, the next one and one sample.
                    let last = usize::try_from(end + 2 * (reply + 3) + sample).unwrap();
                    assert!(
                        seen[last..].iter().all(|pad| pad.triggers[0] == 0),
                        "it stayed: {case}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_trigger_pulled_again_from_halfway_is_a_new_pull() {
        let (mut updates, mut now) = connected();
        for value in [65535, 25000, 20000, 23000, 65535] {
            updates.set(&pad(0, [0; 2], [value, 0]));
        }
        updates.confirm();
        let seen: Vec<_> = drain(&mut updates, &mut now, FAST)
            .iter()
            .map(|pad| pad.triggers[0])
            .collect();
        assert_eq!(seen, [65535]);
        for value in [25000, 20000, 23000, 65535] {
            updates.set(&pad(0, [0; 2], [value, 0]));
        }
        let seen: Vec<_> = drain(&mut updates, &mut now, FAST)
            .iter()
            .map(|pad| pad.triggers[0])
            .collect();
        assert_eq!(seen, [20000, 65535]);
    }

    #[test]
    fn a_short_direction_is_sent_before_the_next_one_or_not_at_all() {
        for (x, expected) in [
            (&[1, 0, -1][..], &[1, -1][..]),
            (&[-1, 0, 1], &[-1, 1]),
            (&[-1, 1, -1], &[1, -1]),
            (&[1, -1, 1], &[-1, 1]),
        ] {
            let (mut updates, mut now) = connected();
            for x in x {
                updates.set(&pad(0, [*x, 0], [0; 2]));
            }
            updates.confirm();
            let hat = |seen: Vec<GamepadState>| {
                seen.iter()
                    .map(|pad| i32::from(pad.hat[0]))
                    .collect::<Vec<_>>()
            };
            assert_eq!(hat(drain(&mut updates, &mut now, FAST)), expected);
            updates.set(&pad(0, [0; 2], [0; 2]));
            assert_eq!(hat(drain(&mut updates, &mut now, FAST)), [0]);
        }
    }

    /// Fast random presses of a button and the d-pad: Linux gets no press
    /// that is long over and none that wasn't made.
    #[test]
    fn no_button_or_direction_comes_back_later() {
        let mut random = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |bound: u64| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random % bound
        };
        for round in 0..200 {
            let (sample, reply) = (1 + below(16), 2 + below(120));
            let mut steps = Vec::new();
            let mut at = 0;
            while at < 3000 {
                let longest = if below(8) == 0 { 900 } else { 60 };
                at += 5 + below(longest);
                let x = [-1, 0, 1][usize::try_from(below(3)).unwrap()];
                steps.push((at, pad(u16::from(below(2) == 0), [x, 0], [0; 2])));
            }
            let input = |ms: u64| {
                let index = steps.partition_point(|(at, _)| *at <= ms);
                index
                    .checked_sub(1)
                    .map_or(pad(0, [0; 2], [0; 2]), |index| steps[index].1)
            };
            let seen = play(input, sample, reply, 4500);
            // An update on its way, three holds of 50 ms (gap, press and
            // release), each with its reply, and one sample.
            let late = sample + 4 * (reply + 4) + 3 * 50;
            let mac: Vec<_> = (0..4500).map(|ms| input(ms)[0].unwrap()).collect();
            let mut last = [None; 3];
            for (ms, (pad, mac)) in (0_u64..).zip(seen.iter().zip(&mac)) {
                let down = |pad: &GamepadState| [pad.buttons == 1, pad.hat[0] < 0, pad.hat[0] > 0];
                for ((last, linux), mac) in last.iter_mut().zip(down(pad)).zip(down(mac)) {
                    if mac {
                        *last = Some(ms);
                    }
                    assert!(
                        !linux || last.is_some_and(|last| ms - last <= late),
                        "round {round}, {ms} ms, sample {sample}, reply {reply}"
                    );
                }
            }
            let presses = |pads: &[GamepadState], down: &dyn Fn(&GamepadState) -> bool| {
                pads.windows(2)
                    .filter(|pair| !down(&pair[0]) && down(&pair[1]))
                    .count()
            };
            let downs: [&dyn Fn(&GamepadState) -> bool; 3] =
                [&|pad| pad.buttons == 1, &|pad| pad.hat[0] < 0, &|pad| {
                    pad.hat[0] > 0
                }];
            for down in downs {
                assert!(presses(&seen, down) <= presses(&mac, down), "round {round}");
            }
        }
    }

    #[test]
    fn a_lost_pad_or_an_expiry_releases_everything() {
        let (mut updates, now) = connected();
        updates.set(&pad(1, [1, 0], [65535, 0]));
        updates.set(&pad(0, [0; 2], [0; 2]));
        updates.set(&[None; 4]);
        updates.confirm();
        assert!(updates.due(now));
        assert_eq!(updates.next(now), [None; 4]);
        updates.confirm();
        assert!(!updates.due(now + SHORT_PRESS * 2));
        // The next pad starts with what it holds.
        updates.set(&pad(2, [0; 2], [0; 2]));
        assert_eq!(updates.next(now), pad(2, [0; 2], [0; 2]));
    }

    #[test]
    fn a_failed_press_is_sent_once_more() {
        let (mut updates, mut now) = connected();
        updates.confirm();
        updates.set(&pad(1, [0; 2], [0; 2]));
        assert_eq!(updates.next(now), pad(1, [0; 2], [0; 2]));
        updates.set(&pad(0, [0; 2], [0; 2]));
        updates.fail();
        let seen: Vec<_> = drain(&mut updates.clone(), &mut now, FAST)
            .iter()
            .map(|pad| pad.buttons)
            .collect();
        assert_eq!(seen, [1, 0]);
        assert_eq!(updates.next(now), pad(1, [0; 2], [0; 2]));
        updates.fail();
        assert_eq!(updates.next(now), pad(0, [0; 2], [0; 2]));

        // What is still held is not forgotten.
        updates.set(&pad(4, [0; 2], [0; 2]));
        updates.fail();
        assert_eq!(updates.next(now), pad(4, [0; 2], [0; 2]));
    }

    #[test]
    fn controller_command_survives_split_transport_frames() {
        use crate::{FrameDecoder, Message, Request, RequestCommand, encode_message};
        let message = Message::Request(Request {
            id: u64::MAX - 2,
            command: RequestCommand::SetGamepads {
                pads: [Some(GamepadState::default()); 4],
            },
        });
        let bytes = encode_message(&message).unwrap();
        for split in 0..bytes.len() {
            let mut decoder = FrameDecoder::new();
            decoder.push(&bytes[..split]).unwrap();
            assert!(decoder.next_message().unwrap().is_none());
            decoder.push(&bytes[split..]).unwrap();
            assert_eq!(decoder.next_message().unwrap(), Some(message.clone()));
        }
    }
}
