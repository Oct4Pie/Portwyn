//! macOS keeps the display on for the keyboard and mouse, but not for a game
//! controller or a long scene.
use portwyn_protocol::GamepadSnapshot;
use std::time::{Duration, Instant};

const KEEP: Duration = Duration::from_secs(600);

/// The game now.
#[derive(Debug, Clone, Copy)]
#[allow(clippy::struct_excessive_bools)] // Four independent facts.
pub struct Scene {
    /// Portwyn has the Mac's input, and Linux's focused window is a game's.
    pub in_front: bool,
    pub drawing: bool,
    pub full_screen: bool,
    pub sound: bool,
}

#[derive(Debug, Default)]
pub struct DisplaySleep {
    last_use: Option<Instant>,
    controller_use: Option<Instant>,
}

impl DisplaySleep {
    /// Call for every controller sample; a short press falls between polls.
    pub fn controller(&mut self, now: Instant, pads: &GamepadSnapshot) {
        if in_use(pads) {
            self.last_use = Some(now);
            self.controller_use = Some(now);
        }
    }

    /// How long ago a controller was used.
    #[must_use]
    pub fn controller_idle(&self, now: Instant) -> Option<Duration> {
        self.controller_use
            .map(|last| now.saturating_duration_since(last))
    }

    /// Whether to keep the Mac's display on.
    pub fn keep_awake(&mut self, now: Instant, scene: Scene) -> bool {
        if !scene.in_front || !scene.drawing {
            return false;
        }
        if scene.full_screen && scene.sound {
            self.last_use = Some(now);
        }
        self.last_use
            .is_some_and(|last| now.saturating_duration_since(last) < KEEP)
    }
}

/// A stick or trigger at rest can drift, so it counts from a quarter.
fn in_use(pads: &GamepadSnapshot) -> bool {
    pads.iter().flatten().any(|pad| {
        pad.buttons != 0
            || pad.hat != [0, 0]
            || pad.sticks.iter().any(|axis| axis.unsigned_abs() > 8192)
            || pad.triggers.iter().any(|axis| *axis > 16384)
    })
}

/// How long ago the Mac's keyboard, mouse or trackpad was used.
#[cfg(target_os = "macos")]
#[must_use]
pub fn mac_input_idle() -> Duration {
    use objc2_core_graphics::{CGEventSource, CGEventSourceStateID, CGEventType};
    /// `kCGAnyInputEventType`
    const ANY: CGEventType = CGEventType(u32::MAX);
    let seconds =
        CGEventSource::seconds_since_last_event_type(CGEventSourceStateID::HIDSystemState, ANY);
    Duration::try_from_secs_f64(seconds).unwrap_or_default()
}

/// Holds the display on until dropped.
#[derive(Debug)]
pub struct DisplayAwake {
    #[cfg(target_os = "macos")]
    token:
        objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>,
}

impl DisplayAwake {
    #[must_use]
    pub fn begin() -> Self {
        Self {
            #[cfg(target_os = "macos")]
            token: objc2_foundation::NSProcessInfo::processInfo().beginActivityWithOptions_reason(
                objc2_foundation::NSActivityOptions::IdleDisplaySleepDisabled,
                objc2_foundation::ns_string!("Playing a game"),
            ),
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for DisplayAwake {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: the unmodified token from `begin`, ended once.
        unsafe { objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.token) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portwyn_protocol::GamepadState;

    const PLAYING: Scene = Scene {
        in_front: true,
        drawing: true,
        full_screen: false,
        sound: false,
    };

    fn pads(pad: GamepadState) -> GamepadSnapshot {
        [None, Some(pad), None, None]
    }

    fn pressed() -> GamepadSnapshot {
        pads(GamepadState {
            buttons: 1,
            ..GamepadState::default()
        })
    }

    #[test]
    fn a_controller_keeps_the_display_on_for_ten_minutes() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut sleep = DisplaySleep::default();
        assert!(!sleep.keep_awake(at(0), PLAYING));
        sleep.controller(at(1), &pressed());
        assert!(sleep.keep_awake(at(600), PLAYING));
        assert!(!sleep.keep_awake(at(601), PLAYING));
        sleep.controller(at(700), &pressed());
        assert!(sleep.keep_awake(at(700), PLAYING));
        // In the background, closed or stopped, then back.
        for scene in [
            Scene {
                in_front: false,
                ..PLAYING
            },
            Scene {
                drawing: false,
                ..PLAYING
            },
        ] {
            assert!(!sleep.keep_awake(at(701), scene));
        }
        assert!(sleep.keep_awake(at(702), PLAYING));
    }

    #[test]
    fn sound_counts_only_in_full_screen() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut sleep = DisplaySleep::default();
        let windowed = Scene {
            sound: true,
            ..PLAYING
        };
        assert!(!sleep.keep_awake(at(0), windowed));
        let scene = Scene {
            full_screen: true,
            ..windowed
        };
        assert!(sleep.keep_awake(at(0), scene));
        assert!(sleep.keep_awake(at(5000), scene));
        let silent = Scene {
            sound: false,
            ..scene
        };
        assert!(sleep.keep_awake(at(5599), silent));
        assert!(!sleep.keep_awake(at(5600), silent));
        let hidden = Scene {
            in_front: false,
            ..scene
        };
        assert!(!sleep.keep_awake(at(5601), hidden));
        assert!(!sleep.keep_awake(at(5602), silent));
    }

    #[test]
    fn a_controller_at_rest_is_not_in_use() {
        let rest = GamepadState {
            sticks: [3000, -3000, 0, 8192],
            triggers: [2000, 0],
            ..GamepadState::default()
        };
        assert!(!in_use(&[None; 4]) && !in_use(&pads(rest)));
        for pad in [
            GamepadState {
                hat: [0, -1],
                ..rest
            },
            GamepadState {
                sticks: [i16::MIN, 0, 0, 0],
                ..rest
            },
            GamepadState {
                triggers: [0, 30_000],
                ..rest
            },
        ] {
            assert!(in_use(&pads(pad)));
        }
    }

    #[test]
    fn the_display_can_be_held_and_released() {
        drop(DisplayAwake::begin());
    }
}
