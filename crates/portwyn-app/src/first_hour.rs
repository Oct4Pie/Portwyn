//! Decisions behind a newcomer's first hour: pointer capture, Steam setup
//! progress, a nearly full disk, paste, graphics fallback and first-run hints.
//! The Mac interface shows the results; nothing here touches it.
use portwyn_core::{ClipboardSharing, GraphicsApiFamily};
use std::time::{Duration, SystemTime};

/// The guest's Steam setup progress file in the Control share.
pub const STEAM_SETUP_FILE: &str = "steam-setup";
/// Older progress means the writer stopped; the guest refreshes it every 2 s.
pub const STEAM_SETUP_STALE: Duration = Duration::from_secs(30);
/// Clock skew allowed for a progress file stamped in the future.
pub const STEAM_SETUP_FUTURE: Duration = Duration::from_secs(5);

/// Whether progress modified at `modified` is current at `now`. A time
/// further ahead than [`STEAM_SETUP_FUTURE`] is stale, not fresh forever.
#[must_use]
pub fn steam_setup_fresh(modified: SystemTime, now: SystemTime) -> bool {
    match now.duration_since(modified) {
        Ok(age) => age <= STEAM_SETUP_STALE,
        Err(ahead) => ahead.duration() <= STEAM_SETUP_FUTURE,
    }
}

/// A game window must stay out of front this long before an automatic
/// capture ends, so a brief focus change doesn't drop the mouse.
pub const CAPTURE_RELEASE_DELAY: Duration = Duration::from_millis(1500);

/// A click captures the pointer only while a fullscreen game is in front.
/// Windowed games, launchers and Picture in Picture keep absolute input.
#[must_use]
pub const fn capture_on_click(fullscreen_game_in_front: bool, absolute_only: bool) -> bool {
    fullscreen_game_in_front && !absolute_only
}

#[must_use]
pub fn focused_fullscreen(windows: Option<&[portwyn_protocol::GuestWindow]>, app: &str) -> bool {
    windows.is_some_and(|windows| {
        windows.iter().any(|window| {
            window.active
                && window.fullscreen == Some(true)
                && !window.absolute_pointer
                && window.app_id.eq_ignore_ascii_case(app)
        })
    })
}

/// Release a capture the click made once no game has been in front for
/// [`CAPTURE_RELEASE_DELAY`]. A capture the player chose stays.
#[must_use]
pub fn release_automatic_capture(chosen_by_player: bool, away_for: Option<Duration>) -> bool {
    !chosen_by_player && away_for.is_some_and(|away| away >= CAPTURE_RELEASE_DELAY)
}

/// Whether the focused guest window belongs to a game: a window class only a
/// store's launcher gives game windows, or a name in `running` (the window
/// classes and program names of running game sessions).
#[must_use]
pub fn is_game_window(app_name: &str, running: &[&str]) -> bool {
    portwyn_core::title_key::is_store_game_window(app_name)
        || (!app_name.is_empty()
            && running
                .iter()
                .any(|game| game.eq_ignore_ascii_case(app_name)))
}

/// Home status for the guest's Steam setup progress file: `downloading
/// <done> <total>` or `installing`. Anything else is ignored.
#[must_use]
pub fn steam_setup_status(raw: &[u8]) -> Option<String> {
    const LIMIT: u64 = 16 << 30;
    let text = std::str::from_utf8(raw).ok()?.trim();
    let mut words = text.split(' ');
    match (words.next()?, words.next(), words.next(), words.next()) {
        ("installing", None, None, None) => Some("Getting Steam ready…".into()),
        ("downloading", Some(done), Some(total), None) => {
            let done: u64 = done.parse().ok()?;
            let total: u64 = total.parse().ok()?;
            if total == 0 || total > LIMIT || done > total {
                return None;
            }
            // The size too, so a slow line still visibly moves.
            Some(format!(
                "Getting Steam ready… {}% ({} of {})",
                done * 100 / total,
                crate::storage_capacity::human_bytes(done),
                crate::storage_capacity::human_bytes(total)
            ))
        }
        _ => None,
    }
}

/// The guest disk counts as nearly full at 90% of its size. With `discard`,
/// the sparse file's allocated blocks follow what Linux uses.
#[must_use]
pub fn disk_nearly_full(allocated: u64, size: u64) -> bool {
    size > 0 && u128::from(allocated) * 10 >= u128::from(size) * 9
}

/// The once-a-session sheet when the Mac drops below about 15 GB free,
/// early enough to remove a game before a download fills the Mac. A paused
/// session has its own notice with **Resume**.
#[must_use]
pub fn mac_space_alert(report: portwyn_core::DiskSpaceReport) -> Option<(&'static str, String)> {
    let bytes = report
        .available_bytes
        .filter(|_| report.low() && !report.paused)?;
    Some((
        "Your Mac is low on space",
        format!(
            "{} free. Remove a game in Steam or free up space on your Mac. Games pause if your Mac runs out of space.",
            crate::storage_capacity::human_bytes(bytes)
        ),
    ))
}

#[must_use]
pub fn mac_space_recovered(disk: &std::path::Path) -> bool {
    space_outside_warning(crate::storage_capacity::available_bytes(disk).ok())
}

fn space_outside_warning(available_bytes: Option<u64>) -> bool {
    available_bytes.is_some_and(|bytes| bytes >= portwyn_core::DISK_SPACE_LOW_BYTES)
}

/// ⌘V needs Mac → Portwyn sharing to paste Mac text.
#[must_use]
pub const fn paste_needs_permission(mode: ClipboardSharing) -> bool {
    !mode.allows_mac_to_linux()
}

/// **Turn On Clipboard** adds Mac → Portwyn and keeps any Portwyn → Mac choice.
#[must_use]
pub const fn clipboard_with_paste(mode: ClipboardSharing) -> ClipboardSharing {
    match mode {
        ClipboardSharing::Off => ClipboardSharing::MacToLinux,
        ClipboardSharing::LinuxToMac => ClipboardSharing::Bidirectional,
        other => other,
    }
}

/// The API a game most likely draws with, from the APIs the guest saw it
/// import. Newer Direct3D wins: D3D12 games often import D3D11 too.
#[must_use]
pub fn primary_api(detected: &[String]) -> Option<GraphicsApiFamily> {
    const ORDER: [(&str, GraphicsApiFamily); 7] = [
        ("d3d12", GraphicsApiFamily::D3d12),
        ("d3d11", GraphicsApiFamily::D3d11),
        ("d3d10", GraphicsApiFamily::D3d10),
        ("d3d9", GraphicsApiFamily::D3d9),
        ("d3d8", GraphicsApiFamily::D3d8),
        ("vulkan", GraphicsApiFamily::Vulkan),
        ("opengl", GraphicsApiFamily::OpenGl),
    ];
    ORDER
        .iter()
        .find(|(name, _)| detected.iter().any(|api| api.eq_ignore_ascii_case(name)))
        .map(|(_, api)| *api)
}

/// The next route to try after `current`, in the order the game's settings
/// menu lists them (the catalogue's preference order), wrapping once. `choices`
/// holds only available routes as `(id, label)`. None when nothing else runs.
#[must_use]
pub fn next_route<'a>(
    choices: &'a [(String, String)],
    current: Option<&str>,
    used: Option<&str>,
) -> Option<&'a (String, String)> {
    let start = current
        .and_then(|id| choices.iter().position(|(choice, _)| choice == id))
        .map_or(0, |index| index + 1);
    (0..choices.len())
        .map(|offset| &choices[(start + offset) % choices.len()])
        .find(|(id, _)| ![current, used].contains(&Some(id.as_str())))
}

/// Running titles whose game is preparing graphics. Sessions are
/// `(title_id, executable)`; preparation reports process names. With one
/// running game and no name match, that game is the one preparing.
#[must_use]
pub fn preparing_titles(
    sessions: &[(String, Option<String>)],
    preparing: &[String],
) -> Vec<String> {
    if preparing.is_empty() {
        return Vec::new();
    }
    let matched: Vec<String> = sessions
        .iter()
        .filter(|(_, exe)| {
            exe.as_deref()
                .is_some_and(|exe| preparing.iter().any(|app| app.eq_ignore_ascii_case(exe)))
        })
        .map(|(title, _)| title.clone())
        .collect();
    if matched.is_empty() && sessions.len() == 1 {
        return vec![sessions[0].0.clone()];
    }
    matched
}

/// Don't say a game stopped responding while it is preparing graphics.
#[must_use]
pub fn hide_hang_notice(title_id: Option<&str>, preparing: &[String]) -> bool {
    match title_id {
        Some(title) => preparing.iter().any(|id| id == title),
        None => !preparing.is_empty(),
    }
}

/// One-time hints, kept by the app between launches.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // Independent one-time flags.
pub struct FirstRun {
    /// Setup made a new disk; welcome the player once its desktop is ready.
    pub welcome_pending: bool,
    pub welcome_shown: bool,
    pub capture_hint_shown: bool,
}

impl FirstRun {
    /// A new disk means a fresh setup, unless the player was welcomed before.
    pub fn note_new_disk(&mut self) {
        if !self.welcome_shown {
            self.welcome_pending = true;
        }
    }

    #[must_use]
    pub const fn welcome_due(&self, desktop_ready: bool) -> bool {
        desktop_ready && self.welcome_pending && !self.welcome_shown
    }

    pub fn welcome_seen(&mut self) {
        self.welcome_shown = true;
        self.welcome_pending = false;
    }

    /// True once: on the first capture ever.
    pub fn take_capture_hint(&mut self) -> bool {
        !std::mem::replace(&mut self.capture_hint_shown, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_recovery_requires_a_known_reading_outside_the_warning_range() {
        let threshold = portwyn_core::DISK_SPACE_LOW_BYTES;
        assert!(!space_outside_warning(None));
        assert!(!space_outside_warning(Some(threshold - 1)));
        assert!(space_outside_warning(Some(threshold)));
        assert!(space_outside_warning(Some(threshold + 1)));
    }

    #[test]
    fn windowed_launcher_with_game_class_keeps_absolute_input() {
        let parent = portwyn_protocol::GuestWindow {
            id: "1".into(),
            title: "Cayne".into(),
            app_id: "steam_app_0".into(),
            active: false,
            fullscreen: Some(true),
            absolute_pointer: false,
            can_terminate: false,
        };
        let dialog = portwyn_protocol::GuestWindow {
            id: "2".into(),
            title: "Launcher".into(),
            active: true,
            fullscreen: Some(false),
            ..parent.clone()
        };
        let mut windows = [parent, dialog];
        assert!(!capture_on_click(
            focused_fullscreen(Some(&windows), "steam_app_0"),
            false
        ));
        // Resizing Home made the same launcher cover the smaller output.
        windows[1].fullscreen = Some(true);
        windows[1].absolute_pointer = true;
        assert!(!focused_fullscreen(Some(&windows), "steam_app_0"));
        windows[0].active = true;
        windows[1].active = false;
        assert!(capture_on_click(
            focused_fullscreen(Some(&windows), "steam_app_0"),
            false
        ));
    }

    #[test]
    fn only_a_game_in_front_captures_and_leaving_it_releases() {
        assert!(capture_on_click(true, false));
        assert!(!capture_on_click(false, false));
        assert!(!capture_on_click(true, true));
        assert!(is_game_window("steam_app_1091500", &[]));
        assert!(is_game_window("Game.exe", &["game.exe"]));
        // Heroic games run under Proton with SteamAppId=0.
        assert!(is_game_window("steam_app_0", &[]));
        for desktop in [
            "Heroic",
            "steam",
            "steamwebhelper",
            "portwyn-browser",
            "",
            "steam_app_",
            "steam_app_x",
        ] {
            assert!(!is_game_window(desktop, &["game.exe"]), "{desktop}");
        }
        assert!(!release_automatic_capture(false, None));
        assert!(!release_automatic_capture(
            false,
            Some(Duration::from_millis(500))
        ));
        assert!(release_automatic_capture(
            false,
            Some(CAPTURE_RELEASE_DELAY)
        ));
        assert!(!release_automatic_capture(
            true,
            Some(Duration::from_secs(60))
        ));
    }

    #[test]
    fn steam_setup_progress_from_the_future_is_stale() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(steam_setup_fresh(now, now));
        assert!(steam_setup_fresh(now - STEAM_SETUP_STALE, now));
        assert!(!steam_setup_fresh(
            now - STEAM_SETUP_STALE - Duration::from_secs(1),
            now
        ));
        assert!(steam_setup_fresh(now + STEAM_SETUP_FUTURE, now));
        assert!(!steam_setup_fresh(now + Duration::from_secs(3600), now));
    }

    #[test]
    fn steam_setup_progress_is_bounded_plain_text() {
        assert_eq!(
            steam_setup_status(b"downloading 250000000 1000000000\n").as_deref(),
            Some("Getting Steam ready… 25% (250 MB of 1.0 GB)")
        );
        assert_eq!(
            steam_setup_status(b"installing\n").as_deref(),
            Some("Getting Steam ready…")
        );
        for bad in [
            &b"downloading 2 1"[..],
            b"downloading 1 0",
            b"downloading 1",
            b"downloading -1 5",
            b"downloading 1 99999999999999",
            b"installing now",
            b"\xff",
            b"",
        ] {
            assert_eq!(steam_setup_status(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn mac_space_alert_comes_early_and_not_while_paused() {
        let report = |available_bytes, paused| portwyn_core::DiskSpaceReport {
            available_bytes,
            paused,
        };
        let (title, body) = mac_space_alert(report(Some(12_345_000_000), false)).unwrap();
        assert_eq!(title, "Your Mac is low on space");
        assert!(body.starts_with("12.3 GB free. Remove a game in Steam"));
        assert!(mac_space_alert(report(Some(portwyn_core::DISK_SPACE_LOW_BYTES), false)).is_none());
        assert!(mac_space_alert(report(Some(1), true)).is_none());
        assert!(mac_space_alert(report(None, false)).is_none());
    }

    #[test]
    fn disk_counts_as_nearly_full_at_ninety_percent() {
        const GIB: u64 = 1 << 30;
        assert!(!disk_nearly_full(0, 0));
        assert!(!disk_nearly_full(115 * GIB, 128 * GIB));
        assert!(disk_nearly_full(116 * GIB, 128 * GIB));
        assert!(disk_nearly_full(u64::MAX, u64::MAX));
    }

    #[test]
    fn turning_on_paste_keeps_the_other_direction() {
        use ClipboardSharing::{Bidirectional, LinuxToMac, MacToLinux, Off};
        assert!(paste_needs_permission(Off));
        assert!(paste_needs_permission(LinuxToMac));
        assert!(!paste_needs_permission(MacToLinux));
        assert!(!paste_needs_permission(Bidirectional));
        assert_eq!(clipboard_with_paste(Off), MacToLinux);
        assert_eq!(clipboard_with_paste(LinuxToMac), Bidirectional);
        assert_eq!(clipboard_with_paste(MacToLinux), MacToLinux);
        assert_eq!(clipboard_with_paste(Bidirectional), Bidirectional);
    }

    #[test]
    fn another_setting_follows_the_menu_order_and_skips_the_failed_route() {
        let choices: Vec<(String, String)> = ["dxvk-kk", "wined3d-zink", "dxmt"]
            .iter()
            .map(|id| ((*id).into(), format!("Label {id}")))
            .collect();
        let next = |current| next_route(&choices, current, None).map(|(id, _)| id.as_str());
        assert_eq!(next(Some("dxvk-kk")), Some("wined3d-zink"));
        assert_eq!(next(Some("wined3d-zink")), Some("dxmt"));
        assert_eq!(next(Some("dxmt")), Some("dxvk-kk"));
        assert_eq!(next(Some("unknown")), Some("dxvk-kk"));
        assert_eq!(next(None), Some("dxvk-kk"));
        let only = vec![("dxvk-kk".to_owned(), "DXVK".to_owned())];
        assert!(next_route(&only, Some("dxvk-kk"), None).is_none());
        assert!(next_route(&[], None, None).is_none());
        // The failed start used another option than the setting.
        let used = |choices| next_route(choices, Some("dxvk-kk"), Some("wined3d-zink"));
        assert_eq!(used(&choices).unwrap().0, "dxmt");
        assert!(used(&choices[..2]).is_none());
        assert_eq!(
            primary_api(&["d3d11".into(), "d3d12".into()]),
            Some(GraphicsApiFamily::D3d12)
        );
        assert_eq!(
            primary_api(&["opengl".into()]),
            Some(GraphicsApiFamily::OpenGl)
        );
        assert_eq!(primary_api(&[]), None);
    }

    #[test]
    fn preparation_hides_only_its_own_games_hang_notice() {
        let sessions = vec![
            ("steam-1".to_owned(), Some("One.exe".to_owned())),
            ("steam-2".to_owned(), Some("Two.exe".to_owned())),
        ];
        assert_eq!(
            preparing_titles(&sessions, &["two.exe".into()]),
            ["steam-2"]
        );
        assert!(preparing_titles(&sessions, &[]).is_empty());
        assert!(preparing_titles(&sessions, &["other.exe".into()]).is_empty());
        assert_eq!(
            preparing_titles(&sessions[..1], &["other.exe".into()]),
            ["steam-1"]
        );
        let preparing = vec!["steam-2".to_owned()];
        assert!(hide_hang_notice(Some("steam-2"), &preparing));
        assert!(!hide_hang_notice(Some("steam-1"), &preparing));
        assert!(hide_hang_notice(None, &preparing));
        assert!(!hide_hang_notice(None, &[]));
    }

    #[test]
    fn welcome_and_capture_hint_show_once() {
        let mut first = FirstRun::default();
        assert!(!first.welcome_due(true));
        first.note_new_disk();
        assert!(!first.welcome_due(false));
        assert!(first.welcome_due(true));
        first.welcome_seen();
        assert!(!first.welcome_due(true));
        first.note_new_disk();
        assert!(
            !first.welcome_due(true),
            "a later new disk doesn't welcome again"
        );
        assert!(first.take_capture_hint());
        assert!(!first.take_capture_hint());
    }
}
