//! Prefix / text-command framework (`!ping`, `?ban @user reason`, etc.).

use std::fmt::Write as _;
use std::ops::Deref;
use std::str::FromStr;
use std::time::Duration;

use cordex_interactions::Reply;
use cordex_model::id::{ChannelId, GuildId, RoleId, UserId};
use cordex_model::message::{AllowedMentions, Message};
use cordex_model::user::User;

use super::context::Context;
use crate::{Error, Result};

/// Zero-copy parser over the arguments following a prefix command name.
///
/// Supports whitespace-delimited tokens and `"quoted phrases"`.
#[derive(Debug, Clone)]
pub struct PrefixArgs<'a> {
    rest: &'a str,
    /// Shown with errors about missing or wrong arguments.
    usage: Option<&'a str>,
}

impl<'a> PrefixArgs<'a> {
    /// Create a new argument parser from the raw text after the command name.
    #[must_use]
    pub fn new(raw: &'a str) -> Self {
        Self {
            rest: raw.trim(),
            usage: None,
        }
    }

    /// Remaining unparsed argument string.
    #[must_use]
    pub fn rest(&self) -> &'a str {
        self.rest
    }

    /// `true` if no arguments remain.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rest.is_empty()
    }

    /// Take the next whitespace-delimited token (or `"quoted string"`).
    pub fn next_str(&mut self) -> Option<&'a str> {
        let s = self.rest.trim_start();
        if s.is_empty() {
            self.rest = "";
            return None;
        }
        if let Some(after_quote) = s.strip_prefix('"') {
            if let Some(end) = after_quote.find('"') {
                let token = &after_quote[..end];
                self.rest = after_quote[end + 1..].trim_start();
                return Some(token);
            }
            self.rest = "";
            return Some(after_quote);
        }
        if let Some(idx) = s.find(char::is_whitespace) {
            let token = &s[..idx];
            self.rest = s[idx..].trim_start();
            Some(token)
        } else {
            self.rest = "";
            Some(s)
        }
    }

    /// Take the next token and parse it with [`FromStr`].
    pub fn next_parse<T: FromStr>(&mut self) -> Option<std::result::Result<T, T::Err>> {
        self.next_str().map(str::parse)
    }

    /// Take the next token and parse a Discord user mention (`<@123>`, `<@!123>`)
    /// or raw snowflake into a [`UserId`].
    pub fn next_user_id(&mut self) -> Option<UserId> {
        self.next_str().and_then(UserId::parse_arg)
    }

    /// Take the next token and parse a Discord channel mention (`<#123>`) or
    /// raw snowflake into a [`ChannelId`].
    pub fn next_channel_id(&mut self) -> Option<ChannelId> {
        self.next_str().and_then(ChannelId::parse_arg)
    }

    /// Take the next token and parse a Discord role mention (`<@&123>`) or
    /// raw snowflake into a [`RoleId`].
    pub fn next_role_id(&mut self) -> Option<RoleId> {
        self.next_str().and_then(RoleId::parse_arg)
    }

    /// Take the next argument as `T`. If it is missing or not a `T`, the
    /// error tells the user what `name` should be.
    ///
    /// ```
    /// use cordex::prelude::*;
    ///
    /// let mut args = PrefixArgs::new("<@42> 7 spamming links");
    /// assert_eq!(args.required::<UserId>("user")?.get(), 42);
    /// assert_eq!(args.optional::<u8>("days")?, Some(7));
    /// assert_eq!(args.required_rest("reason")?, "spamming links");
    ///
    /// let err = args.required::<u8>("days").unwrap_err();
    /// assert_eq!(err.to_string(), "`days` is missing.");
    /// # Ok::<(), cordex::Error>(())
    /// ```
    pub fn required<T: PrefixArg>(&mut self, name: &str) -> Result<T> {
        self.optional(name)?
            .ok_or_else(|| self.error(format!("`{name}` is missing.")))
    }

    /// Take the next argument as `T`, or `None` if there is none left. An
    /// argument that is not a `T` is an error and is not consumed.
    pub fn optional<T: PrefixArg>(&mut self, name: &str) -> Result<Option<T>> {
        let mut ahead = self.clone();
        let Some(raw) = ahead.next_str() else {
            return Ok(None);
        };
        let value = T::parse_arg(raw)
            .ok_or_else(|| self.error(format!("`{name}` must be {}.", T::expected())))?;
        *self = ahead;
        Ok(Some(value))
    }

    /// Take everything that is left; an error if that is nothing.
    pub fn required_rest(&mut self, name: &str) -> Result<&'a str> {
        let rest = std::mem::take(&mut self.rest).trim();
        if rest.is_empty() {
            return Err(self.error(format!("`{name}` is missing.")));
        }
        Ok(rest)
    }

    fn error(&self, mut message: String) -> Error {
        if let Some(usage) = self.usage {
            let _ = write!(message, "\nUsage: `{usage}`");
        }
        Error::user(message)
    }
}

/// Type readable from one text-command argument, for
/// [`PrefixArgs::required`] and [`PrefixArgs::optional`].
pub trait PrefixArg: Sized {
    /// Parse one argument (quotes already removed).
    fn parse_arg(raw: &str) -> Option<Self>;

    /// What the user should enter, to complete "`name` must be …".
    fn expected() -> String;
}

impl PrefixArg for String {
    fn parse_arg(raw: &str) -> Option<Self> {
        Some(raw.to_owned())
    }

    fn expected() -> String {
        "text".to_owned()
    }
}

macro_rules! integer_args {
    ($($ty:ty),+) => {$(
        impl PrefixArg for $ty {
            fn parse_arg(raw: &str) -> Option<Self> {
                raw.parse().ok()
            }

            fn expected() -> String {
                format!("a whole number from {} to {}", <$ty>::MIN, <$ty>::MAX)
            }
        }
    )+};
}

integer_args!(u8, u16, u32, u64, usize, i8, i16, i32, i64);

impl PrefixArg for f64 {
    fn parse_arg(raw: &str) -> Option<Self> {
        raw.parse().ok().filter(|n: &Self| n.is_finite())
    }

    fn expected() -> String {
        "a number".to_owned()
    }
}

impl PrefixArg for bool {
    fn parse_arg(raw: &str) -> Option<Self> {
        match raw.to_ascii_lowercase().as_str() {
            "yes" | "true" | "on" | "1" => Some(true),
            "no" | "false" | "off" | "0" => Some(false),
            _ => None,
        }
    }

    fn expected() -> String {
        "`yes` or `no`".to_owned()
    }
}

impl PrefixArg for Duration {
    fn parse_arg(raw: &str) -> Option<Self> {
        cordex_model::parse_duration(raw)
    }

    fn expected() -> String {
        "a duration such as `30s`, `10m` or `1h30m`".to_owned()
    }
}

/// ID from a mention (`<@123>` with `open = "<@"`) or plain digits.
fn mention_or_id<T>(raw: &str, open: &[&str]) -> Option<cordex_model::Id<T>> {
    let digits = open
        .iter()
        .find_map(|open| raw.strip_prefix(open))
        .and_then(|rest| rest.strip_suffix('>'))
        .unwrap_or(raw);
    digits.parse::<u64>().ok().and_then(cordex_model::Id::new)
}

macro_rules! id_args {
    ($($ty:ty, $open:expr, $expected:literal;)+) => {$(
        impl PrefixArg for $ty {
            fn parse_arg(raw: &str) -> Option<Self> {
                mention_or_id(raw, &$open)
            }

            fn expected() -> String {
                $expected.to_owned()
            }
        }
    )+};
}

id_args! {
    UserId, ["<@!", "<@"], "a user (mention or ID)";
    ChannelId, ["<#"], "a channel (mention or ID)";
    RoleId, ["<@&"], "a role (mention or ID)";
}

/// Name, aliases and help text of a text command, for
/// [`Bot::prefix_command_with`](super::Bot::prefix_command_with).
///
/// ```no_run
/// use cordex::prelude::*;
///
/// # fn wire(bot: Bot) -> Bot {
/// bot.prefix("!")
///     .prefix_help("help")
///     .prefix_command_with(
///         PrefixCommand::new("ban")
///             .alias("b")
///             .description("Bans a user")
///             .usage("<user> [reason]"),
///         |ctx: PrefixContext| async move {
///             let mut args = ctx.args();
///             let user: UserId = args.required("user")?;
///             ctx.reply(format!("Banned {}.", user.mention())).await?;
///             Ok(())
///         },
///     )
/// # }
/// ```
#[derive(Debug, Clone)]
#[must_use = "pass it to `Bot::prefix_command_with`"]
pub struct PrefixCommand {
    pub(super) name: Box<str>,
    pub(super) aliases: Vec<Box<str>>,
    description: Box<str>,
    usage: Box<str>,
    hidden: bool,
}

impl PrefixCommand {
    /// Command `name` (case-insensitive).
    pub fn new(name: impl AsRef<str>) -> Self {
        Self {
            name: name.as_ref().to_lowercase().into(),
            aliases: Vec::new(),
            description: Box::default(),
            usage: Box::default(),
            hidden: false,
        }
    }

    /// Another name for the command. A command with exactly that name wins.
    pub fn alias(mut self, alias: impl AsRef<str>) -> Self {
        self.aliases.push(alias.as_ref().to_lowercase().into());
        self
    }

    /// Short text for the help command.
    pub fn description(mut self, description: impl Into<Box<str>>) -> Self {
        self.description = description.into();
        self
    }

    /// Arguments, e.g. `"<user> [reason]"`; shown by the help command and
    /// when an argument is missing or wrong.
    pub fn usage(mut self, usage: impl Into<Box<str>>) -> Self {
        self.usage = usage.into();
        self
    }

    /// Leave the command out of the help list.
    pub fn hidden(mut self) -> Self {
        self.hidden = true;
        self
    }

    /// `!ban <user> [reason]`
    fn synopsis(&self, prefix: &str) -> String {
        let mut text = format!("{prefix}{}", self.name);
        if !self.usage.is_empty() {
            text.push(' ');
            text.push_str(&self.usage);
        }
        text
    }

    /// Synopsis for error messages, if a usage was given.
    pub(super) fn usage_line(&self, prefix: &str) -> Option<Box<str>> {
        (!self.usage.is_empty()).then(|| self.synopsis(prefix).into())
    }
}

/// Answer of the command registered with `Bot::prefix_help`.
pub(super) async fn help(ctx: PrefixContext) -> Result<()> {
    let handlers = &ctx.ctx.shared.handlers;
    let mut text = String::new();
    if let Some(name) = ctx.args().next_str() {
        let command = handlers
            .prefix_command_info(&name.to_lowercase())
            .ok_or_else(|| Error::user("There is no such command."))?;
        let _ = write!(text, "`{}`", command.synopsis(&ctx.prefix));
        if !command.description.is_empty() {
            let _ = write!(text, "\n{}", command.description);
        }
        if !command.aliases.is_empty() {
            let _ = write!(text, "\nAlso: `{}`", command.aliases.join("`, `"));
        }
    } else {
        for command in handlers.prefix_infos.values().filter(|c| !c.hidden) {
            let _ = write!(text, "`{}`", command.synopsis(&ctx.prefix));
            if !command.description.is_empty() {
                let _ = write!(text, ": {}", command.description);
            }
            text.push('\n');
        }
    }
    for part in cordex_model::split_message_2000(text.trim_end()) {
        ctx.reply(Reply::new(part).allowed_mentions(AllowedMentions::none()))
            .await?;
    }
    Ok(())
}

/// Context passed to a prefix/text command handler registered via
/// [`Bot::prefix_command`](super::Bot::prefix_command).
pub struct PrefixContext {
    pub(crate) ctx: Context,
    pub(crate) message: Message,
    pub(crate) prefix: Box<str>,
    pub(crate) command: Box<str>,
    pub(crate) raw_args: Box<str>,
    pub(crate) usage: Option<Box<str>>,
}

impl Deref for PrefixContext {
    type Target = Context;

    fn deref(&self) -> &Self::Target {
        &self.ctx
    }
}

impl PrefixContext {
    /// Incoming Discord message that triggered this command.
    #[must_use]
    pub fn message(&self) -> &Message {
        &self.message
    }

    /// Prefix that matched (e.g. `"!"`).
    #[must_use]
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// Command name (lowercased); the main name if an alias was used.
    #[must_use]
    pub fn command_name(&self) -> &str {
        &self.command
    }

    /// Raw argument string after the command name.
    #[must_use]
    pub fn raw_args(&self) -> &str {
        &self.raw_args
    }

    /// Zero-copy argument parser over [`raw_args`](Self::raw_args).
    #[must_use]
    pub fn args(&self) -> PrefixArgs<'_> {
        PrefixArgs {
            usage: self.usage.as_deref(),
            ..PrefixArgs::new(&self.raw_args)
        }
    }

    /// Message author.
    #[must_use]
    pub fn author(&self) -> &User {
        &self.message.author
    }

    /// Channel where the command was invoked.
    #[must_use]
    pub fn channel_id(&self) -> ChannelId {
        self.message.channel_id
    }

    /// Guild where the command was invoked, or `None` in DMs.
    #[must_use]
    pub fn guild_id(&self) -> Option<GuildId> {
        self.message.guild_id
    }

    /// Reply in the same channel.
    pub async fn reply(&self, reply: impl Into<Reply>) -> Result<Message> {
        self.ctx.send(self.message.channel_id, reply).await
    }
}

/// Parse a message's content against a matched prefix into `(command_name, raw_args)`.
pub(crate) fn split_command<'a>(content: &'a str, prefix: &str) -> Option<(String, &'a str)> {
    let rest = content.strip_prefix(prefix)?.trim_start();
    if rest.is_empty() {
        return None;
    }
    match rest.find(char::is_whitespace) {
        Some(idx) => Some((rest[..idx].to_lowercase(), rest[idx..].trim_start())),
        None => Some((rest.to_lowercase(), "")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_args_parsing() {
        let mut args =
            PrefixArgs::new(r#"<@!123456> "hello world" 42 <#999> <@&777> trailing text"#);
        assert_eq!(args.next_user_id().map(UserId::get), Some(123_456));
        assert_eq!(args.next_str(), Some("hello world"));
        assert_eq!(args.next_parse::<u32>(), Some(Ok(42)));
        assert_eq!(args.next_channel_id().map(ChannelId::get), Some(999));
        assert_eq!(args.next_role_id().map(RoleId::get), Some(777));
        assert_eq!(args.rest(), "trailing text");
    }

    #[test]
    fn typed_arguments_explain_what_is_wrong() {
        let mut args = PrefixArgs {
            usage: Some("!mute <user> <time>"),
            ..PrefixArgs::new("<@5> soon")
        };
        assert_eq!(args.required::<UserId>("user").unwrap().get(), 5);
        let err = args.required::<Duration>("time").unwrap_err().to_string();
        assert!(err.starts_with("`time` must be a duration"), "{err}");
        assert!(err.ends_with("Usage: `!mute <user> <time>`"), "{err}");
        // The bad argument is still there.
        assert_eq!(args.rest(), "soon");
        assert_eq!(args.required_rest("time").unwrap(), "soon");
        assert_eq!(args.optional::<u8>("days").unwrap(), None);
        assert!(args.required_rest("reason").is_err());

        let err = PrefixArgs::new("300").required::<u8>("days").unwrap_err();
        assert_eq!(
            err.to_string(),
            "`days` must be a whole number from 0 to 255."
        );
        assert_eq!(bool::parse_arg("ON"), Some(true));
        assert_eq!(f64::parse_arg("inf"), None);
        assert_eq!(UserId::parse_arg("<@&5>"), None);
    }

    #[test]
    fn split_command_case_insensitive() {
        assert_eq!(
            split_command("!PiNg hello world", "!"),
            Some(("ping".to_owned(), "hello world"))
        );
        assert_eq!(split_command("!   ", "!"), None);
        assert_eq!(split_command("?ping", "!"), None);
    }
}
