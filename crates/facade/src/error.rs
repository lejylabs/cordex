//! Errors made by handlers, and what users get to read of an error.

use std::borrow::Cow;
use std::error::Error as StdError;

use cordex_model::Permissions;

use crate::{Error, Result};

type BoxError = Box<dyn StdError + Send + Sync>;

impl Error {
    /// Wrap an error of another crate (database, HTTP client, `anyhow`, …).
    /// Users only see the general error message, never its text.
    pub fn other(source: impl Into<BoxError>) -> Self {
        Self::Other(source.into())
    }

    /// Error with a text written for the user, sent as the answer (or as an
    /// ephemeral follow-up if the handler already answered):
    /// `return Err(Error::user("You do not have enough coins."))`.
    pub fn user(message: impl Into<Box<str>>) -> Self {
        Self::User {
            message: message.into(),
            source: None,
        }
    }

    /// Text that is safe and useful to show to the user, or `None` for
    /// internal errors.
    ///
    /// [`Error::User`] returns its own text; missing permissions and the
    /// other guards return a short English sentence.
    pub fn user_message(&self) -> Option<Cow<'_, str>> {
        Some(match self {
            Self::User { message, .. } => Cow::Borrowed(message),
            Self::MissingPermission { permission, actor } => {
                let who = if *actor == "bot" {
                    "I need"
                } else {
                    "You need"
                };
                Cow::Owned(format!(
                    "{who} {} to do this.",
                    permission_names(*permission)
                ))
            }
            Self::GuildOnly => Cow::Borrowed("This can only be used in a server."),
            Self::NsfwOnly => Cow::Borrowed("This can only be used in an age-restricted channel."),
            Self::MissingRole(role) => {
                Cow::Owned(format!("You need the role <@&{role}> to do this."))
            }
            Self::MissingEntitlement(_) => {
                Cow::Borrowed("You need an active subscription or purchase to do this.")
            }
            Self::OwnerOnly => Cow::Borrowed("Only the owner of this bot can do this."),
            Self::AlreadyRunning => {
                Cow::Borrowed("This is already running. Try again when it has finished.")
            }
            // `TooLong` happens while building an id: a bug of the bot.
            #[cfg(feature = "interactions")]
            Self::CustomId(cordex_interactions::CustomIdError::TooLong { .. }) => return None,
            #[cfg(feature = "interactions")]
            Self::CustomId(_) => Cow::Borrowed("This is no longer valid. Please start again."),
            #[cfg(feature = "interactions")]
            Self::Interaction(cordex_interactions::InteractionError::InvalidInput(message)) => {
                Cow::Borrowed(message)
            }
            _ => return None,
        })
    }

    /// Whether the user caused this error (wrong input, missing permission,
    /// …), i.e. [`user_message`](Self::user_message) has a text. Useful to
    /// skip such errors when reporting from `on_error`.
    pub fn is_user_error(&self) -> bool {
        self.user_message().is_some()
    }

    /// The wrapped error of [`Error::other`] or
    /// [`ResultExt::or_user_error`], if it is a `T`.
    pub fn downcast_ref<T: StdError + 'static>(&self) -> Option<&T> {
        match self {
            Self::Other(source)
            | Self::User {
                source: Some(source),
                ..
            } => source.downcast_ref(),
            _ => None,
        }
    }
}

/// `BAN_MEMBERS | KICK_MEMBERS` as "the permissions Kick Members, Ban Members".
fn permission_names(permissions: Permissions) -> String {
    let names: Vec<String> = permissions
        .iter_names()
        .map(|(name, _)| {
            name.split('_')
                .map(|word| {
                    let (first, rest) = word.split_at(word.len().min(1));
                    first.to_owned() + &rest.to_lowercase()
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    match names.as_slice() {
        [] => "more permissions".to_owned(),
        [name] => format!("the permission {name}"),
        _ => format!("the permissions {}", names.join(", ")),
    }
}

/// Turn errors of other crates into [`Error`] so that `?` works in handlers.
///
/// ```
/// use cordex::prelude::*;
///
/// fn parse(input: &str) -> cordex::Result<u32> {
///     // Shown to the user:
///     let amount: u32 = input.parse().or_user_error("Please enter a number.")?;
///     // Only logged; the user gets the general error message:
///     let factor: u32 = "2".parse().or_other()?;
///     Ok(amount * factor)
/// }
///
/// assert_eq!(parse("21").unwrap(), 42);
/// assert_eq!(parse("x").unwrap_err().to_string(), "Please enter a number.");
/// ```
pub trait ResultExt<T> {
    /// Wrap the error with [`Error::other`].
    fn or_other(self) -> Result<T>;

    /// Answer the user with `message`; the original error stays available as
    /// [`source`](StdError::source).
    fn or_user_error(self, message: impl Into<Box<str>>) -> Result<T>;
}

impl<T, E: Into<BoxError>> ResultExt<T> for std::result::Result<T, E> {
    fn or_other(self) -> Result<T> {
        self.map_err(Error::other)
    }

    fn or_user_error(self, message: impl Into<Box<str>>) -> Result<T> {
        self.map_err(|source| Error::User {
            message: message.into(),
            source: Some(source.into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreign_errors_keep_their_source_and_stay_hidden() {
        let err = "x".parse::<u8>().or_other().unwrap_err();
        assert!(err.downcast_ref::<std::num::ParseIntError>().is_some());
        assert!(err.downcast_ref::<std::fmt::Error>().is_none());
        assert!(!err.is_user_error());

        let err = "x"
            .parse::<u8>()
            .or_user_error("A number, please.")
            .unwrap_err();
        assert_eq!(err.user_message().as_deref(), Some("A number, please."));
        assert!(err.source().is_some());
        assert!(err.downcast_ref::<std::num::ParseIntError>().is_some());
    }

    #[cfg(feature = "interactions")]
    #[test]
    fn only_unreadable_custom_ids_are_user_errors() {
        use cordex_interactions::CustomIdError;
        assert!(Error::from(CustomIdError::Malformed).is_user_error());
        assert!(!Error::from(CustomIdError::TooLong { len: 101 }).is_user_error());
    }

    #[test]
    fn missing_permissions_are_readable() {
        let text = |permission, actor| {
            Error::MissingPermission { permission, actor }
                .user_message()
                .map(Cow::into_owned)
        };
        assert_eq!(
            text(Permissions::BAN_MEMBERS, "user").as_deref(),
            Some("You need the permission Ban Members to do this.")
        );
        assert_eq!(
            text(Permissions::KICK_MEMBERS | Permissions::BAN_MEMBERS, "bot").as_deref(),
            Some("I need the permissions Kick Members, Ban Members to do this.")
        );
    }
}
