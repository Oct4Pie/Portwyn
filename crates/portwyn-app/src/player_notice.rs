//! What Portwyn tells the player while it works, and where each kind shows.
//! No `AppKit` here; the toolbar and the card on Home only draw the result.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// One message. Its kind, not its text, decides where the player sees it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PlayerNotice {
    /// Nothing to say; ends the progress in the toolbar.
    #[default]
    Quiet,
    /// Work going on now.
    Progress(String),
    /// Worth knowing once.
    Notice(String),
    /// Stays until it is closed or solved.
    Problem(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticePlace {
    Toolbar,
    Card,
}

impl PlayerNotice {
    #[must_use]
    pub fn text(&self) -> &str {
        match self {
            Self::Quiet => "",
            Self::Progress(text) | Self::Notice(text) | Self::Problem(text) => text,
        }
    }

    /// `None` only for [`Self::Quiet`]: every text has a visible place.
    #[must_use]
    pub const fn place(&self) -> Option<NoticePlace> {
        match self {
            Self::Quiet => None,
            Self::Progress(_) => Some(NoticePlace::Toolbar),
            Self::Notice(_) | Self::Problem(_) => Some(NoticePlace::Card),
        }
    }

    /// The card for a notice or problem.
    #[must_use]
    pub fn card(self) -> Option<Card> {
        match self {
            Self::Quiet | Self::Progress(_) => None,
            Self::Notice(text) => Some(Card::new(CardKind::Notice, text)),
            Self::Problem(text) => Some(Card::new(CardKind::Problem, text)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardKind {
    /// Answers what the player just did; may show over a game.
    Hint,
    /// The same, with a button.
    Offer,
    Notice,
    Problem,
}

/// The one button a card can have besides Close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAction {
    TurnOnClipboard,
    ForceQuit,
}

impl CardAction {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::TurnOnClipboard => "Turn On Clipboard",
            Self::ForceQuit => "Force Quit…",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    pub kind: CardKind,
    pub text: String,
    pub action: Option<CardAction>,
}

impl Card {
    #[must_use]
    pub fn new(kind: CardKind, text: impl Into<String>) -> Self {
        Self {
            kind,
            text: text.into(),
            action: None,
        }
    }

    #[must_use]
    pub fn with_action(mut self, action: CardAction) -> Self {
        self.action = Some(action);
        self
    }

    /// Time on screen; `None` until closed or solved.
    fn shown_for(&self) -> Option<Duration> {
        let lines = u64::try_from(self.text.lines().count()).unwrap_or(1).max(1);
        match self.kind {
            CardKind::Hint => Some(Duration::from_secs(4)),
            // Long enough to finish typing a password elsewhere.
            CardKind::Offer => Some(Duration::from_secs(20)),
            CardKind::Notice => Some(Duration::from_secs(12 + 4 * (lines - 1))),
            CardKind::Problem => None,
        }
    }

    fn over_game(&self) -> bool {
        matches!(self.kind, CardKind::Hint | CardKind::Offer)
    }
}

/// Whether Home can show a card now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardSpace {
    Free,
    /// A full-screen game is in front.
    Game,
    /// Home is hidden, covered, small or busy with a question.
    Away,
}

struct Entry {
    card: Card,
    seen: Duration,
    standing: bool,
}

/// Cards wait in line; one shows at a time, and only its time in view counts.
#[derive(Default)]
pub struct CardQueue {
    entries: VecDeque<Entry>,
    /// Standing texts already queued, so closing one doesn't bring it back.
    told: Vec<String>,
    current: Option<(String, Instant)>,
}

impl CardQueue {
    pub fn push(&mut self, card: Card) {
        self.add(card, false);
    }

    fn add(&mut self, card: Card, standing: bool) {
        if self
            .entries
            .iter()
            .any(|entry| entry.card.text == card.text)
        {
            return;
        }
        let front = card.over_game();
        let entry = Entry {
            card,
            seen: Duration::ZERO,
            standing,
        };
        if front {
            self.entries.push_front(entry);
        } else {
            self.entries.push_back(entry);
        }
    }

    /// Follow the messages that are true right now. Each shows once; one that
    /// is no longer true leaves.
    pub fn follow(&mut self, standing: Vec<Card>) {
        self.told
            .retain(|text| standing.iter().any(|card| &card.text == text));
        self.entries
            .retain(|entry| !entry.standing || standing.iter().any(|c| c.text == entry.card.text));
        for card in standing {
            if !self.told.contains(&card.text) {
                self.told.push(card.text.clone());
                self.add(card, true);
            }
        }
    }

    pub fn close(&mut self, text: &str) {
        self.entries.retain(|entry| entry.card.text != text);
    }

    /// Another window shows this standing text already.
    pub fn seen_elsewhere(&mut self, text: &str) {
        self.close(text);
        if !self.told.iter().any(|told| told == text) {
            self.told.push(text.to_owned());
        }
    }

    pub fn end_action(&mut self, action: CardAction) {
        self.entries
            .retain(|entry| entry.card.action != Some(action));
    }

    /// The card to show now.
    pub fn poll(&mut self, now: Instant, space: CardSpace) -> Option<Card> {
        if let Some((text, last)) = self.current.take()
            && let Some(entry) = self.entries.iter_mut().find(|e| e.card.text == text)
        {
            entry.seen += now.saturating_duration_since(last);
        }
        self.entries.retain(|entry| {
            entry
                .card
                .shown_for()
                .is_none_or(|limit| entry.seen < limit)
        });
        let card = self
            .entries
            .iter()
            .map(|entry| &entry.card)
            .find(|card| match space {
                CardSpace::Free => true,
                CardSpace::Game => card.over_game(),
                CardSpace::Away => false,
            })?
            .clone();
        self.current = Some((card.text.clone(), now));
        Some(card)
    }
}

/// The toolbar's status text, most urgent first.
#[must_use]
pub fn toolbar_status<'a>(
    fallback: Option<&'a str>,
    preparing: Option<&'a str>,
    disk: Option<&'a str>,
    notice: &'a PlayerNotice,
) -> &'a str {
    let progress = matches!(notice.place(), Some(NoticePlace::Toolbar)).then(|| notice.text());
    fallback.or(preparing).or(disk).or(progress).unwrap_or("")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn all(text: &str) -> [PlayerNotice; 4] {
        [
            PlayerNotice::Quiet,
            PlayerNotice::Progress(text.into()),
            PlayerNotice::Notice(text.into()),
            PlayerNotice::Problem(text.into()),
        ]
    }

    #[test]
    fn every_text_reaches_the_toolbar_or_a_card() {
        for text in ["No windows are open.", "Shutting Down…"] {
            for notice in all(text) {
                let toolbar = toolbar_status(None, None, None, &notice) == text;
                let mut queue = CardQueue::default();
                if let Some(card) = notice.clone().card() {
                    queue.push(card);
                }
                let card = queue
                    .poll(Instant::now(), CardSpace::Free)
                    .is_some_and(|card| card.text == text);
                let said = !notice.text().is_empty();
                assert_eq!(
                    usize::from(toolbar) + usize::from(card),
                    usize::from(said),
                    "{notice:?}"
                );
            }
        }
    }

    /// The window hides its title, so `AppKit` never draws its subtitle.
    #[test]
    fn no_window_message_goes_to_a_subtitle() {
        let sources = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for file in std::fs::read_dir(sources).unwrap() {
            let path = file.unwrap().path();
            if path.extension().is_none_or(|kind| kind != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            for (line, code) in text.lines().enumerate() {
                assert!(
                    !code.contains(concat!("window.set", "Subtitle"))
                        && !code.trim_start().starts_with(concat!(".set", "Subtitle")),
                    "{}:{} sends a message to a line that isn't drawn",
                    path.display(),
                    line + 1
                );
            }
        }
    }

    #[test]
    fn notices_leave_after_their_time_in_view_and_problems_stay() {
        let start = Instant::now();
        let mut queue = CardQueue::default();
        queue.push(Card::new(CardKind::Notice, "one"));
        queue.push(Card::new(CardKind::Notice, "one"));
        queue.push(Card::new(CardKind::Problem, "two"));
        let shown = |queue: &mut CardQueue, at: u32, space| {
            queue.poll(start + SECOND * at, space).map(|card| card.text)
        };
        assert_eq!(
            shown(&mut queue, 0, CardSpace::Free).as_deref(),
            Some("one")
        );
        assert_eq!(
            shown(&mut queue, 11, CardSpace::Free).as_deref(),
            Some("one")
        );
        // Hidden time doesn't count.
        assert_eq!(shown(&mut queue, 11, CardSpace::Away), None);
        assert_eq!(shown(&mut queue, 500, CardSpace::Game), None);
        assert_eq!(
            shown(&mut queue, 500, CardSpace::Free).as_deref(),
            Some("one")
        );
        assert_eq!(
            shown(&mut queue, 501, CardSpace::Free).as_deref(),
            Some("two")
        );
        assert_eq!(
            shown(&mut queue, 9000, CardSpace::Free).as_deref(),
            Some("two")
        );
        queue.close("two");
        assert_eq!(shown(&mut queue, 9001, CardSpace::Free), None);
    }

    #[test]
    fn a_standing_problem_shows_once_and_leaves_when_solved() {
        let now = Instant::now();
        let card = || Card::new(CardKind::Problem, "stuck").with_action(CardAction::ForceQuit);
        let mut queue = CardQueue::default();
        queue.follow(vec![card()]);
        queue.follow(vec![card()]);
        assert_eq!(queue.poll(now, CardSpace::Free), Some(card()));
        queue.close("stuck");
        queue.follow(vec![card()]);
        assert_eq!(queue.poll(now, CardSpace::Free), None);
        queue.follow(vec![]);
        queue.follow(vec![card()]);
        assert_eq!(queue.poll(now, CardSpace::Free), Some(card()));
        queue.follow(vec![]);
        assert_eq!(queue.poll(now, CardSpace::Free), None);
        queue.seen_elsewhere("stuck");
        queue.follow(vec![card()]);
        assert_eq!(queue.poll(now, CardSpace::Free), None);
        queue.push(card());
        queue.end_action(CardAction::ForceQuit);
        assert_eq!(queue.poll(now, CardSpace::Free), None);
    }

    #[test]
    fn a_hint_goes_first_and_is_the_only_card_over_a_game() {
        let now = Instant::now();
        let mut queue = CardQueue::default();
        queue.push(Card::new(CardKind::Problem, "problem"));
        assert_eq!(queue.poll(now, CardSpace::Game), None);
        queue.push(Card::new(CardKind::Hint, "hint"));
        for space in [CardSpace::Game, CardSpace::Free] {
            assert_eq!(queue.poll(now, space).unwrap().text, "hint");
        }
        let later = queue.poll(now + SECOND * 4, CardSpace::Free).unwrap();
        assert_eq!(later.text, "problem");
    }

    #[test]
    fn the_toolbar_keeps_its_order() {
        let work = PlayerNotice::Progress("Starting your desktop…".into());
        assert_eq!(
            toolbar_status(None, None, None, &work),
            "Starting your desktop…"
        );
        assert_eq!(toolbar_status(None, None, Some("disk"), &work), "disk");
        assert_eq!(
            toolbar_status(None, Some("shaders"), Some("disk"), &work),
            "shaders"
        );
        assert_eq!(
            toolbar_status(Some("graphics"), Some("shaders"), None, &work),
            "graphics"
        );
        assert_eq!(toolbar_status(None, None, None, &PlayerNotice::Quiet), "");
    }
}
