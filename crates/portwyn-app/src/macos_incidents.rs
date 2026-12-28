//! Short player notices for problems detected during play, and the startup
//! scan for Portwyn's own crashes. Recording and sending happen in the library
//! (`incidents`, `crash_reports`); this only shows them.
use super::{AppDelegate, DefinedClass, Duration, Instant, LibrarySnapshot, NSString, Retained};
use objc2::{MainThreadOnly, Message};
use objc2_app_kit::{NSModalResponseCancel, NSWindow};
use portwyn_app::incidents::{IncidentClass, IncidentDetail, IncidentEvent};
use std::cell::RefCell;

struct HangSheet {
    incident_id: String,
    window_id: String,
    sheet: Retained<NSWindow>,
}

/// "Graphics stopped working", open while its game is.
struct GameSheet {
    event: IncidentEvent,
    sheet: Retained<NSWindow>,
    closed_since: Option<Instant>,
}

#[derive(Default)]
struct NoticeState {
    next_scan: Option<Instant>,
    waiting: Option<(IncidentEvent, Instant)>,
    read_panic_markers: bool,
    hang: Option<HangSheet>,
    graphics: Option<GameSheet>,
    quitting_game: Option<(String, Instant)>,
}

thread_local! {
    static STATE: RefCell<NoticeState> = RefCell::new(NoticeState::default());
}

fn close_hang_sheet(window_id: &str, active_hang_window: Option<&str>) -> bool {
    active_hang_window != Some(window_id)
}

/// A game can be without a window for a moment while it recovers.
const GAME_CLOSED_AFTER: Duration = Duration::from_secs(3);

fn game_closed(running: bool, closed_since: &mut Option<Instant>, now: Instant) -> bool {
    if running {
        *closed_since = None;
        return false;
    }
    now.saturating_duration_since(*closed_since.get_or_insert(now)) >= GAME_CLOSED_AFTER
}

/// `can_quit`: the problem belongs to a game window Portwyn can close.
fn incident_buttons(
    class: IncidentClass,
    another: bool,
    can_quit: bool,
) -> &'static [&'static str] {
    match class {
        IncidentClass::Hang => &["Keep Waiting", "Quit Game", "Report a Problem…"],
        IncidentClass::RendererFailure if another => {
            &["Try Another Setting", "Not Now", "Report a Problem…"]
        }
        IncidentClass::RendererFailure if can_quit => {
            &["Quit Game", "Not Now", "Report a Problem…"]
        }
        _ => &["OK", "Report a Problem…"],
    }
}

// A driver can report a lost device without identifying its worker. That
// is a real error, but does not tell us whether the player's game stopped.
fn unscoped_device_loss(event: &IncidentEvent) -> bool {
    event.class == IncidentClass::RendererFailure
        && event.detail == IncidentDetail::DeviceLost
        && event.seconds_into_session.is_none()
        && event.game().is_none()
}

/// Keep unscoped graphics notices conditional even when no live game is known.
fn incident_body_after_running_check(
    event: &IncidentEvent,
    running: bool,
    body: &'static str,
) -> &'static str {
    if event.class == IncidentClass::RendererFailure && !running && !unscoped_device_loss(event) {
        "If this keeps happening, choose Report a Problem…"
    } else {
        body
    }
}

/// Title and body for a problem worth telling the player about.
fn notice(name: &str, event: &IncidentEvent) -> Option<(String, &'static str)> {
    Some(match (event.class, event.detail) {
        (IncidentClass::Hang, _) => (
            format!("{name} stopped responding."),
            "It hasn’t drawn or responded for a while. You can wait or quit it.",
        ),
        (IncidentClass::RendererFailure, _) if unscoped_device_loss(event) => (
            "Portwyn reported a graphics error.".into(),
            "If your game is running normally, you can keep playing. If it stopped responding, quit and reopen it.",
        ),
        (IncidentClass::RendererFailure, _) => (
            if name == "The game" || name.is_empty() {
                "Graphics stopped working.".into()
            } else {
                format!("Graphics stopped working in {name}.")
            },
            "Quit the game and play again. If this keeps happening, choose Report a Problem…",
        ),
        (IncidentClass::OutOfMemory, IncidentDetail::HostMemory)
            if event.seconds_into_session.is_some() =>
        {
            (
                format!("{name} reached the graphics memory limit."),
                "Try a lower resolution or lower texture quality in the game.",
            )
        }
        (IncidentClass::OutOfMemory, _) if event.game().is_some() => (
            format!("{name} ran out of memory."),
            "Quit other apps, then play again.",
        ),
        (IncidentClass::AppCrash, IncidentDetail::Portwyn | IncidentDetail::PortwynPanic) => (
            "Portwyn quit unexpectedly last time.".into(),
            "If this keeps happening, please report it.",
        ),
        (IncidentClass::AppCrash, IncidentDetail::Renderer) => (
            "Portwyn’s graphics stopped unexpectedly.".into(),
            "If a game stopped responding, quit it and play again. If this keeps happening, please report it.",
        ),
        (IncidentClass::AppCrash, IncidentDetail::Vmm) => (
            "Portwyn’s Linux system stopped unexpectedly.".into(),
            "Start it again from the Portwyn window. If this keeps happening, please report it.",
        ),
        _ => return None,
    })
}

impl AppDelegate {
    fn poll_incident_actions(&self, now: Instant) {
        let recovered = STATE.with_borrow_mut(|state| {
            let hang = state.hang.as_ref()?;
            // A launch question may be open on top of it.
            (hang.sheet.attachedSheet().is_none()
                && close_hang_sheet(
                    &hang.window_id,
                    self.ivars()
                        .controller
                        .borrow()
                        .active_hang_window(&hang.incident_id),
                ))
            .then(|| state.hang.take())
            .flatten()
        });
        if let Some(hang) = recovered
            && let Some(parent) = hang.sheet.sheetParent()
        {
            parent.endSheet_returnCode(&hang.sheet, NSModalResponseCancel);
        }
        let closed = STATE.with_borrow_mut(|state| {
            let graphics = state.graphics.as_mut()?;
            let running = self
                .ivars()
                .controller
                .borrow()
                .incident_game_running(&graphics.event);
            (game_closed(running, &mut graphics.closed_since, now)
                && graphics.sheet.attachedSheet().is_none())
            .then(|| state.graphics.take())
            .flatten()
        });
        if let Some(graphics) = closed
            && let Some(parent) = graphics.sheet.sheetParent()
        {
            parent.endSheet_returnCode(&graphics.sheet, NSModalResponseCancel);
        }
        let request = STATE.with_borrow_mut(|state| {
            let (id, until) = state.quitting_game.as_ref()?;
            let controller = self.ivars().controller.borrow();
            if now >= *until
                || !controller.owns_process()
                || controller
                    .guest_windows()
                    .is_some_and(|report| !report.windows.iter().any(|window| window.id == *id))
            {
                state.quitting_game = None;
            } else if controller.window_terminate_available() == Some(id.as_str()) {
                return state
                    .quitting_game
                    .take()
                    .map(|(id, _)| portwyn_protocol::WindowRequest::Terminate { id });
            }
            None
        });
        if let Some(request) = request {
            self.send_window_request(&request);
        }
    }

    fn quit_incident_game(&self, id: String) {
        if self
            .ivars()
            .controller
            .borrow()
            .window_terminate_available()
            == Some(id.as_str())
        {
            self.send_window_request(&portwyn_protocol::WindowRequest::Terminate { id });
        } else if self
            .send_window_request(&portwyn_protocol::WindowRequest::Close { id: id.clone() })
        {
            // Reuse the Close Window timeout and the guest's process identity
            // check if a game can't handle a normal close.
            STATE.with_borrow_mut(|state| {
                state.quitting_game = Some((id, Instant::now() + Duration::from_secs(15)));
            });
        }
    }

    fn incident_name(&self, event: &IncidentEvent) -> String {
        let Some(title_id) = event.game().map(|title| title.title_id()) else {
            return "The game".into();
        };
        match self.library_snapshot() {
            Ok(LibrarySnapshot::Reported(report)) => report
                .titles
                .into_iter()
                .find(|t| t.title_id == title_id)
                .map_or_else(|| "The game".into(), |t| t.display_name),
            _ => "The game".into(),
        }
    }

    /// Called from the recovery timer. Scans for Portwyn crash reports every
    /// 30 s, and shows at most one notice at a time on Home.
    pub(super) fn poll_incidents(&self) {
        let now = Instant::now();
        self.poll_incident_actions(now);
        let scan = STATE.with_borrow(|s| s.next_scan.is_none_or(|at| now >= at));
        let mut fresh = self.ivars().controller.borrow_mut().take_new_incidents();
        if scan {
            STATE.with_borrow_mut(|s| s.next_scan = Some(now + Duration::from_secs(30)));
            let store =
                portwyn_app::telemetry_store::TelemetryStore::open(self.ivars().disks.data_root());
            if let Ok(store) = store {
                let unix = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let first =
                    STATE.with_borrow_mut(|s| !std::mem::replace(&mut s.read_panic_markers, true));
                if first {
                    match portwyn_app::crash_reports::report_panics(&store, unix) {
                        Ok(found) => fresh.extend(found),
                        Err(error) => eprintln!("Crash markers: {error:#}"),
                    }
                }
                match portwyn_app::crash_reports::scan(&store, unix) {
                    Ok(found) => fresh.extend(found),
                    Err(error) => eprintln!("Crash reports: {error:#}"),
                }
                if !fresh.is_empty() {
                    self.ivars().controller.borrow().wake_telemetry_upload();
                }
            }
        }
        // Newest wins: a burst of problems shows one notice.
        if let Some(event) = fresh.into_iter().rev().find(|e| notice("", e).is_some()) {
            STATE.with_borrow_mut(|s| s.waiting = Some((event, now)));
        }
        let home = self.create_home_window(self.mtm());
        if home.window.attachedSheet().is_some() || self.ivars().crash_sheet.borrow().is_some() {
            return;
        }
        let Some((event, detected)) = STATE.with_borrow_mut(|s| s.waiting.take()) else {
            return;
        };
        // A renderer failure that ends the session gets Home's own failure
        // screen a few seconds later; only an unended one needs a notice.
        if event.class == IncidentClass::RendererFailure {
            if now < detected + Duration::from_secs(5) {
                STATE.with_borrow_mut(|s| {
                    s.waiting.get_or_insert((event, detected));
                });
                return;
            }
            let controller = self.ivars().controller.borrow();
            // A game that already exited has its own crash sheet with
            // Play Again. Never offer to quit the replacement process.
            if matches!(
                controller.lifecycle(),
                portwyn_core::VmLifecycleState::Failed { .. }
            ) || (event.seconds_into_session.is_some()
                && controller.renderer_failure_window(&event).is_none())
            {
                return;
            }
        }
        self.present_incident(&home.window, event);
    }

    fn present_incident(&self, home: &NSWindow, event: IncidentEvent) {
        let title_id = event.game().map(|title| title.title_id());
        // A first launch can show no frames for minutes while it prepares
        // graphics; Home already says so.
        let hang_window = if event.class == IncidentClass::Hang {
            let controller = self.ivars().controller.borrow();
            let Some(id) = controller.active_hang_window(&event.incident_id) else {
                return;
            };
            if portwyn_app::first_hour::hide_hang_notice(
                title_id.as_deref(),
                &controller.preparing_titles(),
            ) {
                return;
            }
            Some(id.to_owned())
        } else {
            None
        };
        let name = self.incident_name(&event);
        let Some((title, mut body)) = notice(&name, &event) else {
            return;
        };
        let another = (event.class == IncidentClass::RendererFailure)
            .then_some(title_id)
            .flatten()
            .filter(|title| self.another_setting(title).is_some());
        if another.is_some() {
            body = "Try another graphics setting, or quit the game and play again.";
        }
        let (running, can_quit) = {
            let controller = self.ivars().controller.borrow();
            (
                controller.incident_game_running(&event),
                controller.renderer_failure_window(&event).is_some(),
            )
        };
        body = incident_body_after_running_check(&event, running, body);
        let buttons = incident_buttons(event.class, another.is_some(), can_quit);
        let alert = self.game_alert(&title, body, buttons);
        if event.class == IncidentClass::RendererFailure && running {
            STATE.with_borrow_mut(|state| {
                state.graphics = Some(GameSheet {
                    event: event.clone(),
                    sheet: alert.window(),
                    closed_since: None,
                });
            });
        }
        if buttons.contains(&"Not Now") {
            alert
                .buttons()
                .objectAtIndex(1)
                .setKeyEquivalent(&NSString::from_str("\u{1b}"));
        }
        if let Some(window_id) = &hang_window {
            STATE.with_borrow_mut(|state| {
                state.hang = Some(HangSheet {
                    incident_id: event.incident_id.clone(),
                    window_id: window_id.clone(),
                    sheet: alert.window(),
                });
            });
        }
        let delegate: Retained<Self> = self.retain();
        let completion = block2::RcBlock::new(move |response: isize| {
            STATE.with_borrow_mut(|state| {
                state.hang = None;
                state.graphics = None;
            });
            let pressed = usize::try_from(response - 1000)
                .ok()
                .and_then(|index| buttons.get(index));
            match pressed.copied() {
                Some("Quit Game") => {
                    let id = hang_window.clone().or_else(|| {
                        delegate
                            .ivars()
                            .controller
                            .borrow()
                            .renderer_failure_window(&event)
                            .map(str::to_owned)
                    });
                    if let Some(id) = id {
                        delegate.quit_incident_game(id);
                    }
                }
                Some("Try Another Setting") => {
                    if let Some(title) = &another {
                        delegate.try_another_setting(title, &name);
                    }
                }
                Some("Report a Problem…") => {
                    if let Err(error) = delegate.present_problem_report(false) {
                        delegate.telemetry_error("Couldn’t Create Report", &error);
                    }
                }
                _ => {}
            }
        });
        alert.beginSheetModalForWindow_completionHandler(home, Some(&completion));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hang_sheet_closes_on_recovery_or_when_its_window_is_gone() {
        assert!(!close_hang_sheet("game", Some("game")));
        assert!(close_hang_sheet("game", None));
        assert!(close_hang_sheet("game", Some("other game")));
    }

    #[test]
    fn incident_buttons_put_the_resolving_action_first() {
        assert_eq!(
            incident_buttons(IncidentClass::Hang, false, false),
            ["Keep Waiting", "Quit Game", "Report a Problem…"]
        );
        assert_eq!(
            incident_buttons(IncidentClass::RendererFailure, true, true),
            ["Try Another Setting", "Not Now", "Report a Problem…"]
        );
        assert_eq!(
            incident_buttons(IncidentClass::RendererFailure, false, true),
            ["Quit Game", "Not Now", "Report a Problem…"]
        );
        assert_eq!(
            incident_buttons(IncidentClass::OutOfMemory, false, false),
            ["OK", "Report a Problem…"]
        );
        // No game to quit.
        assert_eq!(
            incident_buttons(IncidentClass::RendererFailure, false, false),
            ["OK", "Report a Problem…"]
        );
    }

    #[test]
    fn the_graphics_message_closes_once_its_game_stays_closed() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut since = None;
        assert!(!game_closed(true, &mut since, at(0)));
        assert!(!game_closed(false, &mut since, at(1_000)));
        // Its window came back.
        assert!(!game_closed(true, &mut since, at(3_500)));
        assert!(!game_closed(false, &mut since, at(4_000)));
        assert!(!game_closed(false, &mut since, at(6_999)));
        assert!(game_closed(false, &mut since, at(7_000)));
    }
    #[test]
    fn notices_are_short_and_only_for_problems_a_player_can_act_on() {
        let event = |class, detail, game: Option<u32>| {
            IncidentEvent::unattributed("t", class, detail, None).with_title(
                game.and_then(portwyn_core::title_key::TitleKey::steam)
                    .as_ref(),
            )
        };
        let lost = event(
            IncidentClass::RendererFailure,
            IncidentDetail::DeviceLost,
            None,
        );
        let (title, body) = notice("The game", &lost).unwrap();
        assert_eq!(title, "Portwyn reported a graphics error.");
        assert!(body.contains("keep playing"));
        assert_eq!(incident_body_after_running_check(&lost, false, body), body);
        assert_eq!(incident_body_after_running_check(&lost, true, body), body);
        assert_eq!(
            incident_buttons(lost.class, false, false),
            &["OK", "Report a Problem…"]
        );
        let named_loss = event(lost.class, lost.detail, Some(230_410));
        let named_body = notice("Skyhaven", &named_loss).unwrap().1;
        assert_eq!(
            incident_body_after_running_check(&named_loss, false, named_body),
            "If this keeps happening, choose Report a Problem…"
        );
        assert_eq!(
            incident_body_after_running_check(&named_loss, true, named_body),
            named_body
        );
        assert_eq!(
            notice("Skyhaven", &named_loss).unwrap().0,
            "Graphics stopped working in Skyhaven."
        );
        // A game session can have no sharable title; that isn't an unknown owner.
        let mut unnamed_session = lost.clone();
        unnamed_session.seconds_into_session = Some(7);
        assert_eq!(
            notice("The game", &unnamed_session).unwrap().0,
            "Graphics stopped working."
        );
        for (class, detail, shown) in [
            (IncidentClass::Hang, IncidentDetail::NoFrames, true),
            (
                IncidentClass::RendererFailure,
                IncidentDetail::DeviceLost,
                true,
            ),
            (IncidentClass::GameCrash, IncidentDetail::ExitStatus, false),
            (
                IncidentClass::GraphicsIncompatibility,
                IncidentDetail::ShaderFallback,
                false,
            ),
            (
                IncidentClass::CompileWorkerCrash,
                IncidentDetail::WorkerFailed,
                false,
            ),
            (IncidentClass::AppCrash, IncidentDetail::Helper, false),
            (IncidentClass::AppCrash, IncidentDetail::PortwynPanic, true),
        ] {
            let found = notice("Skyhaven", &event(class, detail, Some(230_410)));
            assert_eq!(found.is_some(), shown, "{class:?}");
            if let Some((title, body)) = found {
                assert!(title.len() < 60 && body.len() < 160);
            }
        }
    }
}
