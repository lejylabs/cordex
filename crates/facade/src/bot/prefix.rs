//! Prefix / text-command framework (`!ping`, `?ban @user reason`, etc.).

use std::ops::Deref;
use std::str::FromStr;

use cordex_interactions::Reply;
use cordex_model::id::{ChannelId, GuildId, RoleId, UserId};
use cordex_model::message::Message;
use cordex_model::user::User;

use super::context::Context;
use crate::Result;

/// Zero-copy parser over the arguments following a prefix command name.
///
/// Supports whitespace-delimited tokens and `"quoted phrases"`.
#[derive(Debug, Clone)]
pub struct PrefixArgs<'a> {
    rest: &'a str,
}

impl<'a> PrefixArgs<'a> {
    /// Create a new argument parser from the raw text after the command name.
    #[must_use]
    pub fn new(raw: &'a str) -> Self {
        Self { rest: raw.trim() }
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
        let raw = self.next_str()?;
        let digits = raw
            .strip_prefix("<@!")
            .or_else(|| raw.strip_prefix("<@"))
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(raw);
        digits.parse::<u64>().ok().and_then(UserId::new)
    }

    /// Take the next token and parse a Discord channel mention (`<#123>`) or
    /// raw snowflake into a [`ChannelId`].
    pub fn next_channel_id(&mut self) -> Option<ChannelId> {
        let raw = self.next_str()?;
        let digits = raw
            .strip_prefix("<#")
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(raw);
        digits.parse::<u64>().ok().and_then(ChannelId::new)
    }

    /// Take the next token and parse a Discord role mention (`<@&123>`) or
    /// raw snowflake into a [`RoleId`].
    pub fn next_role_id(&mut self) -> Option<RoleId> {
        let raw = self.next_str()?;
        let digits = raw
            .strip_prefix("<@&")
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or(raw);
        digits.parse::<u64>().ok().and_then(RoleId::new)
    }
}

/// Context passed to a prefix/text command handler registered via
/// [`Bot::prefix_command`](super::Bot::prefix_command).
pub struct PrefixContext {
    pub(crate) ctx: Context,
    pub(crate) message: Message,
    pub(crate) prefix: Box<str>,
    pub(crate) command: Box<str>,
    pub(crate) raw_args: Box<str>,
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

    /// Matched command name (lowercased).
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
        PrefixArgs::new(&self.raw_args)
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
    fn split_command_case_insensitive() {
        assert_eq!(
            split_command("!PiNg hello world", "!"),
            Some(("ping".to_owned(), "hello world"))
        );
        assert_eq!(split_command("!   ", "!"), None);
        assert_eq!(split_command("?ping", "!"), None);
    }
}
