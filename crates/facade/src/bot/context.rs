//! Handler contexts: what a handler gets and how it answers.

use std::fmt;
use std::future::Future;
use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use cordex_gateway::{ShardId, ShardManager};
use cordex_http::Client;
use cordex_interactions::handle::ResponseState;
use cordex_interactions::options::ResolvedUser;
use cordex_interactions::{Choice, CommandOptions, InteractionHandle, Modal, Reply};
use cordex_model::gateway::event::{Event, MessageReactionAdd, Ready};
use cordex_model::id::Id;
use cordex_model::id::marker::{ChannelMarker, GuildMarker, MessageMarker, UserMarker};
use cordex_model::interaction::{
    CommandData, CommandOptionValue, Interaction, InteractionData, InteractionType,
    MessageComponentData, ModalSubmitData, SubmittedComponent, SubmittedValue,
};
use cordex_model::message::Attachment;
use cordex_model::{Channel, Message, Role, User};

use super::Shared;
use crate::Result;

/// Shared part of every handler context: REST client, shards, cache.
///
/// Every specific context (`CommandContext`, `MessageContext`, …)
/// dereferences to this, so `ctx.http()` works everywhere.
#[derive(Clone)]
pub struct Context {
    pub(super) shared: Arc<Shared>,
    pub(super) shard: ShardId,
}

impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field("shard", &self.shard)
            .finish_non_exhaustive()
    }
}

impl Context {
    /// REST client for everything the contexts do not wrap.
    pub fn http(&self) -> &Client {
        &self.shared.http
    }

    /// The shard manager (latency, status, restarts).
    pub fn shards(&self) -> Arc<ShardManager> {
        self.shared.manager()
    }

    /// Shard that received the event.
    pub fn shard(&self) -> ShardId {
        self.shard
    }

    /// The bot's own user id (known after the first `READY`).
    pub fn current_user_id(&self) -> Option<Id<UserMarker>> {
        self.shared.me.get().copied()
    }

    /// Shared state registered with [`Bot::data`](super::Bot::data).
    pub fn data<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.shared
            .data
            .get(&std::any::TypeId::of::<T>())
            .and_then(|value| value.downcast_ref::<T>())
    }

    /// Send a message (plain text, embed, or Components V2 [`Reply`]) to
    /// `channel`.
    pub async fn send(
        &self,
        channel: Id<ChannelMarker>,
        message: impl Into<Reply>,
    ) -> Result<Message> {
        let reply = message.into();
        let mut req = self.http().create_message(channel);
        if let Some(content) = reply.content_ref() {
            req = req.content(content.to_owned())?;
        }
        if !reply.embeds_ref().is_empty() {
            req = req.embeds(reply.embeds_ref().to_vec())?;
        }
        let mut flags = reply.flags_value();
        if let Some(components) = reply.components_ref() {
            if cordex_model::component::needs_components_v2(components) {
                flags |= cordex_model::message::MessageFlags::IS_COMPONENTS_V2;
            }
            req = req.components(components.to_vec());
        }
        if let Some(mentions) = reply.allowed_mentions_ref() {
            req = req.allowed_mentions(mentions.clone());
        }
        if !flags.is_empty() {
            req = req.flags(flags);
        }
        if reply.is_tts() {
            req = req.tts(true);
        }
        Ok(req.await?)
    }

    /// Open a DM channel with `user` and send a message (plain text, embed, or
    /// Components V2 [`Reply`]).
    pub async fn dm(&self, user: Id<UserMarker>, message: impl Into<Reply>) -> Result<Message> {
        let channel = self.http().create_dm(user).await?;
        self.send(channel.id, message).await
    }

    /// Fetch a guild: returns the cached entry if the cache is enabled and
    /// holds it, otherwise falls back to REST (`GET /guilds/{id}`).
    ///
    /// When [`CacheConfig::write_through`](cordex_cache::CacheConfig::write_through)
    /// is enabled, the fetched guild is stored back into the cache.
    pub async fn get_guild(&self, guild: Id<GuildMarker>) -> Result<cordex_model::Guild> {
        #[cfg(feature = "cache")]
        if let Some(cached) = self.cache().and_then(|c| c.guild(guild)) {
            return Ok((*cached).clone());
        }
        let fetched = self.http().get_guild(guild).await?;
        #[cfg(feature = "cache")]
        if let Some(cache) = self.cache()
            && cache.config().is_write_through()
        {
            cache.insert_guild(fetched.clone());
        }
        Ok(fetched)
    }

    /// Fetch a channel or thread: returns the cached entry if the cache is
    /// enabled and holds it, otherwise falls back to REST (`GET /channels/{id}`).
    ///
    /// When [`CacheConfig::write_through`](cordex_cache::CacheConfig::write_through)
    /// is enabled, the fetched channel is stored back into the cache.
    pub async fn get_channel(&self, channel: Id<ChannelMarker>) -> Result<Channel> {
        #[cfg(feature = "cache")]
        if let Some(cached) = self
            .cache()
            .and_then(|c| c.channel(channel).or_else(|| c.thread(channel)))
        {
            return Ok((*cached).clone());
        }
        let fetched = self.http().get_channel(channel).await?;
        #[cfg(feature = "cache")]
        if let Some(cache) = self.cache()
            && cache.config().is_write_through()
        {
            cache.insert_channel(fetched.clone());
        }
        Ok(fetched)
    }

    /// Fetch a guild member: returns the cached entry if the cache is enabled
    /// and holds it, otherwise falls back to REST (`GET /guilds/{g}/members/{u}`).
    ///
    /// When [`CacheConfig::write_through`](cordex_cache::CacheConfig::write_through)
    /// is enabled, the fetched member is stored back into the cache.
    pub async fn get_member(
        &self,
        guild: Id<GuildMarker>,
        user: Id<UserMarker>,
    ) -> Result<cordex_model::Member> {
        #[cfg(feature = "cache")]
        if let Some(cached) = self.cache().and_then(|c| c.member(guild, user)) {
            return Ok((*cached).clone());
        }
        let fetched = self.http().get_guild_member(guild, user).await?;
        #[cfg(feature = "cache")]
        if let Some(cache) = self.cache()
            && cache.config().is_write_through()
        {
            cache.insert_members(guild, [fetched.clone()]);
        }
        Ok(fetched)
    }

    /// Fetch a user: returns the cached entry if the cache is enabled and
    /// holds it, otherwise falls back to REST (`GET /users/{id}`).
    ///
    /// When [`CacheConfig::write_through`](cordex_cache::CacheConfig::write_through)
    /// is enabled, the fetched user is stored back into the cache.
    pub async fn get_user(&self, user: Id<UserMarker>) -> Result<User> {
        #[cfg(feature = "cache")]
        if let Some(cached) = self.cache().and_then(|c| c.user(user)) {
            return Ok((*cached).clone());
        }
        let fetched = self.http().user(user).await?;
        #[cfg(feature = "cache")]
        if let Some(cache) = self.cache()
            && cache.config().is_write_through()
        {
            cache.insert_user(fetched.clone());
        }
        Ok(fetched)
    }

    /// Point-in-time health and diagnostics snapshot (shard states, latencies,
    /// standby waiters, HTTP counters, and optional cache sizes).
    pub fn health_snapshot(&self) -> super::HealthSnapshot {
        let shards = self
            .shards()
            .status()
            .into_iter()
            .map(|s| super::ShardHealth {
                id: s.id.number(),
                state: s.state,
                latency_ms: s
                    .latency
                    .latest
                    .and_then(|d| u64::try_from(d.as_millis()).ok()),
                last_heartbeat_ack_ms: s
                    .last_heartbeat_ack
                    .and_then(|d| u64::try_from(d.as_millis()).ok()),
                reconnect_count: s.reconnect_count,
                guild_count: s.guild_count,
            })
            .collect();
        let http_metrics = self.http().metrics();
        super::HealthSnapshot {
            shards,
            standby_waiters: self.shared.standby.len(),
            http_requests: http_metrics.requests,
            http_rate_limited: http_metrics.rate_limited_user + http_metrics.rate_limited_global,
            #[cfg(feature = "cache")]
            cache: self.cache().map(|c| {
                let st = c.stats();
                super::CacheHealth {
                    guilds: st.guilds,
                    channels: st.channels,
                    threads: st.threads,
                    users: st.users,
                    members: st.members,
                    messages: st.messages,
                }
            }),
        }
    }

    /// Sync guild slash/context commands with Discord, skipping the bulk
    /// overwrite when Discord already has identical definitions. Returns
    /// `Ok(true)` if an overwrite was sent, or `Ok(false)` if unchanged.
    pub async fn sync_guild_commands(
        &self,
        application: Id<cordex_model::id::marker::ApplicationMarker>,
        guild: Id<GuildMarker>,
        commands: &[cordex_interactions::Command],
    ) -> Result<bool> {
        let route = cordex_http::Route::raw(
            "/applications/{application_id}/guilds/{guild_id}/commands",
            (application, guild),
        );
        if let Ok(remote) = self
            .http()
            .get(route)
            .send_json::<Vec<serde_json::Value>>()
            .await
        {
            let local: Vec<serde_json::Value> = commands
                .iter()
                .filter_map(|c| serde_json::to_value(c).ok())
                .collect();
            if local.len() == commands.len() && super::sync::commands_match(&local, &remote) {
                return Ok(false);
            }
        }
        self.http()
            .bulk_overwrite_guild_commands(application, guild, commands.iter().cloned())
            .await?;
        Ok(true)
    }

    /// The cache, if the bot was built with [`Bot::cache`](super::Bot::cache).
    #[cfg(feature = "cache")]
    pub fn cache(&self) -> Option<&cordex_cache::InMemoryCache> {
        self.shared.cache.as_deref()
    }

    /// The voice signaling manager, if the bot was built with
    /// [`Bot::voice`](super::Bot::voice).
    #[cfg(feature = "voice")]
    pub fn voice(&self) -> Option<&cordex_voice::VoiceManager> {
        self.shared.voice.as_deref()
    }

    /// Wait for the next event matching `pred`, or `None` after `timeout`.
    ///
    /// Only events the bot parses arrive here: those of registered handlers,
    /// the cache, and [`Bot::parse_events`](super::Bot::parse_events). Their
    /// intents must be on too ([`Bot::intents`](super::Bot::intents)),
    /// otherwise the wait simply times out.
    pub async fn wait_for<F>(&self, timeout: Duration, pred: F) -> Option<Event>
    where
        F: Fn(&Event) -> bool + Send + Sync + 'static,
    {
        self.shared.standby.wait_for(timeout, pred).await
    }

    /// Wait for a button press or select on `message_id`, answerable like in
    /// an `on_component` handler (`ctx.update(..)`, `ctx.reply(..)`). The
    /// interaction is not passed to `on_component` handlers as well.
    /// `INTERACTION_CREATE` is parsed when any command or component handler
    /// is registered (or via [`Bot::parse_events`](super::Bot::parse_events)).
    pub async fn wait_for_button(
        &self,
        message_id: Id<MessageMarker>,
        timeout: Duration,
    ) -> Option<ComponentContext> {
        let event = self.wait_for(timeout, component_on(message_id)).await?;
        self.component_context(event)
    }

    /// Wait for a modal submission with `custom_id`, answerable like in an
    /// `on_modal` handler (`ctx.reply(..)`, `ctx.value(..)`). The interaction
    /// is not passed to `on_modal` handlers as well.
    pub async fn wait_for_modal(
        &self,
        custom_id: impl Into<String>,
        timeout: Duration,
    ) -> Option<ModalContext> {
        let target = custom_id.into();
        let event = self
            .wait_for(timeout, move |event| match event {
                Event::InteractionCreate(i) => {
                    i.kind == InteractionType::ModalSubmit
                        && matches!(
                            i.data.as_ref(),
                            Some(InteractionData::ModalSubmit(d)) if d.custom_id.as_ref() == target
                        )
                }
                _ => false,
            })
            .await?;
        self.modal_context(event)
    }

    /// All button presses and selects on `message_id` until `timeout`
    /// (counted from now) or until the returned value is dropped, e.g. for
    /// polls or paging. Each click is answerable like in `on_component`
    /// and is not passed to `on_component` handlers. Buffers up to
    /// [`STANDBY_STREAM_CAPACITY`](cordex_gateway::STANDBY_STREAM_CAPACITY)
    /// clicks.
    ///
    /// ```no_run
    /// # use std::time::Duration;
    /// # use cordex::prelude::*;
    /// # async fn poll(ctx: CommandContext, message: Message) -> cordex::Result<()> {
    /// let mut clicks = ctx.button_clicks(message.id, Duration::from_secs(60));
    /// while let Some(click) = clicks.next().await {
    ///     click.reply_ephemeral("Vote counted").await?;
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn button_clicks(&self, message_id: Id<MessageMarker>, timeout: Duration) -> ButtonClicks {
        ButtonClicks {
            ctx: self.clone(),
            events: self
                .shared
                .standby
                .wait_for_stream(component_on(message_id)),
            deadline: Some(tokio::time::Instant::now() + timeout),
            idle: None,
            max: None,
            collected: 0,
            filter: None,
            end_reason: None,
            stopped: false,
        }
    }

    /// Forward an existing message into `destination_channel_id`.
    pub async fn forward_message(
        &self,
        destination_channel_id: Id<ChannelMarker>,
        source_channel_id: Id<ChannelMarker>,
        message_id: Id<MessageMarker>,
    ) -> Result<Message> {
        Ok(self
            .http()
            .forward_message(destination_channel_id, source_channel_id, message_id)
            .await?)
    }

    /// Keep Discord's "bot is typing…" indicator active in `channel_id` until
    /// the returned [`Typing`](cordex_http::Typing) guard is dropped.
    pub fn start_typing(&self, channel_id: Id<ChannelMarker>) -> cordex_http::Typing {
        self.http().start_typing(channel_id)
    }

    /// Update the bot's presence on the shard that delivered this event.
    pub async fn set_presence(
        &self,
        presence: &cordex_model::gateway::presence::UpdatePresence,
    ) -> Result<()> {
        if let Some(shard) = self.shared.manager().shard(self.shard.number()) {
            shard.update_presence(presence).await?;
        }
        Ok(())
    }

    /// `ComponentContext` for a component interaction event.
    fn component_context(&self, event: Event) -> Option<ComponentContext> {
        let Event::InteractionCreate(mut interaction) = event else {
            return None;
        };
        let Some(InteractionData::MessageComponent(data)) = interaction.data.take() else {
            return None;
        };
        let handle = InteractionHandle::new(self.shared.http.clone(), &interaction);
        Some(ComponentContext {
            ctx: self.clone(),
            interaction,
            data,
            handle,
            matched_tail: Box::from(""),
            params: Box::from([]),
        })
    }

    /// `ModalContext` for a modal submit interaction event.
    fn modal_context(&self, event: Event) -> Option<ModalContext> {
        let Event::InteractionCreate(mut interaction) = event else {
            return None;
        };
        let Some(InteractionData::ModalSubmit(data)) = interaction.data.take() else {
            return None;
        };
        let handle = InteractionHandle::new(self.shared.http.clone(), &interaction);
        Some(ModalContext {
            ctx: self.clone(),
            interaction,
            data,
            handle,
            matched_tail: Box::from(""),
            params: Box::from([]),
        })
    }

    /// Wait for a message in `channel` matching `pred`. Needs
    /// `MESSAGE_CREATE` parsed (an `on_message` handler or
    /// [`Bot::parse_events`](super::Bot::parse_events)) and the message
    /// intents.
    pub async fn wait_for_message<F>(
        &self,
        channel: Id<ChannelMarker>,
        timeout: Duration,
        pred: F,
    ) -> Option<Message>
    where
        F: Fn(&Message) -> bool + Send + Sync + 'static,
    {
        match self
            .wait_for(timeout, move |event| match event {
                Event::MessageCreate(m) => m.channel_id == channel && pred(m),
                _ => false,
            })
            .await
        {
            Some(Event::MessageCreate(m)) => Some(*m),
            _ => None,
        }
    }

    /// Wait for a reaction on `message_id`. Needs `MESSAGE_REACTION_ADD`
    /// Wait for the first reaction added to `message_id` within `timeout`.
    ///
    /// Needs `EventFlags::MESSAGE_REACTION_ADD` parsed
    /// ([`Bot::parse_events`](super::Bot::parse_events)) and the
    /// `GUILD_MESSAGE_REACTIONS` / `DIRECT_MESSAGE_REACTIONS` intents.
    pub async fn wait_for_reaction(
        &self,
        message_id: Id<MessageMarker>,
        timeout: Duration,
    ) -> Option<MessageReactionAdd> {
        match self
            .wait_for(timeout, move |event| match event {
                Event::MessageReactionAdd(r) => r.message_id == message_id,
                _ => false,
            })
            .await
        {
            Some(Event::MessageReactionAdd(r)) => Some(*r),
            _ => None,
        }
    }

    /// Collect select-menu interactions on `message_id` until `timeout` expires,
    /// an optional `idle_timeout` elapses, or `max` items are collected.
    #[must_use]
    pub fn collect_selects(
        &self,
        message_id: Id<MessageMarker>,
        timeout: Duration,
    ) -> EventCollector<ComponentContext> {
        let events = self
            .shared
            .standby
            .wait_for_stream(move |event| match event {
                Event::InteractionCreate(i) => {
                    i.kind == InteractionType::MessageComponent
                        && i.message.as_ref().is_some_and(|m| m.id == message_id)
                        && matches!(
                            i.data.as_ref(),
                            Some(cordex_model::interaction::InteractionData::MessageComponent(c))
                                if matches!(c.component_type, 3 | 5 | 6 | 7 | 8)
                        )
                }
                _ => false,
            });
        let ctx = self.clone();
        EventCollector::new(
            events,
            Some(tokio::time::Instant::now() + timeout),
            move |ev| ctx.component_context(ev),
        )
    }

    /// Collect messages in `channel_id` until `timeout` expires, an optional
    /// `idle_timeout` elapses, or `max` messages are collected.
    ///
    /// Needs `GUILD_MESSAGES` / `DIRECT_MESSAGES` (and `MESSAGE_CONTENT` if
    /// reading message text).
    #[must_use]
    pub fn collect_messages(
        &self,
        channel_id: Id<ChannelMarker>,
        timeout: Duration,
    ) -> EventCollector<Message> {
        let events = self
            .shared
            .standby
            .wait_for_stream(move |event| match event {
                Event::MessageCreate(m) => m.channel_id == channel_id,
                _ => false,
            });
        EventCollector::new(
            events,
            Some(tokio::time::Instant::now() + timeout),
            |ev| match ev {
                Event::MessageCreate(m) => Some(*m),
                _ => None,
            },
        )
    }

    /// Collect reactions added to `message_id` until `timeout` expires, an
    /// optional `idle_timeout` elapses, or `max` reactions are collected.
    ///
    /// Needs `GUILD_MESSAGE_REACTIONS` / `DIRECT_MESSAGE_REACTIONS` intents.
    #[must_use]
    pub fn collect_reactions(
        &self,
        message_id: Id<MessageMarker>,
        timeout: Duration,
    ) -> EventCollector<MessageReactionAdd> {
        let events = self
            .shared
            .standby
            .wait_for_stream(move |event| match event {
                Event::MessageReactionAdd(r) => r.message_id == message_id,
                _ => false,
            });
        EventCollector::new(
            events,
            Some(tokio::time::Instant::now() + timeout),
            |ev| match ev {
                Event::MessageReactionAdd(r) => Some(*r),
                _ => None,
            },
        )
    }
}

/// `reply` with one more row below its own components.
pub(super) fn with_row(reply: Reply, row: cordex_model::component::ActionRow) -> Reply {
    let mut components = reply.components_ref().unwrap_or_default().to_vec();
    components.push(row.into());
    reply.components(components)
}

/// Filter for component interactions on one message.
fn component_on(message_id: Id<MessageMarker>) -> impl Fn(&Event) -> bool + Send + Sync + 'static {
    move |event| match event {
        Event::InteractionCreate(i) => {
            i.kind == InteractionType::MessageComponent
                && i.message.as_ref().is_some_and(|m| m.id == message_id)
        }
        _ => false,
    }
}

impl Context {
    /// Clicks on components of `message_id` whose `custom_id` starts with
    /// `prefix`; other components of the message reach their own handlers.
    pub(super) fn clicks_with_prefix(
        &self,
        message_id: Id<MessageMarker>,
        prefix: &'static str,
        deadline: Option<Duration>,
        idle: Option<Duration>,
    ) -> ButtonClicks {
        let on_message = component_on(message_id);
        ButtonClicks {
            ctx: self.clone(),
            events: self.shared.standby.wait_for_stream(move |event| {
                on_message(event)
                    && matches!(
                        event,
                        Event::InteractionCreate(i) if matches!(
                            i.data.as_ref(),
                            Some(InteractionData::MessageComponent(c))
                                if c.custom_id.starts_with(prefix)
                        )
                    )
            }),
            deadline: deadline.map(|d| tokio::time::Instant::now() + d),
            idle,
            max: None,
            collected: 0,
            filter: None,
            end_reason: None,
            stopped: false,
        }
    }
}

/// Why a collector stream (such as [`ButtonClicks`]) ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CollectorEndReason {
    /// The overall timeout expired.
    Timeout,
    /// No matching interaction arrived within the sliding idle timeout.
    Idle,
    /// The configured maximum number of collected interactions was reached.
    Limit,
    /// [`ButtonClicks::stop`] was called explicitly.
    Stopped,
    /// The underlying gateway event channel closed.
    Closed,
}

type ComponentFilter = Box<dyn Fn(&ComponentContext) -> bool + Send>;

/// Clicks on one message, from [`Context::button_clicks`].
pub struct ButtonClicks {
    ctx: Context,
    events: tokio::sync::mpsc::Receiver<Event>,
    deadline: Option<tokio::time::Instant>,
    idle: Option<Duration>,
    max: Option<usize>,
    collected: usize,
    filter: Option<ComponentFilter>,
    end_reason: Option<CollectorEndReason>,
    stopped: bool,
}

impl fmt::Debug for ButtonClicks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ButtonClicks")
            .field("collected", &self.collected)
            .field("max", &self.max)
            .field("end_reason", &self.end_reason)
            .finish_non_exhaustive()
    }
}

impl ButtonClicks {
    /// Also stop the stream when no click arrives for `timeout` (sliding idle
    /// timeout, reset on every received click).
    #[must_use]
    pub fn idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle = Some(timeout);
        self
    }

    /// Stop automatically after collecting `limit` matching clicks.
    #[must_use]
    pub fn max(mut self, limit: usize) -> Self {
        self.max = Some(limit);
        self
    }

    /// Only yield clicks for which `predicate` returns `true`.
    ///
    /// Rejected clicks do not count toward [`max`](Self::max).
    #[must_use]
    pub fn filter<F>(mut self, predicate: F) -> Self
    where
        F: Fn(&ComponentContext) -> bool + Send + 'static,
    {
        self.filter = Some(Box::new(predicate));
        self
    }

    /// Number of matching clicks yielded so far.
    pub fn collected(&self) -> usize {
        self.collected
    }

    /// Why this collector ended, or `None` while it is still active.
    pub fn end_reason(&self) -> Option<CollectorEndReason> {
        self.end_reason
    }

    /// Stop listening immediately; further calls to [`next`](Self::next)
    /// return `None`.
    pub fn stop(&mut self) {
        self.stopped = true;
        if self.end_reason.is_none() {
            self.end_reason = Some(CollectorEndReason::Stopped);
        }
        self.events.close();
    }

    /// The next click, or `None` once the timeout/idle/limit has been reached
    /// or [`stop`](Self::stop) was called.
    pub async fn next(&mut self) -> Option<ComponentContext> {
        if self.stopped {
            return None;
        }
        if self.max.is_some_and(|limit| self.collected >= limit) {
            self.stopped = true;
            self.end_reason = Some(CollectorEndReason::Limit);
            self.events.close();
            return None;
        }
        let idle_deadline = self.idle.map(|d| tokio::time::Instant::now() + d);
        loop {
            let (until, is_idle) = match (self.deadline, idle_deadline) {
                (Some(a), Some(b)) if b < a => (Some(b), true),
                (Some(a), _) => (Some(a), false),
                (None, Some(b)) => (Some(b), true),
                (None, None) => (None, false),
            };
            let event = match until {
                Some(at) => match tokio::time::timeout_at(at, self.events.recv()).await {
                    Ok(Some(ev)) => ev,
                    Ok(None) => {
                        self.stopped = true;
                        self.end_reason = Some(CollectorEndReason::Closed);
                        return None;
                    }
                    Err(_) => {
                        self.stopped = true;
                        self.end_reason = Some(if is_idle {
                            CollectorEndReason::Idle
                        } else {
                            CollectorEndReason::Timeout
                        });
                        self.events.close();
                        return None;
                    }
                },
                None => {
                    if let Some(ev) = self.events.recv().await {
                        ev
                    } else {
                        self.stopped = true;
                        self.end_reason = Some(CollectorEndReason::Closed);
                        return None;
                    }
                }
            };
            if let Some(click) = self.ctx.component_context(event) {
                if self.filter.as_ref().is_some_and(|f| !f(&click)) {
                    continue;
                }
                self.collected += 1;
                return Some(click);
            }
        }
    }
}

type ItemFilter<T> = Box<dyn Fn(&T) -> bool + Send>;
type EventMapper<T> = Box<dyn Fn(Event) -> Option<T> + Send>;

/// Generic multi-event collector backed by [`Standby`](cordex_gateway::Standby).
///
/// Returned by [`Context::collect_selects`], [`Context::collect_messages`], and
/// [`Context::collect_reactions`].
pub struct EventCollector<T> {
    events: tokio::sync::mpsc::Receiver<Event>,
    map: EventMapper<T>,
    deadline: Option<tokio::time::Instant>,
    idle: Option<Duration>,
    max: Option<usize>,
    collected: usize,
    filter: Option<ItemFilter<T>>,
    end_reason: Option<CollectorEndReason>,
    stopped: bool,
}

impl<T> fmt::Debug for EventCollector<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventCollector")
            .field("collected", &self.collected)
            .field("max", &self.max)
            .field("end_reason", &self.end_reason)
            .finish_non_exhaustive()
    }
}

impl<T> EventCollector<T> {
    pub(crate) fn new<M>(
        events: tokio::sync::mpsc::Receiver<Event>,
        deadline: Option<tokio::time::Instant>,
        map: M,
    ) -> Self
    where
        M: Fn(Event) -> Option<T> + Send + 'static,
    {
        Self {
            events,
            map: Box::new(map),
            deadline,
            idle: None,
            max: None,
            collected: 0,
            filter: None,
            end_reason: None,
            stopped: false,
        }
    }

    /// Also stop the collector when no matching item arrives for `timeout`.
    #[must_use]
    pub fn idle_timeout(mut self, timeout: Duration) -> Self {
        self.idle = Some(timeout);
        self
    }

    /// Stop automatically after collecting `limit` matching items.
    #[must_use]
    pub fn max(mut self, limit: usize) -> Self {
        self.max = Some(limit);
        self
    }

    /// Only yield items for which `predicate` returns `true`.
    ///
    /// Rejected items do not count toward [`max`](Self::max) and do not reset
    /// [`idle_timeout`](Self::idle_timeout).
    #[must_use]
    pub fn filter<F>(mut self, predicate: F) -> Self
    where
        F: Fn(&T) -> bool + Send + 'static,
    {
        self.filter = Some(Box::new(predicate));
        self
    }

    /// Number of matching items yielded so far.
    #[must_use]
    pub fn collected(&self) -> usize {
        self.collected
    }

    /// Why this collector ended, or `None` while it is still active.
    #[must_use]
    pub fn end_reason(&self) -> Option<CollectorEndReason> {
        self.end_reason
    }

    /// Stop listening immediately; further calls to [`next`](Self::next)
    /// return `None`.
    pub fn stop(&mut self) {
        self.stopped = true;
        if self.end_reason.is_none() {
            self.end_reason = Some(CollectorEndReason::Stopped);
        }
        self.events.close();
    }

    /// Yield the next matching item, or `None` once the timeout/idle/limit has
    /// been reached or [`stop`](Self::stop) was called.
    pub async fn next(&mut self) -> Option<T> {
        if self.stopped {
            return None;
        }
        if self.max.is_some_and(|limit| self.collected >= limit) {
            self.stopped = true;
            self.end_reason = Some(CollectorEndReason::Limit);
            self.events.close();
            return None;
        }
        let idle_deadline = self.idle.map(|d| tokio::time::Instant::now() + d);
        loop {
            let (until, is_idle) = match (self.deadline, idle_deadline) {
                (Some(a), Some(b)) if b < a => (Some(b), true),
                (Some(a), _) => (Some(a), false),
                (None, Some(b)) => (Some(b), true),
                (None, None) => (None, false),
            };
            let event = match until {
                Some(at) => match tokio::time::timeout_at(at, self.events.recv()).await {
                    Ok(Some(ev)) => ev,
                    Ok(None) => {
                        self.stopped = true;
                        self.end_reason = Some(CollectorEndReason::Closed);
                        return None;
                    }
                    Err(_) => {
                        self.stopped = true;
                        self.end_reason = Some(if is_idle {
                            CollectorEndReason::Idle
                        } else {
                            CollectorEndReason::Timeout
                        });
                        self.events.close();
                        return None;
                    }
                },
                None => {
                    if let Some(ev) = self.events.recv().await {
                        ev
                    } else {
                        self.stopped = true;
                        self.end_reason = Some(CollectorEndReason::Closed);
                        return None;
                    }
                }
            };
            if let Some(item) = (self.map)(event) {
                if self.filter.as_ref().is_some_and(|f| !f(&item)) {
                    continue;
                }
                self.collected += 1;
                return Some(item);
            }
        }
    }
}

macro_rules! deref_context {
    ($($ty:ty),+) => {$(
        impl Deref for $ty {
            type Target = Context;
            fn deref(&self) -> &Context {
                &self.ctx
            }
        }
    )+};
}

deref_context!(
    CommandContext,
    AutocompleteContext,
    ComponentContext,
    ModalContext,
    MessageContext,
    ReadyContext,
    EventContext,
    InteractionErrorContext
);

/// Methods every interaction context shares (reply, defer, edit, …).
macro_rules! interaction_methods {
    ($($ty:ty),+) => {$(
        impl $ty {
            /// The full interaction (without its `data`, see the typed
            /// accessors).
            pub fn interaction(&self) -> &Interaction {
                &self.interaction
            }

            /// Low-level handle for anything not wrapped here.
            pub fn handle(&self) -> &InteractionHandle {
                &self.handle
            }

            /// User who triggered the interaction.
            pub fn user(&self) -> Option<&User> {
                self.interaction.author()
            }

            /// Guild the interaction came from (`None` in DMs).
            pub fn guild_id(&self) -> Option<Id<GuildMarker>> {
                self.interaction.guild_id
            }

            /// Channel the interaction came from.
            pub fn channel_id(&self) -> Option<Id<ChannelMarker>> {
                self.interaction.channel_id
            }

            /// Permissions the bot holds in the interaction's channel
            /// (precomputed by Discord; no cache or REST call needed).
            pub fn app_permissions(&self) -> cordex_model::Permissions {
                self.interaction.app_permissions
            }

            /// Permissions the invoking member holds in the interaction's
            /// channel (`None` in DMs; precomputed by Discord).
            pub fn member_permissions(&self) -> Option<cordex_model::Permissions> {
                self.interaction
                    .member
                    .as_ref()
                    .and_then(|m| m.permissions)
            }

            /// Whether the bot holds `permission` (or `ADMINISTRATOR`) in the
            /// interaction's channel.
            pub fn bot_can(&self, permission: cordex_model::Permissions) -> bool {
                let p = self.app_permissions();
                p.contains(cordex_model::Permissions::ADMINISTRATOR) || p.contains(permission)
            }

            /// Whether the invoking member holds `permission` (or
            /// `ADMINISTRATOR`) in the interaction's channel.
            pub fn user_can(&self, permission: cordex_model::Permissions) -> bool {
                self.member_permissions().is_some_and(|p| {
                    p.contains(cordex_model::Permissions::ADMINISTRATOR) || p.contains(permission)
                })
            }

            /// Return `Err(Error::MissingPermission)` unless the invoking user
            /// holds `permission` (or `ADMINISTRATOR`).
            pub fn require_user_perm(&self, permission: cordex_model::Permissions) -> Result<()> {
                if self.user_can(permission) {
                    Ok(())
                } else {
                    Err(crate::Error::MissingPermission {
                        permission,
                        actor: "user",
                    })
                }
            }

            /// Return `Err(Error::MissingPermission)` unless the bot holds
            /// `permission` (or `ADMINISTRATOR`).
            pub fn require_bot_perm(&self, permission: cordex_model::Permissions) -> Result<()> {
                if self.bot_can(permission) {
                    Ok(())
                } else {
                    Err(crate::Error::MissingPermission {
                        permission,
                        actor: "bot",
                    })
                }
            }

            /// Return the guild ID, or `Err(Error::GuildOnly)` if invoked in DMs.
            pub fn require_guild(&self) -> Result<Id<GuildMarker>> {
                self.guild_id().ok_or(crate::Error::GuildOnly)
            }

            /// Return `Err(Error::NsfwOnly)` unless the interaction's channel
            /// is marked as age-restricted (`nsfw == true`).
            pub fn require_nsfw(&self) -> Result<()> {
                let is_nsfw = self.interaction.channel.as_ref().is_some_and(|c| c.nsfw);
                if is_nsfw {
                    Ok(())
                } else {
                    Err(crate::Error::NsfwOnly)
                }
            }

            /// Return `Err(Error::MissingRole)` unless the invoking member
            /// holds `role_id`.
            pub fn require_role(&self, role_id: cordex_model::RoleId) -> Result<()> {
                let has_role = self
                    .interaction
                    .member
                    .as_ref()
                    .is_some_and(|m| m.roles.contains(&role_id));
                if has_role {
                    Ok(())
                } else {
                    Err(crate::Error::MissingRole(role_id))
                }
            }

            /// Return `Err(Error::MissingEntitlement)` unless the invoking user
            /// holds a non-deleted entitlement for `sku_id`.
            pub fn require_entitlement(
                &self,
                sku_id: cordex_model::id::Id<cordex_model::id::marker::SkuMarker>,
            ) -> Result<()> {
                let entitled = self
                    .interaction
                    .entitlements
                    .iter()
                    .any(|e| e.sku_id == sku_id && !e.deleted);
                if entitled {
                    Ok(())
                } else {
                    Err(crate::Error::MissingEntitlement(sku_id))
                }
            }

            /// Return `Err(Error::OwnerOnly)` unless the invoking user's ID is
            /// contained in `owners`.
            pub fn require_owner(&self, owners: &[cordex_model::UserId]) -> Result<()> {
                let is_owner = self.user().is_some_and(|u| owners.contains(&u.id));
                if is_owner {
                    Ok(())
                } else {
                    Err(crate::Error::OwnerOnly)
                }
            }

            /// Answer with a message. After a defer (also the automatic
            /// one) this edits the deferred response instead.
            pub async fn reply(&self, reply: impl Into<Reply>) -> Result<()> {
                Ok(self.handle.respond(reply).await?)
            }

            /// Answer with a message only the user sees.
            ///
            /// If the interaction was already deferred publicly (for
            /// example by auto-defer), Discord no longer allows an
            /// ephemeral answer; the text is then sent as an ephemeral
            /// follow-up and the "thinking" response is removed.
            pub async fn reply_ephemeral(&self, reply: impl Into<Reply>) -> Result<()> {
                let reply = reply.into().ephemeral();
                if self.handle.state().await == ResponseState::Deferred {
                    self.handle.followup(reply).await?;
                    // After `defer_update` the original is the user's message.
                    if !self.handle.is_update_deferred().await {
                        let _ = self.handle.delete_original().await;
                    }
                    return Ok(());
                }
                Ok(self.handle.respond(reply).await?)
            }

            /// Edit the response (after `reply` or a defer).
            pub async fn edit(&self, reply: impl Into<Reply>) -> Result<Message> {
                Ok(self.handle.edit(reply).await?)
            }

            /// Send another message (after `reply` or a defer).
            pub async fn followup(&self, reply: impl Into<Reply>) -> Result<Message> {
                Ok(self.handle.followup(reply).await?)
            }
        }
    )+};
}

interaction_methods!(
    CommandContext,
    ComponentContext,
    ModalContext,
    InteractionErrorContext
);

macro_rules! defer_methods {
    ($($ty:ty),+) => {$(
        impl $ty {
            /// Show "thinking…"; the answer follows with `reply`.
            pub async fn defer(&self) -> Result<()> {
                Ok(self.handle.defer().await?)
            }

            /// Like [`defer`](Self::defer), but the answer is ephemeral.
            pub async fn defer_ephemeral(&self) -> Result<()> {
                Ok(self.handle.defer_ephemeral().await?)
            }
        }
    )+};
}

defer_methods!(CommandContext, ModalContext);

macro_rules! modal_method {
    ($($ty:ty),+) => {$(
        impl $ty {
            /// Open a [`Modal`]; its submit goes to
            /// [`Bot::on_modal`](super::Bot::on_modal) with the same
            /// `custom_id`. Must be the first answer (not after a defer).
            pub async fn modal(&self, modal: Modal) -> Result<()> {
                Ok(self.handle.show_modal(modal).await?)
            }

            /// Open `modal` and wait inline for the invoking user to submit it
            /// (up to `timeout`), returning `Ok(None)` if they cancel or time
            /// out. The submit is consumed here and is not delivered to
            /// [`Bot::on_modal`](super::Bot::on_modal) handlers.
            ///
            /// Must be the first answer (not after a defer).
            pub async fn ask_modal(
                &self,
                modal: Modal,
                timeout: Duration,
            ) -> Result<Option<ModalContext>> {
                let target: Box<str> = modal.custom_id().into();
                let author = self.user().map(|u| u.id);
                // Subscribe before sending the modal so fast submits cannot race.
                let mut stream = self.shared.standby.wait_for_stream(move |event| match event {
                    Event::InteractionCreate(i) => {
                        i.kind == InteractionType::ModalSubmit
                            && author.is_none_or(|id| i.author().is_some_and(|u| u.id == id))
                            && matches!(
                                i.data.as_ref(),
                                Some(InteractionData::ModalSubmit(d)) if d.custom_id.as_ref() == &*target
                            )
                    }
                    _ => false,
                });
                self.handle.show_modal(modal).await?;
                let received = tokio::time::timeout(timeout, stream.recv()).await.ok().flatten();
                Ok(received.and_then(|event| self.modal_context(event)))
            }
        }
    )+};
}

modal_method!(CommandContext, ComponentContext);

/// A slash, user or message command.
#[derive(Clone)]
pub struct CommandContext {
    pub(super) ctx: Context,
    pub(super) interaction: Box<Interaction>,
    pub(super) data: CommandData,
    pub(super) handle: InteractionHandle,
}

impl fmt::Debug for CommandContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandContext")
            .field("command", &self.data.name)
            .finish_non_exhaustive()
    }
}

impl CommandContext {
    /// Command name.
    pub fn name(&self) -> &str {
        &self.data.name
    }

    /// All options, for the rarer types and optional ones
    /// (`ctx.options().string_opt("x")?`).
    pub fn options(&self) -> CommandOptions<'_> {
        CommandOptions::new(&self.data)
    }

    /// Path of the invoked subcommand (`["group", "sub"]`), empty without.
    pub fn subcommand(&self) -> Vec<&str> {
        self.options().subcommand()
    }

    /// Subcommand group name when invoked as `/cmd <group> <sub>`, `None`
    /// otherwise.
    pub fn subcommand_group(&self) -> Option<&str> {
        let sub = self.subcommand();
        (sub.len() == 2).then(|| sub[0])
    }

    /// Leaf subcommand name (`"add"` for both `/role add` and `/role mod add`),
    /// `None` without a subcommand.
    pub fn subcommand_name(&self) -> Option<&str> {
        self.subcommand().last().copied()
    }

    /// Space-joined subcommand path (`""`, `"add"`, or `"mod add"`).
    pub fn subcommand_path(&self) -> String {
        self.subcommand().join(" ")
    }

    /// Required string option.
    pub fn string_option(&self, name: &str) -> Result<&str> {
        Ok(self.options().string(name)?)
    }

    /// Required integer option.
    pub fn integer_option(&self, name: &str) -> Result<i64> {
        Ok(self.options().integer(name)?)
    }

    /// Required number option.
    pub fn number_option(&self, name: &str) -> Result<f64> {
        Ok(self.options().number(name)?)
    }

    /// Optional boolean option (`false` when not given).
    pub fn boolean_option(&self, name: &str) -> Result<bool> {
        Ok(self.options().boolean_opt(name)?.unwrap_or(false))
    }

    /// Required user option.
    pub fn user_option(&self, name: &str) -> Result<&User> {
        Ok(self.options().user(name)?.user)
    }

    /// Required user option with the member data (in guilds).
    pub fn member_option(&self, name: &str) -> Result<ResolvedUser<'_>> {
        Ok(self.options().user(name)?)
    }

    /// Required role option.
    pub fn role_option(&self, name: &str) -> Result<&Role> {
        Ok(self.options().role(name)?)
    }

    /// Required channel option.
    pub fn channel_option(&self, name: &str) -> Result<&Channel> {
        Ok(self.options().channel(name)?)
    }

    /// Required attachment option.
    pub fn attachment_option(&self, name: &str) -> Result<&Attachment> {
        Ok(self.options().attachment(name)?)
    }

    /// Optional string option (`None` when not given).
    pub fn string_option_opt(&self, name: &str) -> Result<Option<&str>> {
        Ok(self.options().string_opt(name)?)
    }

    /// Optional integer option (`None` when not given).
    pub fn integer_option_opt(&self, name: &str) -> Result<Option<i64>> {
        Ok(self.options().integer_opt(name)?)
    }

    /// Optional number option (`None` when not given).
    pub fn number_option_opt(&self, name: &str) -> Result<Option<f64>> {
        Ok(self.options().number_opt(name)?)
    }

    /// Optional boolean option (`None` when not given).
    pub fn boolean_option_opt(&self, name: &str) -> Result<Option<bool>> {
        Ok(self.options().boolean_opt(name)?)
    }

    /// Optional user option (`None` when not given).
    pub fn user_option_opt(&self, name: &str) -> Result<Option<&User>> {
        Ok(self.options().user_opt(name)?.map(|u| u.user))
    }

    /// Optional user option with member data (`None` when not given).
    pub fn member_option_opt(&self, name: &str) -> Result<Option<ResolvedUser<'_>>> {
        Ok(self.options().user_opt(name)?)
    }

    /// Optional role option (`None` when not given).
    pub fn role_option_opt(&self, name: &str) -> Result<Option<&Role>> {
        Ok(self.options().role_opt(name)?)
    }

    /// Optional channel option (`None` when not given).
    pub fn channel_option_opt(&self, name: &str) -> Result<Option<&Channel>> {
        Ok(self.options().channel_opt(name)?)
    }

    /// Optional attachment option (`None` when not given).
    pub fn attachment_option_opt(&self, name: &str) -> Result<Option<&Attachment>> {
        Ok(self.options().attachment_opt(name)?)
    }

    /// Optional string option.
    pub fn string_opt(&self, name: &str) -> Result<Option<&str>> {
        Ok(self.options().string_opt(name)?)
    }

    /// Optional integer option.
    pub fn integer_opt(&self, name: &str) -> Result<Option<i64>> {
        Ok(self.options().integer_opt(name)?)
    }

    /// Optional number option.
    pub fn number_opt(&self, name: &str) -> Result<Option<f64>> {
        Ok(self.options().number_opt(name)?)
    }

    /// Optional boolean option (`None` when not provided).
    pub fn boolean_opt(&self, name: &str) -> Result<Option<bool>> {
        Ok(self.options().boolean_opt(name)?)
    }

    /// Optional user option.
    pub fn user_opt(&self, name: &str) -> Result<Option<&User>> {
        Ok(self.options().user_opt(name)?.map(|u| u.user))
    }

    /// Optional user option with member data (in guilds).
    pub fn member_opt(&self, name: &str) -> Result<Option<ResolvedUser<'_>>> {
        Ok(self.options().user_opt(name)?)
    }

    /// Optional role option.
    pub fn role_opt(&self, name: &str) -> Result<Option<&Role>> {
        Ok(self.options().role_opt(name)?)
    }

    /// Optional channel option.
    pub fn channel_opt(&self, name: &str) -> Result<Option<&Channel>> {
        Ok(self.options().channel_opt(name)?)
    }

    /// Optional attachment option.
    pub fn attachment_opt(&self, name: &str) -> Result<Option<&Attachment>> {
        Ok(self.options().attachment_opt(name)?)
    }

    /// Target of a user context-menu command.
    pub fn target_user(&self) -> Result<&User> {
        Ok(self.options().target_user()?.user)
    }

    /// All options as a `#[derive(CommandArgs)]` struct (`macros` feature).
    pub fn args<A: cordex_interactions::CommandArgs>(&self) -> Result<A> {
        Ok(A::from_options(&self.options())?)
    }

    /// Invoked subcommand as a `#[derive(Subcommands)]` enum (`macros`
    /// feature).
    pub fn subcommand_args<S: cordex_interactions::Subcommands>(&self) -> Result<S> {
        Ok(S::from_options(&self.options())?)
    }

    /// Required string option read as a duration (`1h30m`, `2d`). If the text
    /// is not a duration, the error tells the user what to enter.
    pub fn duration_option(&self, name: &str) -> Result<Duration> {
        Ok(self.options().duration(name)?)
    }

    /// Optional counterpart of [`duration_option`](Self::duration_option).
    pub fn duration_option_opt(&self, name: &str) -> Result<Option<Duration>> {
        Ok(self.options().duration_opt(name)?)
    }

    /// Target of a message context-menu command.
    pub fn target_message(&self) -> Result<&Message> {
        Ok(self.options().target_message()?)
    }

    /// Send `reply` (deferring first if nothing was sent yet) and return the
    /// message. An ephemeral reply makes the whole response ephemeral.
    pub(super) async fn show(&self, reply: Reply) -> Result<Message> {
        if self.handle.state().await == ResponseState::Pending {
            let ephemeral = reply
                .flags_value()
                .contains(cordex_model::message::MessageFlags::EPHEMERAL);
            if ephemeral {
                self.defer_ephemeral().await?;
            } else {
                self.defer().await?;
            }
        }
        self.edit(reply).await
    }

    /// Show `pages` with `◀` / `▶` pagination buttons until `timeout` expires
    /// after the last click (idle timeout, then disables the buttons). Only
    /// the invoking user can change pages; other users receive a short
    /// ephemeral notice.
    ///
    /// The buttons go below the page's own components, so Components V2 pages
    /// ([`Reply::layout`]) work too. See [`Paginator`](super::Paginator) for
    /// jump buttons, own labels and pages built on demand.
    pub async fn paginate(
        &self,
        pages: impl IntoIterator<Item = Reply>,
        timeout: Duration,
    ) -> Result<()> {
        super::Paginator::new(timeout).run(self, pages).await
    }

    /// Ask the invoking user a yes/no confirmation question with `Confirm` /
    /// `Cancel` buttons. Disables the buttons once answered or on timeout and
    /// returns `Ok(true)` if confirmed, `Ok(false)` if cancelled or timed out.
    pub async fn confirm(&self, prompt: impl Into<Reply>, timeout: Duration) -> Result<bool> {
        self.confirm_with(prompt, "Confirm", "Cancel", timeout)
            .await
    }

    /// Like [`confirm`](Self::confirm), with custom labels for the confirm and
    /// cancel buttons.
    pub async fn confirm_with(
        &self,
        prompt: impl Into<Reply>,
        yes_label: impl AsRef<str>,
        no_label: impl AsRef<str>,
        timeout: Duration,
    ) -> Result<bool> {
        let base = prompt.into();
        let yes_label = yes_label.as_ref();
        let no_label = no_label.as_ref();
        let author = self.user().map(|u| u.id);

        let build_reply = |disabled: bool| {
            let mut yes = cordex_model::component::Button::success("cordex_confirm:yes", yes_label);
            let mut no = cordex_model::component::Button::danger("cordex_confirm:no", no_label);
            if disabled {
                yes = yes.disabled();
                no = no.disabled();
            }
            let row = cordex_model::component::ActionRow::new([yes, no]);
            with_row(base.clone(), row)
        };

        let message = self.show(build_reply(false)).await?;
        let mut clicks =
            self.clicks_with_prefix(message.id, "cordex_confirm:", Some(timeout), None);
        while let Some(click) = clicks.next().await {
            if author.is_some() && click.user().map(|u| u.id) != author {
                let _ = click
                    .reply_ephemeral("Only the command author can respond to this prompt.")
                    .await;
                continue;
            }
            match click.custom_id() {
                "cordex_confirm:yes" => {
                    let _ = click.update(build_reply(true)).await;
                    return Ok(true);
                }
                "cordex_confirm:no" => {
                    let _ = click.update(build_reply(true)).await;
                    return Ok(false);
                }
                _ => {}
            }
        }
        let _ = self.edit(build_reply(true)).await;
        Ok(false)
    }

    /// Ask the invoking user to pick from a string select menu. Disables the
    /// menu once answered or on timeout and returns the selected values (or
    /// `Ok(None)` on timeout).
    pub async fn select(
        &self,
        prompt: impl Into<Reply>,
        options: impl IntoIterator<Item = cordex_model::component::SelectOption>,
        timeout: Duration,
    ) -> Result<Option<Vec<String>>> {
        let base = prompt.into();
        let options: Vec<cordex_model::component::SelectOption> = options.into_iter().collect();
        if options.is_empty() {
            return Ok(None);
        }
        let author = self.user().map(|u| u.id);

        let build_reply = |disabled: bool| {
            let mut menu =
                cordex_model::component::StringSelect::new("cordex_select", options.clone());
            if disabled {
                menu = menu.disabled();
            }
            let row = cordex_model::component::ActionRow::new([menu]);
            with_row(base.clone(), row)
        };

        let message = self.show(build_reply(false)).await?;
        let mut clicks = self.clicks_with_prefix(message.id, "cordex_select", Some(timeout), None);
        while let Some(click) = clicks.next().await {
            if author.is_some() && click.user().map(|u| u.id) != author {
                let _ = click
                    .reply_ephemeral("Only the command author can use this menu.")
                    .await;
                continue;
            }
            if click.custom_id() == "cordex_select" {
                let selected: Vec<String> =
                    click.values().iter().map(ToString::to_string).collect();
                let _ = click.update(build_reply(true)).await;
                return Ok(Some(selected));
            }
        }
        let _ = self.edit(build_reply(true)).await;
        Ok(None)
    }

    /// Reply with `prompt` and wait for the invoking user's next message in
    /// the same channel (up to `timeout`).
    ///
    /// Requires `MESSAGE_CREATE` to be parsed (an `on_message` handler or
    /// `Bot::parse_events(EventTypeFlags::MESSAGE_CREATE)`) and the message
    /// intents.
    pub async fn prompt(
        &self,
        prompt: impl Into<Reply>,
        timeout: Duration,
    ) -> Result<Option<Message>> {
        let Some(channel_id) = self.channel_id() else {
            return Ok(None);
        };
        let author = self.user().map(|u| u.id);
        self.reply(prompt).await?;
        Ok(self
            .wait_for_message(channel_id, timeout, move |msg| {
                author.is_none_or(|id| msg.author.id == id)
            })
            .await)
    }
}

/// Autocomplete request for a command option.
pub struct AutocompleteContext {
    pub(super) ctx: Context,
    pub(super) interaction: Box<Interaction>,
    pub(super) data: CommandData,
    pub(super) handle: InteractionHandle,
}

impl fmt::Debug for AutocompleteContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AutocompleteContext")
            .field("command", &self.data.name)
            .finish_non_exhaustive()
    }
}

impl AutocompleteContext {
    /// Command name.
    pub fn name(&self) -> &str {
        &self.data.name
    }

    /// The interaction.
    pub fn interaction(&self) -> &Interaction {
        &self.interaction
    }

    /// All options typed so far.
    pub fn options(&self) -> CommandOptions<'_> {
        CommandOptions::new(&self.data)
    }

    /// Name of the option the user is typing in.
    pub fn focused_name(&self) -> Option<&str> {
        self.options().focused().map(|o| &*o.name)
    }

    /// What the user typed so far (text; numbers as written).
    pub fn focused_value(&self) -> String {
        match self.options().focused().and_then(|o| o.value.as_ref()) {
            Some(CommandOptionValue::String(s)) => s.to_string(),
            Some(CommandOptionValue::Integer(i)) => i.to_string(),
            Some(CommandOptionValue::Number(n)) => n.to_string(),
            _ => String::new(),
        }
    }

    /// Send up to 25 suggestions (more are cut off).
    ///
    /// The choices are collected before anything is awaited, so a lazy
    /// iterator with closures works here.
    pub fn suggest(
        &self,
        choices: impl IntoIterator<Item = Choice>,
    ) -> impl Future<Output = Result<()>> + Send + '_ {
        let choices: Vec<Choice> = choices.into_iter().take(25).collect();
        async move { Ok(self.handle.autocomplete(choices).await?) }
    }
}

impl AutocompleteContext {
    /// Suggest the `choices` that match what the user typed so far, best
    /// matches first (see [`rank_choices`](cordex_interactions::rank_choices)).
    pub fn suggest_matching(
        &self,
        choices: impl IntoIterator<Item = Choice>,
    ) -> impl Future<Output = Result<()>> + Send + '_ {
        self.suggest(cordex_interactions::rank_choices(
            &self.focused_value(),
            choices,
        ))
    }
}

/// A button press or select menu choice.
pub struct ComponentContext {
    pub(super) ctx: Context,
    pub(super) interaction: Box<Interaction>,
    pub(super) data: MessageComponentData,
    pub(super) handle: InteractionHandle,
    pub(super) matched_tail: Box<str>,
    pub(super) params: Box<[(Box<str>, Box<str>)]>,
}

impl fmt::Debug for ComponentContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ComponentContext")
            .field("custom_id", &self.data.custom_id)
            .finish_non_exhaustive()
    }
}

impl ComponentContext {
    /// Full `custom_id` of the component.
    pub fn custom_id(&self) -> &str {
        &self.data.custom_id
    }

    /// Text after the first `:` of the `custom_id` (`"vote:42"` → `"42"`),
    /// empty without one.
    pub fn custom_id_arg(&self) -> &str {
        self.data
            .custom_id
            .split_once(':')
            .map_or("", |(_, arg)| arg)
    }

    /// Unmatched remainder after a matched prefix from
    /// [`Bot::on_component_prefix`](super::Bot::on_component_prefix) /
    /// [`Bot::on_button_prefix`](super::Bot::on_button_prefix) or a `:` prefix
    /// match (empty for exact or pattern matches).
    pub fn matched_tail(&self) -> &str {
        &self.matched_tail
    }

    /// Value captured for `{name}` by
    /// [`Bot::on_component_pattern`](super::Bot::on_component_pattern) /
    /// [`Bot::on_button_pattern`](super::Bot::on_button_pattern).
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| &**k == name)
            .map(|(_, v)| &**v)
    }

    /// Parse a captured `{name}` parameter as a typed snowflake [`Id<T>`].
    pub fn param_id<T>(&self, name: &str) -> Option<Id<T>> {
        self.param(name)?.parse().ok()
    }

    /// Selected values of a select menu (empty for buttons).
    pub fn values(&self) -> &[Box<str>] {
        &self.data.values
    }

    /// Message the component is attached to.
    pub fn message(&self) -> Option<&Message> {
        self.interaction.message.as_deref()
    }

    /// Replace the message the component is attached to.
    pub async fn update(&self, reply: impl Into<Reply>) -> Result<()> {
        Ok(self.handle.update_message(reply).await?)
    }

    /// Acknowledge without changing anything yet; edit later.
    pub async fn defer_update(&self) -> Result<()> {
        Ok(self.handle.defer_update().await?)
    }
}

/// A submitted modal.
pub struct ModalContext {
    pub(super) ctx: Context,
    pub(super) interaction: Box<Interaction>,
    pub(super) data: ModalSubmitData,
    pub(super) handle: InteractionHandle,
    pub(super) matched_tail: Box<str>,
    pub(super) params: Box<[(Box<str>, Box<str>)]>,
}

impl fmt::Debug for ModalContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModalContext")
            .field("custom_id", &self.data.custom_id)
            .finish_non_exhaustive()
    }
}

impl ModalContext {
    /// Full `custom_id` of the modal.
    pub fn custom_id(&self) -> &str {
        &self.data.custom_id
    }

    /// Text after the first `:` of the `custom_id`, empty without one.
    pub fn custom_id_arg(&self) -> &str {
        self.data
            .custom_id
            .split_once(':')
            .map_or("", |(_, arg)| arg)
    }

    /// Unmatched remainder after a matched prefix from
    /// [`Bot::on_modal_prefix`](super::Bot::on_modal_prefix) or a `:` prefix
    /// match.
    pub fn matched_tail(&self) -> &str {
        &self.matched_tail
    }

    /// Value captured for `{name}` by
    /// [`Bot::on_modal_pattern`](super::Bot::on_modal_pattern).
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| &**k == name)
            .map(|(_, v)| &**v)
    }

    /// Parse a captured `{name}` parameter as a typed snowflake [`Id<T>`].
    pub fn param_id<T>(&self, name: &str) -> Option<Id<T>> {
        self.param(name)?.parse().ok()
    }

    /// Value of the text input or radio group with this `custom_id`
    /// (searches nested rows and labels). `None` for an empty radio group.
    pub fn value(&self, custom_id: &str) -> Option<&str> {
        find_component(&self.data.components, custom_id)
            .and_then(|c| c.value.as_ref())
            .and_then(SubmittedValue::as_str)
    }

    /// Whether the checkbox with this `custom_id` is checked (`false` if
    /// it is missing).
    pub fn checked(&self, custom_id: &str) -> bool {
        find_component(&self.data.components, custom_id)
            .and_then(|c| c.value.as_ref())
            .and_then(SubmittedValue::as_bool)
            .unwrap_or(false)
    }

    /// Selected values of the select or checkbox group with this
    /// `custom_id`.
    pub fn values(&self, custom_id: &str) -> &[Box<str>] {
        find_component(&self.data.components, custom_id).map_or(&[], |c| &c.values)
    }
}

fn find_component<'a>(
    list: &'a [SubmittedComponent],
    custom_id: &str,
) -> Option<&'a SubmittedComponent> {
    list.iter().find_map(|c| {
        if c.custom_id.as_deref() == Some(custom_id) {
            return Some(c);
        }
        find_component(&c.components, custom_id).or_else(|| {
            c.component
                .as_deref()
                .and_then(|inner| find_component(std::slice::from_ref(inner), custom_id))
        })
    })
}

/// A command, component or modal whose handler returned an error, for
/// [`Bot::on_interaction_error`](super::Bot::on_interaction_error).
pub struct InteractionErrorContext {
    pub(super) ctx: Context,
    pub(super) interaction: Box<Interaction>,
    pub(super) handle: InteractionHandle,
    pub(super) name: Box<str>,
}

impl fmt::Debug for InteractionErrorContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InteractionErrorContext")
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl InteractionErrorContext {
    /// Command name, or the `custom_id` of the component or modal.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Tell the user about the error, whatever the handler already sent: as
    /// the ephemeral answer, in place of a "thinking" response, or as an
    /// ephemeral follow-up.
    pub async fn answer(&self, reply: impl Into<Reply>) -> Result<()> {
        answer_failed(&self.handle, reply.into()).await
    }
}

/// See [`InteractionErrorContext::answer`].
pub(super) async fn answer_failed(handle: &InteractionHandle, reply: Reply) -> Result<()> {
    match handle.state().await {
        ResponseState::Pending => handle.respond(reply.ephemeral()).await?,
        ResponseState::Deferred if !handle.is_update_deferred().await => {
            handle.edit(reply).await?;
        }
        _ => {
            handle.followup(reply.ephemeral()).await?;
        }
    }
    Ok(())
}

/// A new message (`MESSAGE_CREATE`). Messages of the bot itself are not
/// delivered.
pub struct MessageContext {
    pub(super) ctx: Context,
    pub(super) message: Arc<Message>,
}

impl fmt::Debug for MessageContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageContext")
            .field("id", &self.message.id)
            .finish_non_exhaustive()
    }
}

impl MessageContext {
    /// The message.
    pub fn message(&self) -> &Message {
        &self.message
    }

    /// Text of the message. Empty in guilds unless the `MESSAGE_CONTENT`
    /// intent is on (see [`Bot::message_content`](super::Bot::message_content))
    /// or the bot is mentioned.
    pub fn content(&self) -> &str {
        &self.message.content
    }

    /// Author of the message.
    pub fn author(&self) -> &User {
        &self.message.author
    }

    /// Channel of the message.
    pub fn channel_id(&self) -> Id<ChannelMarker> {
        self.message.channel_id
    }

    /// Guild of the message (`None` in DMs).
    pub fn guild_id(&self) -> Option<Id<GuildMarker>> {
        self.message.guild_id
    }

    /// Reply to the message (shows the reference).
    pub async fn reply(&self, content: impl Into<String>) -> Result<Message> {
        Ok(self
            .ctx
            .shared
            .http
            .create_message(self.message.channel_id)
            .content(content)?
            .reply(self.message.id)
            .send()
            .await?)
    }

    /// Send a message to the same channel.
    pub async fn send(&self, content: impl Into<String>) -> Result<Message> {
        Ok(self
            .ctx
            .shared
            .http
            .create_message(self.message.channel_id)
            .content(content)?
            .send()
            .await?)
    }

    /// Add a reaction (`"👍"` or `"name:id"`) to this message.
    pub async fn react(&self, emoji: impl Into<String>) -> Result<()> {
        Ok(self
            .ctx
            .shared
            .http
            .create_reaction(self.message.channel_id, self.message.id, emoji)
            .await?)
    }

    /// Delete this message.
    pub async fn delete(&self) -> Result<()> {
        Ok(self
            .ctx
            .shared
            .http
            .delete_message(self.message.channel_id, self.message.id)
            .await?)
    }
}

/// A shard is connected (`READY`).
pub struct ReadyContext {
    pub(super) ctx: Context,
    pub(super) ready: Arc<Ready>,
}

impl fmt::Debug for ReadyContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadyContext")
            .field("shard", &self.ctx.shard)
            .finish_non_exhaustive()
    }
}

impl ReadyContext {
    /// The full `READY` payload.
    pub fn ready(&self) -> &Ready {
        &self.ready
    }

    /// The bot user.
    pub fn bot_user(&self) -> &User {
        &self.ready.user
    }

    /// Number of guilds on this shard.
    pub fn guild_count(&self) -> usize {
        self.ready.guilds.len()
    }
}

/// Any gateway event, for [`Bot::on_event`](super::Bot::on_event).
pub struct EventContext {
    pub(super) ctx: Context,
    pub(super) event: Arc<Event>,
    #[cfg(feature = "cache")]
    pub(super) previous: Arc<cordex_cache::PreviousState>,
}

impl fmt::Debug for EventContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventContext")
            .field("event", &self.event.name())
            .finish_non_exhaustive()
    }
}

impl EventContext {
    /// The event.
    pub fn event(&self) -> &Event {
        &self.event
    }

    /// Cached state replaced or removed by this event, when the cache is
    /// enabled and held an entry before the update.
    #[cfg(feature = "cache")]
    pub fn previous(&self) -> &cordex_cache::PreviousState {
        &self.previous
    }
}

macro_rules! impl_interaction_locale {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl $ty {
                /// Invoking user's Discord locale (e.g. `"en-US"`, `"de"`), if provided.
                pub fn locale(&self) -> Option<&str> {
                    self.interaction.locale.as_deref()
                }

                /// Guild's preferred locale, if invoked in a guild.
                pub fn guild_locale(&self) -> Option<&str> {
                    self.interaction.guild_locale.as_deref()
                }

                /// Effective locale falling back from user [`locale`](Self::locale)
                /// → [`guild_locale`](Self::guild_locale) → `default`.
                pub fn effective_locale<'a>(&'a self, default: &'a str) -> &'a str {
                    self.locale()
                        .or_else(|| self.guild_locale())
                        .unwrap_or(default)
                }
            }
        )+
    };
}

impl_interaction_locale!(
    CommandContext,
    ComponentContext,
    ModalContext,
    AutocompleteContext,
    InteractionErrorContext,
);
