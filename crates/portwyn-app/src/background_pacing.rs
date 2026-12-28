//! Home visibility controls a short guest compositor pacing lease.

use portwyn_core::PreferencesStore;
use portwyn_protocol::{BackgroundFrameRate, WindowReport};
use std::{
    collections::BTreeSet,
    io,
    path::Path,
    time::{Duration, Instant},
};

const GRACE: Duration = Duration::from_millis(500);
const RENEWAL: Duration = Duration::from_secs(1);

#[derive(Default)]
pub struct BackgroundPacing {
    hidden_since: Option<Instant>,
    sent: Option<(BackgroundFrameRate, Instant)>,
}

impl BackgroundPacing {
    #[must_use]
    pub fn request(
        &mut self,
        now: Instant,
        visible: bool,
        allowed: bool,
        target: BackgroundFrameRate,
    ) -> Option<BackgroundFrameRate> {
        let normal = BackgroundFrameRate::NORMAL;
        let desired = if visible || !allowed {
            self.hidden_since = None;
            normal
        } else if now.duration_since(*self.hidden_since.get_or_insert(now)) >= GRACE {
            target
        } else {
            normal
        };
        let pending = self.sent.map_or(desired != normal, |(sent, at)| {
            sent != desired || (desired != normal && now.duration_since(at) >= RENEWAL)
        });
        pending.then_some(desired)
    }

    pub fn sent(&mut self, now: Instant, rate: BackgroundFrameRate) {
        self.sent = Some((rate, now));
    }
}

/// Steam has a window identity convention. A title without a reliable
/// window identity conservatively exempts the desktop from pacing.
#[derive(Default)]
pub struct BackgroundExemptions {
    /// Window app IDs of titles kept at full speed.
    windows: BTreeSet<String>,
    unidentified: bool,
}

impl BackgroundExemptions {
    /// # Errors
    /// Returns an error if the preferences cannot be read.
    pub fn load(root: &Path) -> anyhow::Result<Self> {
        let store = PreferencesStore::new(root.to_owned())?;
        let mut result = Self::default();
        let titles = match std::fs::read_dir(store.titles_directory()) {
            Ok(titles) => titles,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(result),
            Err(error) => return Err(error.into()),
        };
        for entry in titles {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let Some(id) = name
                .to_str()
                .and_then(portwyn_core::title_key::title_id_from_file_name)
            else {
                continue;
            };
            let id = id.as_str();
            let Some(title) = store.load_title(id)? else {
                continue;
            };
            if title.graphics.keep_full_speed_in_background {
                match portwyn_core::title_key::TitleKey::parse(id)
                    .as_ref()
                    .and_then(crate::title_names::window_app_id)
                {
                    Some(window) => {
                        result.windows.insert(window);
                    }
                    None => result.unidentified = true,
                }
            }
        }
        Ok(result)
    }

    #[must_use]
    pub fn permits(&self, report: &WindowReport) -> bool {
        report.background_frame_rate_supported
            && !self.unidentified
            && (self.windows.is_empty()
                || (report.windows.len() < 128
                    && report.windows.iter().all(|window| {
                        window.app_id == "steam"
                            || (portwyn_core::title_key::is_store_game_window(&window.app_id)
                                || window.app_id == "steam_app_480")
                                && !self.windows.contains(&window.app_id)
                    })))
    }
}

#[must_use]
pub fn hidden_rate() -> Option<BackgroundFrameRate> {
    use portwyn_host_tools::env::developer_var;
    if developer_var("PORTWYN_BACKGROUND_THROTTLE").is_some_and(|value| value != "1") {
        return None;
    }
    let Some(raw) = developer_var("PORTWYN_BACKGROUND_FPS") else {
        return Some(BackgroundFrameRate::DEFAULT_HIDDEN);
    };
    raw.to_str()?
        .parse::<u8>()
        .ok()
        .filter(|hz| *hz != 0)
        .and_then(|hz| BackgroundFrameRate::try_from(hz).ok())
}

/// Home's poll rate while neither Home nor a popped-out window shows: tray
/// actions, notifications and window reports still need servicing.
pub const SERVICE_POLL_HZ: u16 = 4;

/// The desktop clock and Steam's occasional Library repaints can each
/// arrive on their own. A second nearby update means motion has resumed.
pub struct HomeActivity {
    last_update: Instant,
    last_burst: Instant,
}

impl HomeActivity {
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self {
            last_update: now,
            last_burst: now,
        }
    }

    pub fn update(&mut self, now: Instant) {
        if now.duration_since(self.last_update) <= Duration::from_millis(150) {
            self.last_burst = now;
        }
        self.last_update = now;
    }

    /// Detect idle gaps separately from paced motion. In either case a
    /// notification must be able to deliver the next update promptly.
    #[must_use]
    pub fn quiet(&self, now: Instant) -> bool {
        now.duration_since(self.last_burst) >= Duration::from_secs(2)
    }
}

/// Display rate while Home or an exported window shows, else the service rate.
#[must_use]
pub fn presentation_poll_hz(display_hz: u16, shown: bool) -> u16 {
    if shown {
        display_hz.clamp(30, 240)
    } else {
        SERVICE_POLL_HZ
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_home_keeps_a_service_rate() {
        assert_eq!(presentation_poll_hz(120, true), 120);
        assert_eq!(presentation_poll_hz(500, true), 240);
        assert_eq!(presentation_poll_hz(120, false), SERVICE_POLL_HZ);
    }

    #[test]
    fn isolated_repaints_stay_quiet_until_motion_returns() {
        let start = Instant::now();
        let mut activity = HomeActivity::new(start);
        assert!(!activity.quiet(start));
        for ms in (500..=4000).step_by(500) {
            let now = start + Duration::from_millis(ms);
            activity.update(now);
            assert_eq!(activity.quiet(now), ms >= 2000);
        }
        let burst = start + Duration::from_millis(4033);
        activity.update(burst);
        assert!(!activity.quiet(burst));
        for frame in 1..=300 {
            let now = burst + Duration::from_millis(16 * frame);
            activity.update(now);
            assert!(!activity.quiet(now));
        }
        assert!(activity.quiet(burst + Duration::from_secs(7)));
    }

    #[test]
    fn brief_hides_cancel_the_grace_and_show_restores_immediately() {
        let mut state = BackgroundPacing::default();
        let now = Instant::now();
        let rate = BackgroundFrameRate::DEFAULT_HIDDEN;
        assert_eq!(state.request(now, false, true, rate), None);
        assert_eq!(state.request(now + GRACE / 2, true, true, rate), None);
        assert_eq!(state.request(now + GRACE, false, true, rate), None);
        let entered = now + GRACE * 2;
        assert_eq!(state.request(entered, false, true, rate), Some(rate));
        state.sent(entered, rate);
        let later = entered + Duration::from_millis(1);
        assert_eq!(
            state.request(later, true, true, rate),
            Some(BackgroundFrameRate::NORMAL)
        );
        state.sent(later, BackgroundFrameRate::NORMAL);
        assert_eq!(state.request(later, true, true, rate), None);
    }

    #[test]
    fn lease_renews_and_lost_support_or_exemption_requests_release() {
        let mut state = BackgroundPacing::default();
        let now = Instant::now();
        let rate = BackgroundFrameRate::DEFAULT_HIDDEN;
        assert_eq!(state.request(now, false, true, rate), None);
        assert_eq!(state.request(now + GRACE, false, true, rate), Some(rate));
        // A failed send doesn't advance the state.
        assert_eq!(state.request(now + GRACE, false, true, rate), Some(rate));
        state.sent(now + GRACE, rate);
        assert_eq!(
            state.request(now + GRACE + RENEWAL / 2, false, true, rate),
            None
        );
        assert_eq!(
            state.request(now + GRACE + RENEWAL, false, true, rate),
            Some(rate)
        );
        assert_eq!(
            state.request(now + GRACE + RENEWAL, false, false, rate),
            Some(BackgroundFrameRate::NORMAL)
        );
    }

    #[test]
    fn opted_out_windows_exempt_the_desktop_even_without_focus() {
        let mut exemptions = BackgroundExemptions {
            windows: BTreeSet::from(["steam_app_230410".to_owned()]),
            unidentified: false,
        };
        let mut report = WindowReport {
            background_frame_rate_supported: true,
            windows: vec![portwyn_protocol::GuestWindow {
                id: "1".into(),
                title: "Game".into(),
                app_id: "steam_app_480".into(),
                active: false,
                fullscreen: None,
                absolute_pointer: false,
                can_terminate: false,
            }],
            ..Default::default()
        };
        assert!(exemptions.permits(&report));
        report.windows[0].app_id = "steam_app_230410".into();
        assert!(!exemptions.permits(&report));
        report.windows[0].app_id = "steam_proton".into();
        assert!(!exemptions.permits(&report));
        report.windows[0].app_id = "native-game".into();
        assert!(!exemptions.permits(&report));
        exemptions.windows.clear();
        assert!(exemptions.permits(&report));
        exemptions.unidentified = true;
        assert!(!exemptions.permits(&report));
    }
}
