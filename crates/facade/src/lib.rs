//! Facade crate: re-exports the `cordex-*` crates behind features, one
//! [`Error`] type over all of them and a [`prelude`].
//!
//! The rest of this page is the project README.
#![doc = ""]
#![doc = include_str!("../README.md")]

use std::error::Error as StdError;
use std::fmt;

pub use cordex_model as model;

#[cfg(feature = "cache")]
pub use cordex_cache as cache;

#[cfg(all(feature = "cache", feature = "http", not(target_arch = "wasm32")))]
pub mod backfill;

#[cfg(feature = "bot")]
pub mod bot;

mod error;
pub use error::ResultExt;

#[cfg(feature = "gateway")]
pub use cordex_gateway as gateway;
#[cfg(feature = "http")]
pub use cordex_http as http;
#[cfg(feature = "interactions")]
pub use cordex_interactions as interactions;
#[cfg(feature = "lavalink")]
pub use cordex_lavalink as lavalink;
#[cfg(feature = "voice")]
pub use cordex_voice as voice;

/// Any error from the enabled `cordex-*` crates.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// Parsing a model value failed.
    Model(cordex_model::ParseError),
    /// A REST request failed.
    #[cfg(feature = "http")]
    Http(cordex_http::HttpError),
    /// A gateway shard or the shard manager failed.
    #[cfg(feature = "gateway")]
    Gateway(cordex_gateway::GatewayError),
    /// Building a command or answering an interaction failed.
    #[cfg(feature = "interactions")]
    Interaction(cordex_interactions::InteractionError),
    /// A voice signaling operation failed.
    #[cfg(feature = "voice")]
    Voice(cordex_voice::VoiceError),
    /// A Lavalink v4 operation failed.
    #[cfg(feature = "lavalink")]
    Lavalink(cordex_lavalink::LavalinkError),
    /// An embed builder check failed.
    Embed(cordex_model::EmbedError),
    /// A required environment variable (e.g. `DISCORD_TOKEN`) was missing or empty.
    MissingEnv(Box<str>),
    /// The invoking user or the bot is missing a required Discord permission.
    MissingPermission {
        /// The permission that was required.
        permission: cordex_model::Permissions,
        /// Who is missing the permission (`"user"` or `"bot"`).
        actor: &'static str,
    },
    /// The command or interaction can only be used inside a guild (not in DMs).
    GuildOnly,
    /// The command or interaction can only be used in an age-restricted (NSFW) channel.
    NsfwOnly,
    /// The invoking member is missing a required role.
    MissingRole(cordex_model::RoleId),
    /// The invoking user does not hold an active entitlement for the required SKU.
    MissingEntitlement(cordex_model::id::Id<cordex_model::id::marker::SkuMarker>),
    /// The command or interaction is restricted to bot owners.
    OwnerOnly,
    /// The command already runs as often as
    /// [`CommandRules::max_concurrent`](crate::bot::CommandRules::max_concurrent) allows.
    AlreadyRunning,
    /// Building or reading a typed `custom_id` failed.
    #[cfg(feature = "interactions")]
    CustomId(cordex_interactions::CustomIdError),
    /// Error with a text for the user (see [`Error::user`]).
    User {
        /// Text sent to the user.
        message: Box<str>,
        /// What caused it, if anything.
        source: Option<Box<dyn StdError + Send + Sync>>,
    },
    /// Error of another crate (see [`Error::other`]).
    Other(Box<dyn StdError + Send + Sync>),
}

/// `Result` with the facade [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Model(err) => fmt::Display::fmt(err, f),
            #[cfg(feature = "http")]
            Self::Http(err) => fmt::Display::fmt(err, f),
            #[cfg(feature = "gateway")]
            Self::Gateway(err) => fmt::Display::fmt(err, f),
            #[cfg(feature = "interactions")]
            Self::Interaction(err) => fmt::Display::fmt(err, f),
            #[cfg(feature = "voice")]
            Self::Voice(err) => fmt::Display::fmt(err, f),
            #[cfg(feature = "lavalink")]
            Self::Lavalink(err) => fmt::Display::fmt(err, f),
            Self::Embed(err) => fmt::Display::fmt(err, f),
            Self::MissingEnv(var) => write!(
                f,
                "environment variable `{var}` is not set (export it in your shell or add it to a .env file)"
            ),
            Self::MissingPermission { permission, actor } => {
                write!(
                    f,
                    "missing required permission `{permission:?}` for {actor}"
                )
            }
            Self::GuildOnly => f.write_str("this action can only be used in a server"),
            Self::NsfwOnly => {
                f.write_str("this action can only be used in an age-restricted (NSFW) channel")
            }
            Self::MissingRole(role_id) => write!(f, "missing required role `{role_id}`"),
            Self::MissingEntitlement(sku_id) => {
                write!(f, "missing required entitlement for SKU `{sku_id}`")
            }
            Self::OwnerOnly => f.write_str("this action is restricted to bot owners"),
            Self::AlreadyRunning => f.write_str("the command is already running"),
            #[cfg(feature = "interactions")]
            Self::CustomId(err) => fmt::Display::fmt(err, f),
            Self::User { message, .. } => f.write_str(message),
            Self::Other(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Model(err) => Some(err),
            #[cfg(feature = "http")]
            Self::Http(err) => Some(err),
            #[cfg(feature = "gateway")]
            Self::Gateway(err) => Some(err),
            #[cfg(feature = "interactions")]
            Self::Interaction(err) => Some(err),
            #[cfg(feature = "voice")]
            Self::Voice(err) => Some(err),
            #[cfg(feature = "lavalink")]
            Self::Lavalink(err) => Some(err),
            Self::Embed(err) => Some(err),
            #[cfg(feature = "interactions")]
            Self::CustomId(err) => Some(err),
            Self::User { source, .. } => source.as_deref().map(|s| s as _),
            Self::Other(err) => Some(&**err),
            Self::MissingEnv(_)
            | Self::MissingPermission { .. }
            | Self::GuildOnly
            | Self::NsfwOnly
            | Self::MissingRole(_)
            | Self::MissingEntitlement(_)
            | Self::OwnerOnly
            | Self::AlreadyRunning => None,
        }
    }
}

impl From<cordex_model::ParseError> for Error {
    fn from(err: cordex_model::ParseError) -> Self {
        Self::Model(err)
    }
}

impl From<cordex_model::EmbedError> for Error {
    fn from(err: cordex_model::EmbedError) -> Self {
        Self::Embed(err)
    }
}

/// Errors of handlers written with `Box<dyn Error>` convert with `?`.
impl From<Box<dyn StdError + Send + Sync>> for Error {
    fn from(err: Box<dyn StdError + Send + Sync>) -> Self {
        Self::Other(err)
    }
}

#[cfg(feature = "interactions")]
impl From<cordex_interactions::CustomIdError> for Error {
    fn from(err: cordex_interactions::CustomIdError) -> Self {
        Self::CustomId(err)
    }
}

#[cfg(feature = "http")]
impl From<cordex_http::HttpError> for Error {
    fn from(err: cordex_http::HttpError) -> Self {
        Self::Http(err)
    }
}

#[cfg(feature = "gateway")]
impl From<cordex_gateway::GatewayError> for Error {
    fn from(err: cordex_gateway::GatewayError) -> Self {
        Self::Gateway(err)
    }
}

#[cfg(feature = "interactions")]
impl From<cordex_interactions::InteractionError> for Error {
    fn from(err: cordex_interactions::InteractionError) -> Self {
        Self::Interaction(err)
    }
}

#[cfg(feature = "voice")]
impl From<cordex_voice::VoiceError> for Error {
    fn from(err: cordex_voice::VoiceError) -> Self {
        Self::Voice(err)
    }
}

#[cfg(feature = "lavalink")]
impl From<cordex_lavalink::LavalinkError> for Error {
    fn from(err: cordex_lavalink::LavalinkError) -> Self {
        Self::Lavalink(err)
    }
}

/// The types most bots need: `use cordex::prelude::*;`.
pub mod prelude {
    pub use crate::{Error, Result, ResultExt};
    pub use cordex_model::auto_moderation::{
        AutoModerationAction, AutoModerationActionExecution, AutoModerationActionType,
        AutoModerationEventType, AutoModerationRule, AutoModerationTriggerType, KeywordPresetType,
        TriggerMetadata,
    };
    pub use cordex_model::cdn::{CdnUrl, ImageFormat};
    pub use cordex_model::component::{
        ActionRow, Button, Component, Label, SelectOption, StringSelect, TextInput,
    };
    pub use cordex_model::gateway::{Event, Intents};
    pub use cordex_model::mention::{Mentionable, ParsedMention, parse_mentions};
    pub use cordex_model::message::{
        AllowedMentions, Embed, EmbedError, MessageBuilder, MessageLink, colors, parse_message_link,
    };
    pub use cordex_model::{
        ApplicationId, AttachmentId, Channel, ChannelId, CommandId, EmojiId, Guild, GuildId, Id,
        InteractionId, Locale, Member, Message, MessageId, Permissions, Role, RoleId, Timestamp,
        TimestampStyle, Token, User, UserId, WebhookId, escape_markdown, escape_mentions,
        parse_duration, parse_webhook_url, split_message, split_message_2000, split_message_4096,
    };

    #[cfg(feature = "bot")]
    pub use crate::bot::{
        AutocompleteContext, Bot, BotModule, CommandContext, CommandRules, ComponentContext,
        Context, CooldownScope, Cooldowns, EventContext, InteractionErrorContext, MessageContext,
        ModalContext, Next, Paginator, PrefixArg, PrefixArgs, PrefixCommand, PrefixContext,
        ReadyContext, SchedulerHandle, ShutdownToken,
    };
    #[cfg(feature = "cache")]
    pub use cordex_cache::{
        CacheConfig, CacheParts, CachePolicy, InMemoryCache, MemberCapPolicy, ResourceType,
    };
    #[cfg(feature = "gateway")]
    pub use cordex_gateway::{CloseMode, EventTypeFlags, Shard, ShardId, ShardManager, Standby};
    #[cfg(all(feature = "http", not(target_arch = "wasm32")))]
    pub use cordex_http::Typing;
    #[cfg(feature = "http")]
    pub use cordex_http::{Client, InteractionClient};
    #[cfg(feature = "interactions")]
    pub use cordex_interactions::{
        Choice, Command, CommandArgs, CommandChoice, CommandOption, CommandOptions, CustomId,
        CustomIdField, CustomIdSigner, InteractionHandle, LayoutBuilder, Modal, Reply,
        SignedCustomId, Subcommands, SyncReport, rank_choices,
    };
    #[cfg(feature = "voice")]
    pub use cordex_voice::{
        LavalinkVoiceState, VoiceConnectionInfo, VoiceError, VoiceEvent, VoiceGateway,
        VoiceManager, VoiceOptions,
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "gateway")]
    #[test]
    fn gateway_error_converts_and_keeps_message() {
        fn fails() -> Result<()> {
            Err(cordex_gateway::GatewayError::NoRuntime)?;
            Ok(())
        }
        let err = fails().unwrap_err();
        assert!(matches!(err, Error::Gateway(_)));
        assert_eq!(
            err.to_string(),
            cordex_gateway::GatewayError::NoRuntime.to_string()
        );
        assert!(err.source().is_some());
    }

    #[cfg(feature = "http")]
    #[test]
    fn http_error_converts() {
        let err: Error = cordex_http::HttpError::Unauthorized.into();
        assert!(matches!(err, Error::Http(_)));
    }
}
