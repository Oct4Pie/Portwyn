//! Single native window picker across `AppKit`'s nested modal event loop.
//! A selection is an ID from the shown snapshot, not an index into a later report.

use portwyn_protocol::GuestWindow;

struct Open<W> {
    window: W,
    ids: Vec<String>,
    invalidated: bool,
}

pub(super) struct Picker<W> {
    active: Option<Open<W>>,
}

impl<W> Default for Picker<W> {
    fn default() -> Self {
        Self { active: None }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Cancelled,
    Stale,
    Activate(String),
}

impl<W> Picker<W> {
    pub(super) fn can_open(&self, modal_blocked: bool, running: bool) -> bool {
        self.active.is_none() && !modal_blocked && running
    }

    pub(super) fn begin(
        &mut self,
        window: W,
        shown: &[GuestWindow],
        modal_blocked: bool,
        running: bool,
    ) -> bool {
        if !self.can_open(modal_blocked, running) || shown.is_empty() {
            return false;
        }
        self.active = Some(Open {
            window,
            ids: shown.iter().map(|window| window.id.clone()).collect(),
            invalidated: false,
        });
        true
    }

    /// None is a stopped VM or an unavailable/stale compositor report.
    /// Keep ownership until runModal returns, even if cancellation is pending
    /// beneath a different alert. A later report cannot revive a canceled picker.
    pub(super) fn invalidate_if_unusable(&mut self, live: Option<&[GuestWindow]>) -> Option<&W> {
        let active = self.active.as_mut()?;
        active.invalidated |= !live
            .is_some_and(|windows| windows.iter().any(|window| active.ids.contains(&window.id)));
        active.invalidated.then_some(&active.window)
    }

    /// Takes the active picker on *every* modal return, including cancel/abort.
    pub(super) fn finish(
        &mut self,
        selected: Option<usize>,
        live: Option<&[GuestWindow]>,
    ) -> Outcome {
        let Some(active) = self.active.take() else {
            return Outcome::Cancelled;
        };
        let Some(index) = selected else {
            return Outcome::Cancelled;
        };
        if active.invalidated {
            return Outcome::Stale;
        }
        let Some(id) = active.ids.get(index) else {
            return Outcome::Stale;
        };
        if live.is_some_and(|windows| windows.iter().any(|window| window.id == *id)) {
            Outcome::Activate(id.clone())
        } else {
            Outcome::Stale
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: &str) -> GuestWindow {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": id, "app_id": "app",
            "active": false, "can_terminate": false
        }))
        .expect("window report fixture")
    }

    #[test]
    fn modal_repeat_and_other_modal_are_blocked_until_cancel_returns() {
        let shown = [window("one")];
        let mut picker = Picker::default();
        assert!(!picker.begin(11, &shown, true, true));
        assert!(!picker.begin(11, &shown, false, false));
        assert!(!picker.begin(11, &[], false, true));
        assert!(picker.begin(11, &shown, false, true));
        assert!(!picker.begin(22, &shown, false, true));
        assert_eq!(picker.finish(None, Some(&shown)), Outcome::Cancelled);
        assert!(picker.begin(22, &shown, false, true));
        assert_eq!(
            picker.finish(Some(0), Some(&shown)),
            Outcome::Activate("one".into())
        );
    }

    #[test]
    fn vm_stop_or_disconnected_report_invalidates_without_resurrecting() {
        let shown = [window("one")];
        let mut picker = Picker::default();
        assert!(picker.begin(11, &shown, false, true));
        assert_eq!(picker.invalidate_if_unusable(None), Some(&11));
        assert_eq!(picker.invalidate_if_unusable(Some(&shown)), Some(&11));
        assert!(!picker.can_open(false, true));
        assert_eq!(picker.finish(Some(0), Some(&shown)), Outcome::Stale);
        assert!(picker.can_open(false, true));
    }

    #[test]
    fn shifted_rows_and_closed_windows_cannot_activate_replacement() {
        let shown = [window("one"), window("two")];
        let live = [window("three"), window("two")];
        let mut picker = Picker::default();
        assert!(picker.begin(11, &shown, false, true));
        assert!(picker.invalidate_if_unusable(Some(&live)).is_none());
        assert_eq!(picker.finish(Some(0), Some(&live)), Outcome::Stale);
        assert!(picker.begin(12, &shown, false, true));
        let reordered = [window("two"), window("one")];
        assert_eq!(
            picker.finish(Some(0), Some(&reordered)),
            Outcome::Activate("one".into())
        );
        assert!(picker.begin(13, &shown, false, true));
        assert_eq!(picker.invalidate_if_unusable(Some(&[])), Some(&13));
        assert_eq!(picker.finish(None, None), Outcome::Cancelled);
        assert!(picker.can_open(false, true));
    }

    #[test]
    fn stale_report_at_modal_return_is_rejected_even_before_timer_poll() {
        let shown = [window("one")];
        let mut picker = Picker::default();
        assert!(picker.begin(11, &shown, false, true));
        assert_eq!(picker.finish(Some(0), None), Outcome::Stale);
        assert!(picker.begin(12, &shown, false, true));
        assert_eq!(picker.finish(Some(8), Some(&shown)), Outcome::Stale);
        assert!(picker.can_open(false, true));
    }
}
