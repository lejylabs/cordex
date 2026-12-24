#![doc = include_str!("../README.md")]

pub mod autocomplete;
pub mod command;
pub mod custom_id;
pub mod derive;
pub mod error;
pub mod handle;
pub mod modal;
pub mod options;
pub mod reply;
#[cfg(feature = "server")]
pub mod server;
pub mod sync;
pub mod typed_id;
pub mod v2;
#[cfg(feature = "verify")]
pub mod verify;

pub use autocomplete::rank_choices;
pub use command::{Choice, Command, CommandOption};
#[cfg(feature = "macros")]
pub use cordex_macros::{CommandArgs, CommandChoice, CustomId, Subcommands};
pub use custom_id::{CustomIdError, CustomIdSigner, SignedCustomId};
pub use derive::{CommandArgs, CommandChoice, Subcommands};
pub use error::InteractionError;
pub use handle::{InteractionHandle, ResponseState};
pub use modal::Modal;
pub use options::{CommandOptions, Mentionable, ResolvedUser};
pub use reply::Reply;
#[cfg(feature = "server")]
pub use server::{InteractionEndpoint, InteractionEndpointBuilder};
pub use sync::{SyncReport, dev_guild_id_from_env, diff_commands};
pub use typed_id::{CustomId, CustomIdField};
pub use v2::{LayoutBuilder, LayoutError};
#[cfg(feature = "verify")]
pub use verify::{
    DEFAULT_MAX_TIMESTAMP_AGE_SECS, PublicKey, VerifiedPayload, is_timestamp_fresh,
    verify_and_parse, verify_signature,
};
