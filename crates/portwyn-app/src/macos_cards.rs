//! What Portwyn says on Home's card, when the card may show, and the alert
//! for a refused quit. `portwyn_app::player_notice` keeps the line of cards.
use super::{AppDelegate, DefinedClass, Instant, sel};
use crate::home_card::{HomeCard, announce};
use objc2::{MainThreadOnly, Message, runtime::Sel};
use objc2_app_kit::NSWindowOcclusionState;
use objc2_foundation::NSRunLoop;
use portwyn_app::player_notice::{
    Card, CardAction, CardKind, CardQueue, CardSpace, NoticePlace, PlayerNotice,
};
use std::{cell::RefCell, time::Duration};

const FADE: Duration = Duration::from_secs(1);

#[derive(Default)]
struct State {
    queue: CardQueue,
    shown: Option<(Card, HomeCard)>,
    leaving: Option<(HomeCard, Instant)>,
    /// Portwyn can't read its own status; true until it can.
    status: Option<String>,
    /// The window whose "hasn't closed" went to a Mac notification.
    hung_window: Option<String>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn selector(action: CardAction) -> Sel {
    match action {
        CardAction::TurnOnClipboard => sel!(turnOnClipboard:),
        CardAction::ForceQuit => sel!(guestCloseWindow:),
    }
}

impl AppDelegate {
    /// Put a notice or problem in line for Home's card. Progress goes to the
    /// toolbar instead; see `refresh`.
    pub(super) fn show_notice(&self, notice: PlayerNotice) {
        debug_assert_ne!(notice.place(), Some(NoticePlace::Toolbar));
        if let Some(card) = notice.card() {
            self.show_card(card);
        }
    }

    pub(super) fn show_card(&self, card: Card) {
        STATE.with_borrow_mut(|state| state.queue.push(card));
        self.draw_card();
    }

    /// The Library already shows this text.
    pub(super) fn card_seen_elsewhere(text: &str) {
        STATE.with_borrow_mut(|state| state.queue.seen_elsewhere(text));
    }

    pub(super) fn set_status_problem(problem: Option<String>) {
        STATE.with_borrow_mut(|state| state.status = problem);
    }

    /// Called from the lifecycle timer.
    pub(super) fn poll_cards(&self) {
        let mut standing = self.ivars().controller.borrow().standing_cards();
        STATE.with_borrow_mut(|state| {
            if let Some(status) = &state.status {
                standing.push(Card::new(CardKind::Problem, status));
            }
            state.queue.follow(standing);
        });
        self.notify_hung_window();
        self.draw_card();
    }

    /// The card's close button.
    pub(super) fn close_home_card(&self) {
        let text =
            STATE.with_borrow(|state| state.shown.as_ref().map(|(card, _)| card.text.clone()));
        if let Some(text) = text {
            STATE.with_borrow_mut(|state| state.queue.close(&text));
            self.draw_card();
        }
    }

    /// Take down `action`'s card once the player used it.
    pub(super) fn end_card_action(&self, action: CardAction) {
        STATE.with_borrow_mut(|state| state.queue.end_action(action));
        self.draw_card();
    }

    pub(super) fn layout_card(&self) {
        let Some(content) = self
            .ivars()
            .home_views
            .get()
            .and_then(|home| home.window.contentView())
        else {
            return;
        };
        let shown = STATE.with_borrow(|state| state.shown.as_ref().map(|(_, view)| view.clone()));
        if let Some(view) = shown {
            view.layout(content.bounds());
        }
    }

    fn card_space(&self) -> CardSpace {
        let Some(home) = self.ivars().home_views.get() else {
            return CardSpace::Away;
        };
        let window = &home.window;
        if !window.isVisible()
            || window.isMiniaturized()
            || !window
                .occlusionState()
                .contains(NSWindowOcclusionState::Visible)
            || window.attachedSheet().is_some()
            || home.pip.active()
            || !home.setup.view.isHidden()
        {
            return CardSpace::Away;
        }
        let controller = self.ivars().controller.borrow();
        if controller.game_in_front() && controller.fullscreen_window_in_front() {
            CardSpace::Game
        } else {
            CardSpace::Free
        }
    }

    fn draw_card(&self) {
        let now = Instant::now();
        let space = self.card_space();
        // AppKit can lay Home out again from in here, so no borrow is held
        // while a view changes.
        let (old, card) = STATE.with_borrow_mut(|state| {
            let gone = state.leaving.take_if(|(_, since)| now >= *since + FADE);
            let card = state.queue.poll(now, space);
            if state.shown.as_ref().map(|(card, _)| card) == card.as_ref() {
                return ((gone, None), None);
            }
            ((gone, state.shown.take()), card)
        });
        let (gone, replaced) = old;
        if let Some((view, _)) = gone {
            view.view.removeFromSuperview();
        }
        if let Some((_, view)) = replaced {
            if card.is_some() || space == CardSpace::Away {
                view.view.removeFromSuperview();
            } else {
                view.fade();
                let left = STATE.with_borrow_mut(|state| state.leaving.replace((view, now)));
                if let Some((view, _)) = left {
                    view.view.removeFromSuperview();
                }
            }
        }
        let (Some(card), Some(home)) = (card, self.ivars().home_views.get()) else {
            return;
        };
        let Some(content) = home.window.contentView() else {
            return;
        };
        let action = card.action.map(|action| (action.title(), selector(action)));
        let view = HomeCard::new(self.mtm(), &card.text, action, self, sel!(closeHomeCard:));
        view.layout(content.bounds());
        content.addSubview(&view.view);
        announce(&home.window, &card.text);
        let faded = STATE.with_borrow_mut(|state| {
            state.shown = Some((card, view));
            state.leaving.take()
        });
        if let Some((view, _)) = faded {
            view.view.removeFromSuperview();
        }
    }

    /// Home's card can't be seen from a popped-out window, in Always on Mac
    /// or over a full-screen game, so say it in a Mac notification.
    fn notify_hung_window(&self) {
        let hung = {
            let controller = self.ivars().controller.borrow();
            controller.window_terminate_available().map(|id| {
                let title = controller
                    .guest_windows()
                    .and_then(|report| report.windows.iter().find(|window| window.id == id))
                    .map(|window| {
                        use portwyn_app::guest_text::{WINDOW_TITLE, guest_text};
                        guest_text(&window.title, WINDOW_TITLE)
                    })
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| "The app".into());
                (id.to_owned(), title)
            })
        };
        let Some((id, title)) = hung else {
            STATE.with_borrow_mut(|state| state.hung_window = None);
            return;
        };
        if self.card_space() == CardSpace::Free
            || STATE.with_borrow_mut(|state| state.hung_window.replace(id.clone()))
                == Some(id.clone())
        {
            return;
        }
        let on_mac = self.ivars().home_views.get().is_some_and(|home| {
            home.presentation
                .pop_windows()
                .iter()
                .any(|window| window.id == id && window.popped)
        });
        portwyn_app::mac_notifications::post(
            self.mtm(),
            "portwyn-app-not-closed",
            &format!("{title} hasn’t closed"),
            if on_mac {
                "Close its window again to force it to quit."
            } else {
                "Choose Force Quit… in Portwyn’s toolbar."
            },
        );
    }

    /// A second close of a window that didn't close asks to force it to quit.
    /// Outside the display timer, which an alert would hold up.
    pub(super) fn ask_force_quit_soon(&self) {
        let delegate = self.retain();
        let ask = block2::RcBlock::new(move || {
            // Without it, the action would close the front window instead.
            let hung = delegate
                .ivars()
                .controller
                .borrow()
                .window_terminate_available()
                .is_some();
            if hung {
                delegate.activate();
                // SAFETY: this retained delegate implements guestCloseWindow:.
                unsafe {
                    let _: () = objc2::msg_send![&*delegate, guestCloseWindow: &*delegate];
                }
            }
        });
        // SAFETY: the main run loop runs the block on this same thread.
        unsafe { NSRunLoop::mainRunLoop().performBlock(&ask) };
    }

    /// Why Portwyn can't quit now. `AppKit` needs its answer first, so the
    /// alert opens right after.
    pub(super) fn explain_refused_quit(&self, why: impl Into<String>) {
        let why = why.into();
        let delegate = self.retain();
        let show = block2::RcBlock::new(move || {
            let alert = delegate.game_alert("Portwyn Can’t Quit Yet", &why, &["OK"]);
            alert.runModal();
        });
        // SAFETY: the main run loop runs the block on this same thread.
        unsafe { NSRunLoop::mainRunLoop().performBlock(&show) };
    }
}
