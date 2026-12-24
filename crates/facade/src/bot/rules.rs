//! Declarative checks and limits of a single command.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use cordex_model::id::Id;
use cordex_model::id::marker::SkuMarker;
use cordex_model::{Permissions, RoleId, UserId};
use tokio::time::Instant;

use super::{
    CommandContext, CooldownScope, Handler, boxed, cooldown_scope_key, format_cooldown_wait,
};
use crate::{Error, Result};

/// Checks and limits of one command, for
/// [`Bot::command_with`](super::Bot::command_with).
///
/// Checks run in the order they were added, after `before_command` hooks and
/// before the handler. The first failing one ends the command, and the user
/// is told why (texts: [`Bot::error_text`](super::Bot::error_text)). Cooldown
/// and concurrency only count uses that passed every check.
///
/// ```no_run
/// use std::time::Duration;
/// use cordex::prelude::*;
///
/// # fn wire(bot: Bot) -> Bot {
/// bot.command_with(
///     Command::slash("purge", "Deletes messages"),
///     CommandRules::new()
///         .guild_only()
///         .user_permissions(Permissions::MANAGE_MESSAGES)
///         .bot_permissions(Permissions::MANAGE_MESSAGES)
///         .cooldown(3, Duration::from_secs(60), CooldownScope::User)
///         .max_concurrent(1, CooldownScope::Channel),
///     |ctx: CommandContext| async move { ctx.reply("Done.").await },
/// )
/// # }
/// ```
#[derive(Default)]
#[must_use = "pass the rules to `Bot::command_with`"]
pub struct CommandRules {
    checks: Vec<Check>,
    cooldown: Option<(u32, Duration, CooldownScope)>,
    concurrency: Option<(u32, CooldownScope)>,
}

enum Check {
    GuildOnly,
    NsfwOnly,
    UserPermissions(Permissions),
    BotPermissions(Permissions),
    Role(RoleId),
    Entitlement(Id<SkuMarker>),
    Owners(Box<[UserId]>),
    Custom(Handler<CommandContext>),
}

impl std::fmt::Debug for CommandRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandRules")
            .field("checks", &self.checks.len())
            .field("cooldown", &self.cooldown)
            .field("concurrency", &self.concurrency)
            .finish()
    }
}

impl CommandRules {
    /// No rules.
    pub fn new() -> Self {
        Self::default()
    }

    /// Only in servers, not in DMs.
    pub fn guild_only(self) -> Self {
        self.with(Check::GuildOnly)
    }

    /// Only in age-restricted channels.
    pub fn nsfw_only(self) -> Self {
        self.with(Check::NsfwOnly)
    }

    /// The user needs all of `permissions` (or `ADMINISTRATOR`) in the channel.
    ///
    /// Server admins can override
    /// [`Command::default_member_permissions`](cordex_interactions::Command::default_member_permissions)
    /// in the server settings; this check always applies.
    pub fn user_permissions(self, permissions: Permissions) -> Self {
        self.with(Check::UserPermissions(permissions))
    }

    /// The bot needs all of `permissions` (or `ADMINISTRATOR`) in the channel.
    pub fn bot_permissions(self, permissions: Permissions) -> Self {
        self.with(Check::BotPermissions(permissions))
    }

    /// The user needs this role.
    pub fn role(self, role: RoleId) -> Self {
        self.with(Check::Role(role))
    }

    /// The user or server needs an entitlement for this SKU.
    pub fn entitlement(self, sku: Id<SkuMarker>) -> Self {
        self.with(Check::Entitlement(sku))
    }

    /// Only these users.
    pub fn owners(self, owners: impl IntoIterator<Item = UserId>) -> Self {
        self.with(Check::Owners(owners.into_iter().collect()))
    }

    /// Own check. Return `Err(Error::user("why"))` to stop the command.
    pub fn check<F, Fut>(self, check: F) -> Self
    where
        F: Fn(CommandContext) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        self.with(Check::Custom(boxed(check)))
    }

    /// Allow `uses` per `per` (counted from the first use) in `scope`. The
    /// answer on cooldown comes from
    /// [`Bot::cooldown_message`](super::Bot::cooldown_message). `uses` is at
    /// least 1.
    pub fn cooldown(mut self, uses: u32, per: Duration, scope: CooldownScope) -> Self {
        self.cooldown = Some((uses.max(1), per, scope));
        self
    }

    /// Run at most `max` (at least 1) handlers of this command at once in
    /// `scope`; more end with [`Error::AlreadyRunning`].
    pub fn max_concurrent(mut self, max: u32, scope: CooldownScope) -> Self {
        self.concurrency = Some((max.max(1), scope));
        self
    }

    fn with(mut self, check: Check) -> Self {
        self.checks.push(check);
        self
    }

    /// Put the rules in front of `handler`.
    pub(super) fn wrap(self, handler: Handler<CommandContext>) -> Handler<CommandContext> {
        let rules = Arc::new(Active {
            checks: self.checks,
            cooldown: self
                .cooldown
                .map(|(uses, per, scope)| (Quota::new(uses, per), scope)),
            concurrency: self
                .concurrency
                .map(|(max, scope)| (Slots::new(max), scope)),
        });
        Arc::new(move |ctx: CommandContext| {
            let rules = Arc::clone(&rules);
            let handler = Arc::clone(&handler);
            Box::pin(async move {
                for check in &rules.checks {
                    check.run(&ctx).await?;
                }
                // Take the slot first: a rejected call must not use up quota.
                let _slot = match &rules.concurrency {
                    Some((slots, scope)) => Some(
                        slots
                            .take(cooldown_scope_key(&ctx, *scope))
                            .ok_or(Error::AlreadyRunning)?,
                    ),
                    None => None,
                };
                if let Some((quota, scope)) = &rules.cooldown
                    && let Some(wait) = quota.take(cooldown_scope_key(&ctx, *scope))
                {
                    let text = format_cooldown_wait(ctx.shared.cooldown_message.as_ref(), wait);
                    return ctx.reply_ephemeral(text).await;
                }
                handler(ctx).await
            })
        })
    }
}

impl Check {
    async fn run(&self, ctx: &CommandContext) -> Result<()> {
        match self {
            Self::GuildOnly => ctx.require_guild().map(|_| ()),
            Self::NsfwOnly => ctx.require_nsfw(),
            Self::UserPermissions(p) => ctx.require_user_perm(*p),
            Self::BotPermissions(p) => ctx.require_bot_perm(*p),
            Self::Role(role) => ctx.require_role(*role),
            Self::Entitlement(sku) => ctx.require_entitlement(*sku),
            Self::Owners(owners) => ctx.require_owner(owners),
            Self::Custom(check) => check(ctx.clone()).await,
        }
    }
}

struct Active {
    checks: Vec<Check>,
    cooldown: Option<(Quota, CooldownScope)>,
    concurrency: Option<(Slots, CooldownScope)>,
}

/// `uses` per window and key; the window starts with the first use.
struct Quota {
    uses: u32,
    per: Duration,
    state: Mutex<QuotaState>,
}

struct QuotaState {
    windows: HashMap<u64, (Instant, u32)>,
    /// Drop expired windows when the map reaches this size.
    prune_at: usize,
}

const PRUNE_MIN: usize = 1024;

impl Quota {
    fn new(uses: u32, per: Duration) -> Self {
        Self {
            uses,
            per,
            state: Mutex::new(QuotaState {
                windows: HashMap::new(),
                prune_at: PRUNE_MIN,
            }),
        }
    }

    /// Count one use; the time to wait if none is left.
    fn take(&self, key: u64) -> Option<Duration> {
        let now = Instant::now();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.windows.len() >= state.prune_at {
            state
                .windows
                .retain(|_, (start, _)| now.duration_since(*start) < self.per);
            state.prune_at = (state.windows.len() * 2).max(PRUNE_MIN);
        }
        let (start, used) = state.windows.entry(key).or_insert((now, 0));
        let elapsed = now.duration_since(*start);
        if elapsed >= self.per {
            (*start, *used) = (now, 0);
        }
        if *used >= self.uses {
            return Some(self.per.saturating_sub(elapsed));
        }
        *used += 1;
        None
    }
}

/// Counts running handlers per key.
struct Slots {
    max: u32,
    running: Mutex<HashMap<u64, u32>>,
}

/// Frees its slot when dropped, also after a panic.
struct Slot<'a> {
    slots: &'a Slots,
    key: u64,
}

impl Slots {
    fn new(max: u32) -> Self {
        Self {
            max,
            running: Mutex::new(HashMap::new()),
        }
    }

    fn take(&self, key: u64) -> Option<Slot<'_>> {
        let mut running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        let count = running.entry(key).or_insert(0);
        if *count >= self.max {
            return None;
        }
        *count += 1;
        Some(Slot { slots: self, key })
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut running = self
            .slots
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = running.get_mut(&self.key) {
            *count -= 1;
            if *count == 0 {
                running.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn quota_refills_after_the_window_and_is_per_key() {
        let quota = Quota::new(2, Duration::from_secs(10));
        assert_eq!(quota.take(1), None);
        tokio::time::advance(Duration::from_secs(4)).await;
        assert_eq!(quota.take(1), None);
        assert_eq!(quota.take(1), Some(Duration::from_secs(6)));
        assert_eq!(quota.take(2), None);
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(quota.take(1), None);
    }

    #[tokio::test(start_paused = true)]
    async fn quota_forgets_expired_keys() {
        let quota = Quota::new(1, Duration::from_secs(1));
        for key in 0..PRUNE_MIN as u64 {
            quota.take(key);
        }
        tokio::time::advance(Duration::from_secs(2)).await;
        quota.take(u64::MAX);
        assert_eq!(quota.state.lock().unwrap().windows.len(), 1);
    }

    #[test]
    fn slots_are_freed_on_drop() {
        let slots = Slots::new(1);
        let slot = slots.take(1);
        assert!(slot.is_some());
        assert!(slots.take(1).is_none());
        assert!(slots.take(2).is_some());
        drop(slot);
        assert!(slots.take(1).is_some());
        assert!(slots.running.lock().unwrap().is_empty());
    }
}
