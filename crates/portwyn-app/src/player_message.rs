//! Errors whose text is written for the player and shown as it is. Any other
//! error is logged, and the player sees a general message.
use anyhow::Error;

#[derive(Debug)]
struct PlayerMessage(String);

impl std::fmt::Display for PlayerMessage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlayerMessage {}

#[must_use]
pub fn tell(message: impl Into<String>) -> Error {
    Error::new(PlayerMessage(message.into()))
}

/// The player's text in this error, under any added context.
#[must_use]
pub fn player_message(error: &Error) -> Option<&str> {
    error
        .chain()
        .find_map(|cause| cause.downcast_ref::<PlayerMessage>())
        .map(|message| message.0.as_str())
}

/// `error` when it has its own text for the player, otherwise `message`.
#[must_use]
pub fn or_tell(error: Error, message: &str) -> Error {
    if player_message(&error).is_some() {
        error
    } else {
        tell(message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, anyhow, ensure};

    #[test]
    fn only_text_written_for_the_player_is_shown() {
        fn check() -> anyhow::Result<()> {
            ensure!(false, tell("That app is no longer installed."));
            Ok(())
        }
        let error = check().context("Library launch").unwrap_err();
        assert_eq!(
            player_message(&error),
            Some("That app is no longer installed.")
        );
        assert_eq!(player_message(&anyhow!("invalid prompt API")), None);
    }

    #[test]
    fn a_general_message_never_replaces_one_for_the_player() {
        let refused = tell("Change its settings.").context("send routes");
        let shown = or_tell(refused, "Restart Portwyn.");
        assert_eq!(player_message(&shown), Some("Change its settings."));
        let shown = or_tell(anyhow!("socket closed"), "Restart Portwyn.");
        assert_eq!(player_message(&shown), Some("Restart Portwyn."));
    }
}
