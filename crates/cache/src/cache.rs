//! The in-memory cache.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use cordex_model::channel::{Channel, OverwriteType};
use cordex_model::emoji::Emoji;
use cordex_model::gateway::Event;
use cordex_model::gateway::event::{GuildCreate, GuildMemberUpdate};
use cordex_model::gateway::presence::PresenceUpdate;
use cordex_model::guild::{Guild, Member, Role};
use cordex_model::id::Id;
use cordex_model::id::marker::{
    ChannelMarker, EmojiMarker, GuildMarker, MessageMarker, RoleMarker, ScheduledEventMarker,
    SoundMarker, StageMarker, StickerMarker, UserMarker,
};
use cordex_model::message::{Message, Reaction, ReactionType};
use cordex_model::scheduled_event::ScheduledEvent;
use cordex_model::soundboard::SoundboardSound;
use cordex_model::stage::StageInstance;
use cordex_model::sticker::Sticker;
use cordex_model::user::User;
use cordex_model::voice::VoiceState;
use parking_lot::RwLock;

use crate::config::{CacheConfig, CacheParts, MemberCapPolicy, ResourceType};
use crate::strip;

mod evict;

use evict::{CachedMember, Clock, Gate, GuildMembers, Insert, UserRefs};

type GuildId = Id<GuildMarker>;
type ChannelId = Id<ChannelMarker>;
type UserId = Id<UserMarker>;

/// Fast, zero-dependency integer hasher for `Id<T>` (`NonZeroU64`) snowflake keys.
#[derive(Default)]
struct IdHasher(u64);

impl Hasher for IdHasher {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self
                .0
                .wrapping_mul(0x517c_c1b7_2722_0a95)
                .wrapping_add(u64::from(b));
        }
    }

    fn write_u64(&mut self, i: u64) {
        self.0 = i.wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;
type IdSet<K> = HashSet<K, BuildHasherDefault<IdHasher>>;

/// Flat map of shared entries.
type Flat<K, V> = RwLock<IdMap<K, Arc<V>>>;
/// Entries grouped by guild, so a guild delete drops them in one step.
type ByGuild<K, V> = RwLock<IdMap<GuildId, IdMap<K, Arc<V>>>>;

/// Entry counts per resource (metrics).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CacheStats {
    /// Available guilds.
    pub guilds: usize,
    /// Guilds marked unavailable.
    pub unavailable_guilds: usize,
    /// Channels.
    pub channels: usize,
    /// Threads.
    pub threads: usize,
    /// Users.
    pub users: usize,
    /// Members over all guilds.
    pub members: usize,
    /// Roles.
    pub roles: usize,
    /// Emojis.
    pub emojis: usize,
    /// Stickers.
    pub stickers: usize,
    /// Soundboard sounds.
    pub soundboard_sounds: usize,
    /// Voice states.
    pub voice_states: usize,
    /// Presences.
    pub presences: usize,
    /// Stage instances.
    pub stage_instances: usize,
    /// Scheduled events.
    pub scheduled_events: usize,
    /// Messages over all channels.
    pub messages: usize,
}

/// A [`InMemoryCache::permissions`] lookup is missing a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PermissionCacheError {
    /// Guild is not cached.
    Guild,
    /// Member is not cached.
    Member,
    /// Channel (or the parent channel of a thread) is not cached.
    Channel,
    /// `@everyone` or one of the member's roles is not cached.
    Roles,
    /// [`CacheParts::MEMBER_ROLES`](crate::CacheParts::MEMBER_ROLES) is
    /// off, so the member's roles are unknown.
    MemberRolesOff,
    /// [`CacheParts::CHANNEL_OVERWRITES`](crate::CacheParts::CHANNEL_OVERWRITES)
    /// is off, so the channel overwrites are unknown.
    OverwritesOff,
}

impl std::fmt::Display for PermissionCacheError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Guild => "guild is not cached",
            Self::Member => "member is not cached",
            Self::Channel => "channel is not cached",
            Self::Roles => "roles are not cached",
            Self::MemberRolesOff => "member roles are not cached (enable CacheParts::MEMBER_ROLES)",
            Self::OverwritesOff => {
                "channel overwrites are not cached (enable CacheParts::CHANNEL_OVERWRITES)"
            }
        })
    }
}

impl std::error::Error for PermissionCacheError {}

/// Cached state replaced or removed by [`InMemoryCache::update_with_previous`].
///
/// Useful for diff-based features (audit logging, autorole `pending`
/// transitions, voice channel switches) without maintaining a second
/// shadow cache.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub enum PreviousState {
    /// No cached entry was replaced or removed.
    #[default]
    None,
    /// Previous user before `UserUpdate`.
    User(Arc<User>),
    /// Previous guild before `GuildUpdate` or `GuildDelete`.
    Guild(Arc<Guild>),
    /// Previous channel before `ChannelUpdate` or `ChannelDelete`.
    Channel(Arc<Channel>),
    /// Previous thread before `ThreadUpdate` or `ThreadDelete`.
    Thread(Arc<Channel>),
    /// Previous role before `GuildRoleUpdate` or `GuildRoleDelete`.
    Role(Arc<Role>),
    /// Previous member before `GuildMemberUpdate` or `GuildMemberRemove`.
    Member(Arc<Member>),
    /// Previous voice state before `VoiceStateUpdate`.
    VoiceState(Arc<VoiceState>),
    /// Previous message before `MessageUpdate` or `MessageDelete`.
    Message(Arc<Message>),
}

/// In-memory cache fed with [`InMemoryCache::update`]. Thread-safe; share it
/// with `Arc`. Reads return `Arc` clones and never hold a lock across an
/// `.await`.
///
/// ```
/// use cordex_cache::{CacheConfig, InMemoryCache, ResourceType};
///
/// let cache = InMemoryCache::new(CacheConfig::new().resources(ResourceType::GUILDS));
/// // In the event loop: `cache.update(&event);`
/// assert_eq!(cache.stats().guilds, 0);
/// ```
#[derive(Debug, Default)]
pub struct InMemoryCache {
    config: RwLock<CacheConfig>,
    current_user: RwLock<Option<Arc<User>>>,
    /// Known without [`ResourceType::USERS`] too: limits never evict the bot.
    bot_id: RwLock<Option<UserId>>,
    clock: Clock,
    /// [`Clock`] time of the next automatic TTL sweep.
    next_sweep: AtomicU64,
    total_gate: Gate,
    users_gate: Gate,
    guilds: Flat<GuildId, Guild>,
    /// Guild member counts from `GUILD_CREATE`, maintained on member add/remove.
    guild_member_counts: RwLock<IdMap<GuildId, u32>>,
    unavailable: RwLock<IdSet<GuildId>>,
    /// Per-guild index of cached channel IDs for `O(guild_channels)` lookups and deletes.
    guild_channels: RwLock<IdMap<GuildId, IdSet<ChannelId>>>,
    /// Per-guild index of cached thread IDs for `O(guild_threads)` lookups and deletes.
    guild_threads: RwLock<IdMap<GuildId, IdSet<ChannelId>>>,
    channels: Flat<ChannelId, Channel>,
    threads: Flat<ChannelId, Channel>,
    users: Flat<UserId, User>,
    /// Number of guilds in `members` referencing each user.
    user_refs: RwLock<UserRefs>,
    members: RwLock<IdMap<GuildId, GuildMembers>>,
    roles: ByGuild<Id<RoleMarker>, Role>,
    emojis: ByGuild<Id<EmojiMarker>, Emoji>,
    stickers: ByGuild<Id<StickerMarker>, Sticker>,
    sounds: ByGuild<Id<SoundMarker>, SoundboardSound>,
    voice_states: ByGuild<UserId, VoiceState>,
    presences: ByGuild<UserId, PresenceUpdate>,
    stage_instances: ByGuild<Id<StageMarker>, StageInstance>,
    scheduled_events: ByGuild<Id<ScheduledEventMarker>, ScheduledEvent>,
    messages: RwLock<IdMap<ChannelId, VecDeque<Arc<Message>>>>,
}

impl InMemoryCache {
    /// Cache with `config`.
    pub fn new(config: CacheConfig) -> Self {
        Self {
            config: RwLock::new(config),
            ..Self::default()
        }
    }

    /// Current configuration.
    pub fn config(&self) -> CacheConfig {
        self.config.read().clone()
    }

    /// Change the configuration while running. Data of resources and parts
    /// that are switched off is dropped (or cleared) at once; newly enabled
    /// ones fill from the next events. Lower limits trim existing data.
    pub fn set_config(&self, config: CacheConfig) {
        // Holding the write lock waits for running `update` calls (they hold
        // the read lock), so no stale data slips in after the cleanup.
        let mut guard = self.config.write();
        self.apply_config(&config);
        *guard = config;
    }

    /// Shrink every internal map and ring buffer to fit its current entries.
    ///
    /// Useful after the initial `GUILD_CREATE` burst or after pruning to
    /// release over-allocated heap capacity.
    pub fn shrink_to_fit(&self) {
        self.guilds.write().shrink_to_fit();
        self.guild_member_counts.write().shrink_to_fit();
        self.unavailable.write().shrink_to_fit();
        {
            let mut m = self.guild_channels.write();
            for s in m.values_mut() {
                s.shrink_to_fit();
            }
            m.shrink_to_fit();
        }
        {
            let mut m = self.guild_threads.write();
            for s in m.values_mut() {
                s.shrink_to_fit();
            }
            m.shrink_to_fit();
        }
        self.channels.write().shrink_to_fit();
        self.threads.write().shrink_to_fit();
        self.users.write().shrink_to_fit();
        self.user_refs.write().shrink_to_fit();
        {
            let mut members = self.members.write();
            for guild in members.values_mut() {
                guild.shrink_to_fit();
            }
            members.shrink_to_fit();
        }
        shrink_by_guild(&self.roles);
        shrink_by_guild(&self.emojis);
        shrink_by_guild(&self.stickers);
        shrink_by_guild(&self.sounds);
        shrink_by_guild(&self.voice_states);
        shrink_by_guild(&self.presences);
        shrink_by_guild(&self.stage_instances);
        shrink_by_guild(&self.scheduled_events);
        {
            let mut m = self.messages.write();
            for ring in m.values_mut() {
                ring.shrink_to_fit();
            }
            m.shrink_to_fit();
        }
    }

    fn apply_config(&self, c: &CacheConfig) {
        use ResourceType as R;
        if c.has(R::GUILDS) {
            restrip_flat(&self.guilds, |g| strip::guild(g, c));
        } else {
            self.guilds.write().clear();
            self.guild_member_counts.write().clear();
            self.unavailable.write().clear();
        }
        if c.has(R::CHANNELS) {
            restrip_flat(&self.channels, |ch| strip::channel(ch, c));
        } else {
            self.channels.write().clear();
            self.guild_channels.write().clear();
        }
        if c.has(R::THREADS) {
            restrip_flat(&self.threads, |ch| strip::channel(ch, c));
        } else {
            self.threads.write().clear();
            self.guild_threads.write().clear();
        }
        if c.has(R::USERS) {
            restrip_flat(&self.users, |u| strip::user(u, c));
            if let Some(u) = self.current_user.write().as_mut() {
                strip::user(Arc::make_mut(u), c);
            }
        } else {
            self.users.write().clear();
            *self.current_user.write() = None;
        }
        if c.has(R::MEMBERS) {
            for guild in self.members.write().values_mut() {
                for entry in guild.values_mut() {
                    strip::member(Arc::make_mut(&mut entry.member), c);
                }
            }
            if let Some(cap) = c.member_cap() {
                self.prune_members(cap);
            }
        } else {
            self.members.write().clear();
            self.user_refs.write().clear();
        }
        clear_unless(c.has(R::ROLES), &self.roles);
        clear_unless(c.has(R::EMOJIS), &self.emojis);
        clear_unless(c.has(R::STICKERS), &self.stickers);
        clear_unless(c.has(R::SOUNDBOARD_SOUNDS), &self.sounds);
        clear_unless(c.has(R::STAGE_INSTANCES), &self.stage_instances);
        clear_unless(c.has(R::SCHEDULED_EVENTS), &self.scheduled_events);
        if c.has(R::VOICE_STATES) {
            restrip_by_guild(&self.voice_states, |v| strip::voice_state(v, c));
        } else {
            self.voice_states.write().clear();
        }
        if c.has(R::PRESENCES) {
            restrip_by_guild(&self.presences, |p| strip::presence(p, c));
            if let Some(cap) = c.presence_cap() {
                trim_by_guild(&self.presences, cap);
            }
        } else {
            self.presences.write().clear();
        }
        let size = c.messages_per_channel();
        if c.has(R::MESSAGES) && size > 0 {
            let mut messages = self.messages.write();
            for ring in messages.values_mut() {
                while ring.len() > size {
                    ring.pop_front();
                }
                for m in ring.iter_mut() {
                    strip::message(Arc::make_mut(m), c);
                }
            }
        } else {
            self.messages.write().clear();
        }
        self.next_sweep
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.total_gate.reset();
        self.users_gate.reset();
        self.enforce_limits(c);
    }

    /// Update the cache from a gateway event. Events for switched-off
    /// resources are ignored before any work is done.
    pub fn update(&self, event: &Event) {
        let _ = self.update_with_previous(event);
    }

    /// Update the cache from a gateway event and return the previous cached
    /// state for update/delete events, if one was present.
    #[allow(
        clippy::too_many_lines,
        reason = "one flat match over every cached event reads better than many tiny functions"
    )]
    pub fn update_with_previous(&self, event: &Event) -> PreviousState {
        use ResourceType as R;
        let guard = self.config.read();
        let c: &CacheConfig = &guard;
        if c.enabled_resources().is_empty() {
            return PreviousState::None;
        }
        let mut previous = PreviousState::None;
        match event {
            Event::Ready(ready) => {
                *self.bot_id.write() = Some(ready.user.id);
                if c.has(R::USERS) {
                    let mut user = ready.user.clone();
                    strip::user(&mut user, c);
                    *self.current_user.write() = Some(Arc::new(user));
                }
                if c.is_eager(R::GUILDS) {
                    let mut unavailable = self.unavailable.write();
                    for g in &ready.guilds {
                        unavailable.insert(g.id);
                    }
                }
            }
            Event::UserUpdate(user) if c.has(R::USERS) => {
                let mut user = (**user).clone();
                strip::user(&mut user, c);
                let uid = user.id;
                let arc = Arc::new(user);
                if let Some(prev) = self.current_user.write().replace(Arc::clone(&arc)) {
                    previous = PreviousState::User(prev);
                }
                let mut users = self.users.write();
                if let Some(slot) = users.get_mut(&uid) {
                    *slot = arc;
                }
            }
            Event::GuildCreate(GuildCreate::Available(g)) => self.guild_create(g, c),
            Event::GuildCreate(GuildCreate::Unavailable(g)) => {
                if c.is_eager(R::GUILDS) {
                    self.unavailable.write().insert(g.id);
                }
            }
            Event::GuildUpdate(guild) if c.has(R::GUILDS) => {
                let mut guild = (**guild).clone();
                strip::guild(&mut guild, c);
                let mut guilds = self.guilds.write();
                if let Some(prev) = guilds.get(&guild.id) {
                    if guild.approximate_member_count.is_none() {
                        guild.approximate_member_count = prev.approximate_member_count;
                    }
                    if guild.approximate_presence_count.is_none() {
                        guild.approximate_presence_count = prev.approximate_presence_count;
                    }
                }
                if let Some(prev) = guilds.insert(guild.id, Arc::new(guild)) {
                    previous = PreviousState::Guild(prev);
                }
            }
            Event::GuildDelete(g) => {
                if g.unavailable {
                    if c.has(R::GUILDS) {
                        self.unavailable.write().insert(g.id);
                    }
                } else if let Some(prev) = self.remove_guild(g.id) {
                    previous = PreviousState::Guild(prev);
                }
            }
            Event::ChannelCreate(ch) | Event::ChannelUpdate(ch) if c.has(R::CHANNELS) => {
                let is_update = matches!(event, Event::ChannelUpdate(_));
                let mut ch = (**ch).clone();
                strip::channel(&mut ch, c);
                if let Some(gid) = ch.guild_id {
                    self.guild_channels
                        .write()
                        .entry(gid)
                        .or_default()
                        .insert(ch.id);
                }
                if let Some(prev) = self.channels.write().insert(ch.id, Arc::new(ch))
                    && is_update
                {
                    previous = PreviousState::Channel(prev);
                }
            }
            Event::ChannelDelete(ch) => {
                let removed = self.channels.write().remove(&ch.id);
                let gid = removed.as_ref().and_then(|r| r.guild_id).or(ch.guild_id);
                if let Some(prev) = removed {
                    previous = PreviousState::Channel(prev);
                }
                if let Some(gid) = gid {
                    if let Some(set) = self.guild_channels.write().get_mut(&gid) {
                        set.remove(&ch.id);
                    }
                    // Cascade: drop child threads (and their messages) of the deleted channel.
                    let mut gone_threads = Vec::new();
                    // Same lock order as `ThreadListSync` and `ThreadDelete`.
                    let mut threads = self.threads.write();
                    if let Some(set) = self.guild_threads.write().get_mut(&gid) {
                        for &tid in set.iter() {
                            if threads
                                .get(&tid)
                                .is_some_and(|t| t.parent_id == Some(ch.id))
                            {
                                gone_threads.push(tid);
                            }
                        }
                        for &tid in &gone_threads {
                            threads.remove(&tid);
                            set.remove(&tid);
                        }
                    }
                    drop(threads);
                    if !gone_threads.is_empty() {
                        let mut messages = self.messages.write();
                        for tid in gone_threads {
                            messages.remove(&tid);
                        }
                    }
                    // Cascade: drop voice states and stage instances in the deleted channel.
                    if let Some(g) = self.voice_states.write().get_mut(&gid) {
                        g.retain(|_, v| v.channel_id != Some(ch.id));
                    }
                    if let Some(g) = self.stage_instances.write().get_mut(&gid) {
                        g.retain(|_, s| s.channel_id != ch.id);
                    }
                }
                self.messages.write().remove(&ch.id);
            }
            Event::ChannelPinsUpdate(p) => {
                if c.has(R::CHANNELS)
                    && let Some(ch) = self.channels.write().get_mut(&p.channel_id)
                {
                    Arc::make_mut(ch).last_pin_timestamp = p.last_pin_timestamp;
                }
                if c.has(R::THREADS)
                    && let Some(t) = self.threads.write().get_mut(&p.channel_id)
                {
                    Arc::make_mut(t).last_pin_timestamp = p.last_pin_timestamp;
                }
            }
            Event::ThreadCreate(ch) | Event::ThreadUpdate(ch) if c.has(R::THREADS) => {
                let is_update = matches!(event, Event::ThreadUpdate(_));
                let mut ch = (**ch).clone();
                strip::channel(&mut ch, c);
                if let Some(gid) = ch.guild_id {
                    self.guild_threads
                        .write()
                        .entry(gid)
                        .or_default()
                        .insert(ch.id);
                }
                if let Some(prev) = self.threads.write().insert(ch.id, Arc::new(ch))
                    && is_update
                {
                    previous = PreviousState::Thread(prev);
                }
            }
            Event::ThreadDelete(ch) => {
                if let Some(removed) = self.threads.write().remove(&ch.id) {
                    if let Some(gid) = removed.guild_id.or(ch.guild_id)
                        && let Some(set) = self.guild_threads.write().get_mut(&gid)
                    {
                        set.remove(&ch.id);
                    }
                    previous = PreviousState::Thread(removed);
                }
                self.messages.write().remove(&ch.id);
            }
            Event::ThreadListSync(sync) if c.is_eager(R::THREADS) => {
                let mut threads = self.threads.write();
                let mut idx = self.guild_threads.write();
                let set = idx.entry(sync.guild_id).or_default();
                let mut removed = Vec::new();
                for &tid in set.iter() {
                    if let Some(t) = threads.get(&tid)
                        && (sync.channel_ids.is_empty()
                            || t.parent_id.is_some_and(|p| sync.channel_ids.contains(&p)))
                    {
                        removed.push(tid);
                    }
                }
                for tid in removed {
                    threads.remove(&tid);
                    set.remove(&tid);
                }
                for t in &sync.threads {
                    let mut t = t.clone();
                    t.guild_id.get_or_insert(sync.guild_id);
                    strip::channel(&mut t, c);
                    set.insert(t.id);
                    threads.insert(t.id, Arc::new(t));
                }
            }
            Event::ThreadMembersUpdate(u) if c.has(R::THREADS) => {
                if let Some(t) = self.threads.write().get_mut(&u.id) {
                    Arc::make_mut(t).member_count = Some(u.member_count);
                }
            }
            Event::GuildMemberAdd(m) => {
                if let Some(gid) = m.guild_id {
                    self.insert_member(gid, m, c);
                    if c.has(R::GUILDS)
                        && let Some(count) = self.guild_member_counts.write().get_mut(&gid)
                    {
                        *count = count.saturating_add(1);
                    }
                }
            }
            Event::GuildMemberUpdate(u) => {
                if let Some(prev) = self.member_update(u, c) {
                    previous = PreviousState::Member(prev);
                }
            }
            Event::GuildMemberRemove(r) => {
                if c.has(R::MEMBERS) {
                    let removed = self
                        .members
                        .write()
                        .get_mut(&r.guild_id)
                        .and_then(|g| g.remove(&r.user.id));
                    if let Some(prev) = removed {
                        self.release_users(&[r.user.id]);
                        previous = PreviousState::Member(prev.member);
                    }
                }
                if c.has(R::GUILDS)
                    && let Some(count) = self.guild_member_counts.write().get_mut(&r.guild_id)
                {
                    *count = count.saturating_sub(1);
                }
                if c.has(R::VOICE_STATES)
                    && let Some(g) = self.voice_states.write().get_mut(&r.guild_id)
                {
                    g.remove(&r.user.id);
                }
                if c.has(R::PRESENCES)
                    && let Some(g) = self.presences.write().get_mut(&r.guild_id)
                {
                    g.remove(&r.user.id);
                }
            }
            Event::GuildMembersChunk(chunk) if c.is_eager(R::MEMBERS) => {
                self.insert_member_batch(chunk.guild_id, &chunk.members, c, c.is_eager(R::USERS));
            }
            Event::GuildRoleCreate(r) | Event::GuildRoleUpdate(r) if c.has(R::ROLES) => {
                let is_update = matches!(event, Event::GuildRoleUpdate(_));
                let prev = self
                    .roles
                    .write()
                    .entry(r.guild_id)
                    .or_default()
                    .insert(r.role.id, Arc::new(r.role.clone()));
                if let Some(prev) = prev
                    && is_update
                {
                    previous = PreviousState::Role(prev);
                }
            }
            Event::GuildRoleDelete(r) => {
                if c.has(R::ROLES)
                    && let Some(g) = self.roles.write().get_mut(&r.guild_id)
                    && let Some(prev) = g.remove(&r.role_id)
                {
                    previous = PreviousState::Role(prev);
                }
                // Cascade: remove deleted role from cached members so `permissions()` stays valid.
                if c.has(R::MEMBERS)
                    && c.has_part(CacheParts::MEMBER_ROLES)
                    && let Some(g) = self.members.write().get_mut(&r.guild_id)
                {
                    for CachedMember { member, .. } in g.values_mut() {
                        if member.roles.contains(&r.role_id) {
                            let m = Arc::make_mut(member);
                            m.roles = m
                                .roles
                                .iter()
                                .copied()
                                .filter(|&id| id != r.role_id)
                                .collect();
                        }
                    }
                }
                // Cascade: remove deleted role's permission overwrites from guild channels.
                if c.has(R::CHANNELS) && c.has_part(CacheParts::CHANNEL_OVERWRITES) {
                    let cids: Vec<ChannelId> = self
                        .guild_channels
                        .read()
                        .get(&r.guild_id)
                        .map(|s| s.iter().copied().collect())
                        .unwrap_or_default();
                    if !cids.is_empty() {
                        let role_target = r.role_id.cast();
                        let mut channels = self.channels.write();
                        for cid in cids {
                            if let Some(ch) = channels.get_mut(&cid)
                                && ch
                                    .permission_overwrites
                                    .iter()
                                    .any(|o| o.kind == OverwriteType::Role && o.id == role_target)
                            {
                                let ch = Arc::make_mut(ch);
                                ch.permission_overwrites = ch
                                    .permission_overwrites
                                    .iter()
                                    .copied()
                                    .filter(|o| {
                                        !(o.kind == OverwriteType::Role && o.id == role_target)
                                    })
                                    .collect();
                            }
                        }
                    }
                }
            }
            Event::GuildEmojisUpdate(e) if c.has(R::EMOJIS) => {
                replace_guild(
                    &self.emojis,
                    e.guild_id,
                    e.emojis
                        .iter()
                        .filter_map(|em| em.id.map(|id| (id, em.clone()))),
                );
            }
            Event::GuildStickersUpdate(s) if c.has(R::STICKERS) => {
                replace_guild(
                    &self.stickers,
                    s.guild_id,
                    s.stickers.iter().map(|st| (st.id, st.clone())),
                );
            }
            Event::GuildSoundboardSoundCreate(s) | Event::GuildSoundboardSoundUpdate(s)
                if c.has(R::SOUNDBOARD_SOUNDS) =>
            {
                if let Some(gid) = s.guild_id {
                    insert_by_guild(&self.sounds, gid, s.sound_id, (**s).clone());
                }
            }
            Event::GuildSoundboardSoundDelete(d) if c.has(R::SOUNDBOARD_SOUNDS) => {
                if let Some(g) = self.sounds.write().get_mut(&d.guild_id) {
                    g.remove(&d.sound_id);
                }
            }
            Event::GuildSoundboardSoundsUpdate(s) if c.has(R::SOUNDBOARD_SOUNDS) => {
                replace_guild(
                    &self.sounds,
                    s.guild_id,
                    s.soundboard_sounds.iter().map(|x| (x.sound_id, x.clone())),
                );
            }
            Event::SoundboardSounds(s) if c.is_eager(R::SOUNDBOARD_SOUNDS) => {
                replace_guild(
                    &self.sounds,
                    s.guild_id,
                    s.soundboard_sounds.iter().map(|x| (x.sound_id, x.clone())),
                );
            }
            Event::VoiceStateUpdate(v) => {
                if let Some(gid) = v.guild_id {
                    if c.has(R::VOICE_STATES)
                        && let Some(prev) = self.insert_voice_state(gid, v, c)
                    {
                        previous = PreviousState::VoiceState(prev);
                    }
                    if c.has(R::MEMBERS)
                        && let Some(member) = v.member.as_deref()
                    {
                        self.insert_member(gid, member, c);
                    }
                }
            }
            Event::PresenceUpdate(p) if c.has(R::PRESENCES) => {
                if let Some(gid) = p.guild_id {
                    self.insert_presence(gid, p, c);
                }
            }
            Event::StageInstanceCreate(s) | Event::StageInstanceUpdate(s)
                if c.has(R::STAGE_INSTANCES) =>
            {
                insert_by_guild(&self.stage_instances, s.guild_id, s.id, (**s).clone());
            }
            Event::StageInstanceDelete(s) if c.has(R::STAGE_INSTANCES) => {
                if let Some(g) = self.stage_instances.write().get_mut(&s.guild_id) {
                    g.remove(&s.id);
                }
            }
            Event::GuildScheduledEventCreate(e) | Event::GuildScheduledEventUpdate(e)
                if c.has(R::SCHEDULED_EVENTS) =>
            {
                insert_by_guild(&self.scheduled_events, e.guild_id, e.id, (**e).clone());
            }
            Event::GuildScheduledEventDelete(e) if c.has(R::SCHEDULED_EVENTS) => {
                if let Some(g) = self.scheduled_events.write().get_mut(&e.guild_id) {
                    g.remove(&e.id);
                }
            }
            Event::GuildScheduledEventUserAdd(u) if c.has(R::SCHEDULED_EVENTS) => {
                if let Some(g) = self.scheduled_events.write().get_mut(&u.guild_id)
                    && let Some(ev) = g.get_mut(&u.guild_scheduled_event_id)
                {
                    let ev = Arc::make_mut(ev);
                    ev.user_count = Some(ev.user_count.unwrap_or(0).saturating_add(1));
                }
            }
            Event::GuildScheduledEventUserRemove(u) if c.has(R::SCHEDULED_EVENTS) => {
                if let Some(g) = self.scheduled_events.write().get_mut(&u.guild_id)
                    && let Some(ev) = g.get_mut(&u.guild_scheduled_event_id)
                {
                    let ev = Arc::make_mut(ev);
                    ev.user_count = Some(ev.user_count.unwrap_or(0).saturating_sub(1));
                }
            }
            // Without the presences intent `GUILD_CREATE` carries almost no
            // members; the invoking member of an interaction is complete.
            Event::InteractionCreate(i) => {
                if let (Some(gid), Some(member)) = (i.guild_id, i.member.as_deref())
                    && let Some(user) = member.user.as_deref().or(i.user.as_ref())
                {
                    self.insert_member_with_user(gid, member, user, c);
                }
            }
            Event::MessageCreate(m) => self.message_create(m, c),
            Event::MessageUpdate(m) => {
                if let Some(prev) = self.message_update(m, c) {
                    previous = PreviousState::Message(prev);
                }
            }
            Event::MessageDelete(d) => {
                if let Some(ring) = self.messages.write().get_mut(&d.channel_id)
                    && let Some(pos) = ring.iter().position(|m| m.id == d.id)
                    && let Some(prev) = ring.remove(pos)
                {
                    previous = PreviousState::Message(prev);
                }
            }
            Event::MessageDeleteBulk(d) => {
                if let Some(ring) = self.messages.write().get_mut(&d.channel_id) {
                    let ids: HashSet<_> = d.ids.iter().collect();
                    ring.retain(|m| !ids.contains(&m.id));
                }
            }
            Event::MessageReactionAdd(r) => {
                if c.has(R::MEMBERS)
                    && let (Some(gid), Some(member)) = (r.guild_id, r.member.as_deref())
                {
                    self.insert_member(gid, member, c);
                }
                if c.has(R::MESSAGES) {
                    let is_bot = self
                        .current_user
                        .read()
                        .as_ref()
                        .is_some_and(|u| u.id == r.user_id);
                    let burst = r.burst || r.kind == ReactionType::Burst;
                    if let Some(slot) = self
                        .messages
                        .write()
                        .get_mut(&r.channel_id)
                        .and_then(|ring| ring.iter_mut().find(|m| m.id == r.message_id))
                    {
                        let msg = Arc::make_mut(slot);
                        if let Some(existing) = msg
                            .reactions
                            .iter_mut()
                            .find(|x| same_emoji(&x.emoji, &r.emoji))
                        {
                            existing.count = existing.count.saturating_add(1);
                            if burst {
                                existing.count_details.burst =
                                    existing.count_details.burst.saturating_add(1);
                                if is_bot {
                                    existing.me_burst = true;
                                }
                                if existing.burst_colors.is_empty() && !r.burst_colors.is_empty() {
                                    existing.burst_colors.clone_from(&r.burst_colors);
                                }
                            } else {
                                existing.count_details.normal =
                                    existing.count_details.normal.saturating_add(1);
                                if is_bot {
                                    existing.me = true;
                                }
                            }
                        } else {
                            let mut list = msg.reactions.to_vec();
                            list.push(Reaction::single(
                                r.emoji.clone(),
                                burst,
                                is_bot,
                                r.burst_colors.clone(),
                            ));
                            msg.reactions = list.into_boxed_slice();
                        }
                    }
                }
            }
            Event::MessageReactionRemove(r) if c.has(R::MESSAGES) => {
                let is_bot = self
                    .current_user
                    .read()
                    .as_ref()
                    .is_some_and(|u| u.id == r.user_id);
                let burst = r.burst || r.kind == ReactionType::Burst;
                if let Some(slot) = self
                    .messages
                    .write()
                    .get_mut(&r.channel_id)
                    .and_then(|ring| ring.iter_mut().find(|m| m.id == r.message_id))
                {
                    let msg = Arc::make_mut(slot);
                    let mut remove_idx = None;
                    for (idx, existing) in msg.reactions.iter_mut().enumerate() {
                        if same_emoji(&existing.emoji, &r.emoji) {
                            existing.count = existing.count.saturating_sub(1);
                            if burst {
                                existing.count_details.burst =
                                    existing.count_details.burst.saturating_sub(1);
                                if is_bot {
                                    existing.me_burst = false;
                                }
                            } else {
                                existing.count_details.normal =
                                    existing.count_details.normal.saturating_sub(1);
                                if is_bot {
                                    existing.me = false;
                                }
                            }
                            if existing.count == 0 {
                                remove_idx = Some(idx);
                            }
                            break;
                        }
                    }
                    if let Some(idx) = remove_idx {
                        let mut list = msg.reactions.to_vec();
                        list.remove(idx);
                        msg.reactions = list.into_boxed_slice();
                    }
                }
            }
            Event::MessageReactionRemoveAll(r) if c.has(R::MESSAGES) => {
                if let Some(slot) = self
                    .messages
                    .write()
                    .get_mut(&r.channel_id)
                    .and_then(|ring| ring.iter_mut().find(|m| m.id == r.message_id))
                {
                    Arc::make_mut(slot).reactions = Box::default();
                }
            }
            Event::MessageReactionRemoveEmoji(r) if c.has(R::MESSAGES) => {
                if let Some(slot) = self
                    .messages
                    .write()
                    .get_mut(&r.channel_id)
                    .and_then(|ring| ring.iter_mut().find(|m| m.id == r.message_id))
                {
                    let msg = Arc::make_mut(slot);
                    if msg.reactions.iter().any(|x| same_emoji(&x.emoji, &r.emoji)) {
                        msg.reactions = msg
                            .reactions
                            .iter()
                            .filter(|x| !same_emoji(&x.emoji, &r.emoji))
                            .cloned()
                            .collect();
                    }
                }
            }
            _ => {}
        }
        self.after_member_event(c);
        previous
    }

    fn guild_create(&self, g: &cordex_model::gateway::event::AvailableGuild, c: &CacheConfig) {
        use ResourceType as R;
        if c.eager_resources().is_empty() {
            return;
        }
        let gid = g.guild.id;
        if c.is_eager(R::GUILDS) {
            self.unavailable.write().remove(&gid);
            self.guild_member_counts.write().insert(gid, g.member_count);
            let mut guild = g.guild.clone();
            strip::guild(&mut guild, c);
            self.guilds.write().insert(gid, Arc::new(guild));
        }
        if c.is_eager(R::CHANNELS) {
            replace_guild_channels(&self.channels, &self.guild_channels, gid, &g.channels, c);
        }
        if c.is_eager(R::THREADS) {
            replace_guild_channels(&self.threads, &self.guild_threads, gid, &g.threads, c);
        }
        if c.is_eager(R::MEMBERS) {
            let old_users: Vec<UserId> = self
                .members
                .write()
                .remove(&gid)
                .map(|m| m.into_keys().collect())
                .unwrap_or_default();
            self.insert_member_batch(gid, &g.members, c, c.is_eager(R::USERS));
            if !old_users.is_empty() {
                self.release_users(&old_users);
            }
        }
        if c.is_eager(R::ROLES) {
            replace_guild(
                &self.roles,
                gid,
                g.guild.roles.iter().map(|r| (r.id, r.clone())),
            );
        }
        if c.is_eager(R::EMOJIS) {
            replace_guild(
                &self.emojis,
                gid,
                g.guild
                    .emojis
                    .iter()
                    .filter_map(|e| e.id.map(|id| (id, e.clone()))),
            );
        }
        if c.is_eager(R::STICKERS) {
            replace_guild(
                &self.stickers,
                gid,
                g.guild.stickers.iter().map(|s| (s.id, s.clone())),
            );
        }
        if c.is_eager(R::SOUNDBOARD_SOUNDS) {
            replace_guild(
                &self.sounds,
                gid,
                g.soundboard_sounds.iter().map(|s| {
                    let mut s = s.clone();
                    s.guild_id = Some(gid);
                    (s.sound_id, s)
                }),
            );
        }
        if c.is_eager(R::VOICE_STATES) {
            self.voice_states.write().remove(&gid);
            for v in &g.voice_states {
                self.insert_voice_state(gid, v, c);
            }
        }
        if c.is_eager(R::PRESENCES) {
            self.replace_presences(gid, &g.presences, c);
        }
        if c.is_eager(R::STAGE_INSTANCES) {
            replace_guild(
                &self.stage_instances,
                gid,
                g.stage_instances.iter().map(|s| (s.id, s.clone())),
            );
        }
        if c.is_eager(R::SCHEDULED_EVENTS) {
            replace_guild(
                &self.scheduled_events,
                gid,
                g.guild_scheduled_events.iter().map(|e| (e.id, e.clone())),
            );
        }
    }

    /// Guild left or deleted: drop it and everything that belongs to it.
    fn remove_guild(&self, gid: GuildId) -> Option<Arc<Guild>> {
        let removed_guild = self.guilds.write().remove(&gid);
        self.guild_member_counts.write().remove(&gid);
        self.unavailable.write().remove(&gid);
        let gone_channels = self.guild_channels.write().remove(&gid).unwrap_or_default();
        if !gone_channels.is_empty() {
            let mut channels = self.channels.write();
            for cid in &gone_channels {
                channels.remove(cid);
            }
        }
        let gone_threads = self.guild_threads.write().remove(&gid).unwrap_or_default();
        if !gone_threads.is_empty() {
            let mut threads = self.threads.write();
            for tid in &gone_threads {
                threads.remove(tid);
            }
        }
        {
            let mut messages = self.messages.write();
            for cid in gone_channels.iter().chain(gone_threads.iter()) {
                messages.remove(cid);
            }
            // Also drop messages of channels that were cached without CHANNELS/THREADS.
            if gone_channels.is_empty() && gone_threads.is_empty() {
                messages.retain(|_, ring| ring.front().is_none_or(|m| m.guild_id != Some(gid)));
            }
        }
        let users: Vec<UserId> = self
            .members
            .write()
            .remove(&gid)
            .map(|m| m.into_keys().collect())
            .unwrap_or_default();
        if !users.is_empty() {
            self.release_users(&users);
        }
        self.roles.write().remove(&gid);
        self.emojis.write().remove(&gid);
        self.stickers.write().remove(&gid);
        self.sounds.write().remove(&gid);
        self.voice_states.write().remove(&gid);
        self.presences.write().remove(&gid);
        self.stage_instances.write().remove(&gid);
        self.scheduled_events.write().remove(&gid);
        removed_guild
    }

    /// Insert or update a single [`Member`] in a guild (write-through / pre-seeding).
    pub fn insert_guild_member(&self, guild_id: GuildId, member: &Member) {
        let guard = self.config.read();
        self.insert_member(guild_id, member, &guard);
        self.enforce_limits(&guard);
    }

    fn insert_member(&self, gid: GuildId, m: &Member, c: &CacheConfig) {
        if let Some(user) = m.user.as_deref() {
            self.insert_member_with_user(gid, m, user, c);
        }
    }

    fn start_insert<'a>(&self, config: &'a CacheConfig) -> Insert<'a> {
        Insert {
            config,
            now: self.clock.now(),
            evicted: Vec::new(),
            full: false,
        }
    }

    /// Insert a single member whose user arrives separately (e.g.
    /// `MESSAGE_CREATE`, where `message.member.user` is `None`).
    fn insert_member_with_user(&self, gid: GuildId, m: &Member, user: &User, c: &CacheConfig) {
        if !c.has(ResourceType::MEMBERS) {
            return;
        }
        let mut insert = self.start_insert(c);
        {
            let mut members = self.members.write();
            let guild = members.entry(gid).or_default();
            let stored = self.store_member(gid, guild, user.id, m, &mut insert);
            if stored == Stored::New {
                self.user_refs.write().add(user.id);
            }
            if stored != Stored::Rejected && c.has(ResourceType::USERS) {
                self.store_user(user, c);
            }
        }
        self.release_users(&insert.evicted);
    }

    /// Insert members with one lock per map instead of one per member.
    fn insert_member_batch(
        &self,
        gid: GuildId,
        list: &[Member],
        c: &CacheConfig,
        with_users: bool,
    ) {
        // Users are reference-counted through member entries, so without
        // members only the current user is kept.
        if !c.has(ResourceType::MEMBERS) || list.is_empty() {
            return;
        }
        let mut insert = self.start_insert(c);
        let mut users = Vec::with_capacity(if with_users { list.len() } else { 0 });
        let mut new_uids = Vec::with_capacity(list.len());
        {
            let mut members = self.members.write();
            let guild = members.entry(gid).or_default();
            guild.reserve(c.member_cap().map_or(list.len(), |cap| list.len().min(cap)));
            for m in list {
                let Some(user) = m.user.as_deref() else {
                    continue;
                };
                match self.store_member(gid, guild, user.id, m, &mut insert) {
                    Stored::Rejected => continue,
                    Stored::New => new_uids.push(user.id),
                    Stored::Known => {}
                }
                if with_users {
                    let mut user = user.clone();
                    strip::user(&mut user, c);
                    users.push((user.id, Arc::new(user)));
                }
            }
            // Still under the member lock: an eviction in between would
            // otherwise miss the references and leave the users behind.
            if !new_uids.is_empty() {
                let mut refs = self.user_refs.write();
                refs.reserve(new_uids.len());
                for uid in new_uids {
                    refs.add(uid);
                }
            }
            if !users.is_empty() {
                self.users.write().extend(users);
            }
        }
        self.release_users(&insert.evicted);
    }

    /// Store or refresh one member entry, honouring the cap per guild.
    fn store_member(
        &self,
        gid: GuildId,
        guild: &mut GuildMembers,
        uid: UserId,
        m: &Member,
        insert: &mut Insert<'_>,
    ) -> Stored {
        let c = insert.config;
        let build = || {
            let mut member = m.without_user();
            member.guild_id = Some(gid);
            strip::member(&mut member, c);
            Arc::new(member)
        };
        if let Some(entry) = guild.get_mut(&uid) {
            entry.last_seen = insert.now;
            // Most events repeat what is stored already.
            if !strip::member_unchanged(&entry.member, m, gid, c) {
                entry.member = build();
            }
            return Stored::Known;
        }
        if let Some(cap) = c.member_cap()
            && guild.len() >= cap
        {
            insert.full = insert.full
                || c.member_cap_policy_kind() == MemberCapPolicy::RejectNew
                || !self.make_member_room(gid, guild, cap, insert);
            if insert.full {
                return Stored::Rejected;
            }
        }
        guild.insert(
            uid,
            CachedMember {
                member: build(),
                last_seen: insert.now,
            },
        );
        Stored::New
    }

    /// Store a user unless the same data is there already.
    fn store_user(&self, user: &User, c: &CacheConfig) {
        if self
            .users
            .read()
            .get(&user.id)
            .is_some_and(|stored| strip::user_unchanged(stored, user, c))
        {
            return;
        }
        let mut user = user.clone();
        strip::user(&mut user, c);
        self.users.write().insert(user.id, Arc::new(user));
    }

    fn member_update(&self, u: &GuildMemberUpdate, c: &CacheConfig) -> Option<Arc<Member>> {
        let mut stored = Stored::Rejected;
        let mut previous = None;
        let mut insert = self.start_insert(c);
        // Kept until the user is stored, see `insert_member_batch`.
        let mut members = self.members.write();
        if c.has(ResourceType::MEMBERS) {
            let guild = members.entry(u.guild_id).or_default();
            if let Some(existing) = guild.get_mut(&u.user.id) {
                existing.last_seen = insert.now;
                previous = Some(Arc::clone(&existing.member));
                let m = Arc::make_mut(&mut existing.member);
                m.roles.clone_from(&u.roles);
                m.nick.clone_from(&u.nick);
                m.avatar.clone_from(&u.avatar);
                m.banner.clone_from(&u.banner);
                if u.joined_at.is_some() {
                    m.joined_at = u.joined_at;
                }
                m.premium_since = u.premium_since;
                if let Some(deaf) = u.deaf {
                    m.deaf = deaf;
                }
                if let Some(mute) = u.mute {
                    m.mute = mute;
                }
                if let Some(pending) = u.pending {
                    m.pending = pending;
                }
                m.communication_disabled_until = u.communication_disabled_until;
                m.avatar_decoration_data
                    .clone_from(&u.avatar_decoration_data);
                m.collectibles.clone_from(&u.collectibles);
                m.flags = u.flags;
                strip::member(m, c);
                stored = Stored::Known;
            } else {
                let m = u.to_member();
                stored = self.store_member(u.guild_id, guild, u.user.id, &m, &mut insert);
                if stored == Stored::New {
                    self.user_refs.write().add(u.user.id);
                }
            }
        }
        if c.has(ResourceType::USERS)
            && (stored != Stored::Rejected || self.users.read().contains_key(&u.user.id))
        {
            self.store_user(&u.user, c);
        }
        drop(members);
        self.release_users(&insert.evicted);
        previous
    }

    fn insert_voice_state(
        &self,
        gid: GuildId,
        v: &VoiceState,
        c: &CacheConfig,
    ) -> Option<Arc<VoiceState>> {
        let mut voice = self.voice_states.write();
        if v.channel_id.is_none() {
            return voice.get_mut(&gid).and_then(|g| g.remove(&v.user_id));
        }
        let mut v = v.clone();
        v.guild_id = Some(gid);
        strip::voice_state(&mut v, c);
        voice.entry(gid).or_default().insert(v.user_id, Arc::new(v))
    }

    /// All presences of a guild with one lock (`GUILD_CREATE`).
    fn replace_presences(&self, gid: GuildId, list: &[PresenceUpdate], c: &CacheConfig) {
        let mut presences = self.presences.write();
        presences.remove(&gid);
        let guild = presences.entry(gid).or_default();
        let cap = c.presence_cap();
        guild.reserve(cap.map_or(list.len(), |cap| list.len().min(cap)));
        for p in list {
            let Some(uid) = p.user.as_ref().map(|u| u.id) else {
                continue;
            };
            if cap.is_some_and(|cap| guild.len() >= cap) && !guild.contains_key(&uid) {
                continue;
            }
            let mut p = p.clone();
            p.guild_id = Some(gid);
            strip::presence(&mut p, c);
            guild.insert(uid, Arc::new(p));
        }
    }

    fn insert_presence(&self, gid: GuildId, p: &PresenceUpdate, c: &CacheConfig) {
        let Some(uid) = p.user.as_ref().map(|u| u.id) else {
            return;
        };
        let mut presences = self.presences.write();
        let guild = presences.entry(gid).or_default();
        if let Some(stored) = guild.get(&uid) {
            // Discord repeats presences, e.g. when only the user changed.
            if strip::presence_unchanged(stored, p, gid, c) {
                return;
            }
        } else if c.presence_cap().is_some_and(|cap| guild.len() >= cap) {
            return;
        }
        let mut p = p.clone();
        p.guild_id = Some(gid);
        strip::presence(&mut p, c);
        guild.insert(uid, Arc::new(p));
    }

    fn message_create(&self, m: &Message, c: &CacheConfig) {
        if c.has(ResourceType::MEMBERS)
            && m.webhook_id.is_none()
            && let (Some(gid), Some(member)) = (m.guild_id, m.member.as_deref())
        {
            self.insert_member_with_user(gid, member, &m.author, c);
        }
        if c.has(ResourceType::CHANNELS)
            && let Some(ch) = self.channels.write().get_mut(&m.channel_id)
        {
            Arc::make_mut(ch).last_message_id = Some(m.id);
        }
        if c.has(ResourceType::THREADS)
            && let Some(t) = self.threads.write().get_mut(&m.channel_id)
        {
            Arc::make_mut(t).last_message_id = Some(m.id);
        }
        let size = c.messages_per_channel();
        if !c.has(ResourceType::MESSAGES) || size == 0 {
            return;
        }
        let mut m = m.clone();
        strip::message(&mut m, c);
        let mut messages = self.messages.write();
        let ring = messages.entry(m.channel_id).or_default();
        ring.push_back(Arc::new(m));
        while ring.len() > size {
            ring.pop_front();
        }
    }

    fn message_update(&self, m: &Message, c: &CacheConfig) -> Option<Arc<Message>> {
        if !c.has(ResourceType::MESSAGES) {
            return None;
        }
        let mut messages = self.messages.write();
        if let Some(slot) = messages
            .get_mut(&m.channel_id)
            .and_then(|ring| ring.iter_mut().find(|x| x.id == m.id))
        {
            let mut m = m.clone();
            strip::message(&mut m, c);
            return Some(std::mem::replace(slot, Arc::new(m)));
        }
        None
    }

    // ---- explicit inserts (backfill) ------------------------------------

    /// Insert messages fetched elsewhere, e.g. over REST at startup (the
    /// cache never fetches by itself). The same switches apply as for live
    /// events: nothing is stored unless [`ResourceType::MESSAGES`] is on and
    /// the per-channel size is above 0; parts that are off are cleared.
    ///
    /// Messages are merged by id with what is cached; an entry that is
    /// already cached wins (live events are newer). The channel keeps the
    /// newest `message_cache_size` messages, oldest first. Messages of other
    /// channels are ignored. Returns how many new messages were stored.
    pub fn insert_messages(
        &self,
        channel: ChannelId,
        messages: impl IntoIterator<Item = Message>,
    ) -> usize {
        let guard = self.config.read();
        let c: &CacheConfig = &guard;
        let size = c.messages_per_channel();
        if !c.has(ResourceType::MESSAGES) || size == 0 {
            return 0;
        }
        let mut store = self.messages.write();
        let ring = store.entry(channel).or_default();
        let mut merged: BTreeMap<Id<MessageMarker>, Arc<Message>> =
            ring.drain(..).map(|m| (m.id, m)).collect();
        let mut added = Vec::new();
        for mut m in messages {
            if m.channel_id != channel || merged.contains_key(&m.id) {
                continue;
            }
            strip::message(&mut m, c);
            added.push(m.id);
            merged.insert(m.id, Arc::new(m));
        }
        let skip = merged.len().saturating_sub(size);
        ring.extend(merged.into_values().skip(skip));
        let kept: HashSet<_> = ring.iter().map(|m| m.id).collect();
        added.iter().filter(|id| kept.contains(id)).count()
    }

    /// Insert members fetched elsewhere (member chunks, REST). Same rules as
    /// live events: needs [`ResourceType::MEMBERS`] (users also need
    /// [`ResourceType::USERS`]), honours the member cap and part switches.
    /// Members without a `user` are skipped. Returns how many members the
    /// guild has in the cache afterwards.
    pub fn insert_members(
        &self,
        guild: GuildId,
        members: impl IntoIterator<Item = Member>,
    ) -> usize {
        let guard = self.config.read();
        let c: &CacheConfig = &guard;
        if !c.has(ResourceType::MEMBERS) {
            return 0;
        }
        let members: Vec<Member> = members.into_iter().collect();
        self.insert_member_batch(guild, &members, c, c.has(ResourceType::USERS));
        self.enforce_limits(c);
        self.members.read().get(&guild).map_or(0, HashMap::len)
    }

    /// Insert or update a single guild (e.g. for write-through after a REST
    /// fetch), respecting [`ResourceType::GUILDS`] and configured parts.
    pub fn insert_guild(&self, mut guild: Guild) {
        let guard = self.config.read();
        let c: &CacheConfig = &guard;
        if !c.has(ResourceType::GUILDS) {
            return;
        }
        strip::guild(&mut guild, c);
        self.guilds.write().insert(guild.id, Arc::new(guild));
    }

    /// Insert or update a single channel or thread (e.g. for write-through
    /// after a REST fetch), respecting [`ResourceType::CHANNELS`] /
    /// [`ResourceType::THREADS`] and configured parts.
    pub fn insert_channel(&self, mut channel: Channel) {
        let guard = self.config.read();
        let c: &CacheConfig = &guard;
        let is_thread = channel.kind.is_thread();
        let resource = if is_thread {
            ResourceType::THREADS
        } else {
            ResourceType::CHANNELS
        };
        if !c.has(resource) {
            return;
        }
        strip::channel(&mut channel, c);
        let id = channel.id;
        let guild_id = channel.guild_id;
        if is_thread {
            self.threads.write().insert(id, Arc::new(channel));
            if let Some(gid) = guild_id {
                self.guild_threads
                    .write()
                    .entry(gid)
                    .or_default()
                    .insert(id);
            }
        } else {
            self.channels.write().insert(id, Arc::new(channel));
            if let Some(gid) = guild_id {
                self.guild_channels
                    .write()
                    .entry(gid)
                    .or_default()
                    .insert(id);
            }
        }
    }

    /// Insert or update a single user (e.g. for write-through after a REST
    /// fetch), respecting [`ResourceType::USERS`] and [`CacheConfig::max_users`]
    /// (skipped when the cache is full of protected users).
    pub fn insert_user(&self, mut user: User) {
        let guard = self.config.read();
        let c: &CacheConfig = &guard;
        if !c.has(ResourceType::USERS) {
            return;
        }
        strip::user(&mut user, c);
        if let Some(cap) = c.max_users_cap()
            && !self.users.read().contains_key(&user.id)
            && !self.make_user_room(cap)
        {
            return;
        }
        self.users.write().insert(user.id, Arc::new(user));
    }

    // ---- lookups -------------------------------------------------------

    /// The bot user (from `READY` / `USER_UPDATE`; needs [`ResourceType::USERS`]).
    pub fn current_user(&self) -> Option<Arc<User>> {
        self.current_user.read().clone()
    }

    /// Guild by id.
    pub fn guild(&self, id: GuildId) -> Option<Arc<Guild>> {
        self.guilds.read().get(&id).cloned()
    }

    /// Member count of a guild (from `GUILD_CREATE`, maintained on member add/remove).
    pub fn guild_member_count(&self, id: GuildId) -> Option<u32> {
        self.guild_member_counts.read().get(&id).copied()
    }

    /// Ids of all cached (available) guilds.
    pub fn guild_ids(&self) -> Vec<GuildId> {
        self.guilds.read().keys().copied().collect()
    }

    /// Whether the guild is known to be unavailable (outage or not yet loaded).
    pub fn is_unavailable(&self, id: GuildId) -> bool {
        self.unavailable.read().contains(&id)
    }

    /// Channel (not thread) by id.
    pub fn channel(&self, id: ChannelId) -> Option<Arc<Channel>> {
        self.channels.read().get(&id).cloned()
    }

    /// Channels of a guild.
    pub fn guild_channels(&self, guild: GuildId) -> Vec<Arc<Channel>> {
        let ids: Vec<ChannelId> = self
            .guild_channels
            .read()
            .get(&guild)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        if ids.is_empty() {
            return Vec::new();
        }
        let channels = self.channels.read();
        ids.into_iter()
            .filter_map(|id| channels.get(&id).cloned())
            .collect()
    }

    /// Thread by id.
    pub fn thread(&self, id: ChannelId) -> Option<Arc<Channel>> {
        self.threads.read().get(&id).cloned()
    }

    /// Threads of a guild.
    pub fn guild_threads(&self, guild: GuildId) -> Vec<Arc<Channel>> {
        let ids: Vec<ChannelId> = self
            .guild_threads
            .read()
            .get(&guild)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default();
        if ids.is_empty() {
            return Vec::new();
        }
        let threads = self.threads.read();
        ids.into_iter()
            .filter_map(|id| threads.get(&id).cloned())
            .collect()
    }

    /// User by id.
    pub fn user(&self, id: UserId) -> Option<Arc<User>> {
        self.users.read().get(&id).cloned()
    }

    /// Member of a guild (without `user`; use [`Self::user`]).
    pub fn member(&self, guild: GuildId, user: UserId) -> Option<Arc<Member>> {
        self.members
            .read()
            .get(&guild)
            .and_then(|g| g.get(&user))
            .map(|m| Arc::clone(&m.member))
    }

    /// All cached members of a guild.
    pub fn guild_members(&self, guild: GuildId) -> Vec<Arc<Member>> {
        self.members
            .read()
            .get(&guild)
            .map(|g| g.values().map(|m| Arc::clone(&m.member)).collect())
            .unwrap_or_default()
    }

    /// All cached members of a guild with their user id (members are stored
    /// without `user`; the id is the map key).
    pub fn guild_members_with_ids(&self, guild: GuildId) -> Vec<(UserId, Arc<Member>)> {
        self.members
            .read()
            .get(&guild)
            .map(|g| {
                g.iter()
                    .map(|(&uid, m)| (uid, Arc::clone(&m.member)))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// User ids of all cached members of a guild (avoids cloning `Arc<Member>`
    /// when only ids are needed, e.g. for counting users/bots via [`Self::user`]).
    pub fn guild_member_ids(&self, guild: GuildId) -> Vec<UserId> {
        self.members
            .read()
            .get(&guild)
            .map(|g| g.keys().copied().collect())
            .unwrap_or_default()
    }

    /// Role by guild and id.
    pub fn role(&self, guild: GuildId, role: Id<RoleMarker>) -> Option<Arc<Role>> {
        get_by_guild(&self.roles, guild, &role)
    }

    /// Roles of a guild.
    pub fn guild_roles(&self, guild: GuildId) -> Vec<Arc<Role>> {
        all_by_guild(&self.roles, guild)
    }

    /// Channel permissions for `user` in `channel` (or a thread). Needs the
    /// guild, member, roles and channel in cache. Names the missing resource
    /// when something is off.
    pub fn permissions(
        &self,
        guild: GuildId,
        user: UserId,
        channel: ChannelId,
    ) -> Result<cordex_model::Permissions, PermissionCacheError> {
        use cordex_model::permission_calc;
        use cordex_model::timestamp::Timestamp;

        {
            let config = self.config.read();
            if !config.has_part(CacheParts::MEMBER_ROLES) {
                return Err(PermissionCacheError::MemberRolesOff);
            }
            if !config.has_part(CacheParts::CHANNEL_OVERWRITES) {
                return Err(PermissionCacheError::OverwritesOff);
            }
        }
        let g = self.guild(guild).ok_or(PermissionCacheError::Guild)?;
        let member = self
            .member(guild, user)
            .ok_or(PermissionCacheError::Member)?;
        let mut ch = self
            .channel(channel)
            .or_else(|| self.thread(channel))
            .ok_or(PermissionCacheError::Channel)?;
        // Threads have no overwrites; Discord uses the parent channel's.
        if ch.is_thread() {
            let parent = ch.parent_id.ok_or(PermissionCacheError::Channel)?;
            ch = self.channel(parent).ok_or(PermissionCacheError::Channel)?;
        }
        let everyone_role = self
            .role(guild, guild.cast())
            .ok_or(PermissionCacheError::Roles)?;
        let role_perms = member
            .roles
            .iter()
            .map(|id| self.role(guild, *id).map(|r| r.permissions))
            .collect::<Option<Vec<_>>>()
            .ok_or(PermissionCacheError::Roles)?;
        let owner_id = g.owner_id.ok_or(PermissionCacheError::Guild)?;
        let now_ms = match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
            Err(_) => 0,
        };
        let timed_out = member.is_timed_out(Timestamp::from_millis(now_ms));
        Ok(permission_calc::channel_permissions(
            owner_id == user,
            everyone_role.permissions,
            role_perms,
            &ch.permission_overwrites,
            guild.cast(),
            user,
            &member.roles,
            timed_out,
        ))
    }

    /// Whether `moderator` can moderate `target` in `guild` according to
    /// Discord's role hierarchy rules. Needs the guild, both members and their
    /// roles in cache.
    pub fn can_moderate(
        &self,
        guild: GuildId,
        moderator: UserId,
        target: UserId,
    ) -> Result<bool, PermissionCacheError> {
        use cordex_model::permission_calc;

        if !self.config.read().has_part(CacheParts::MEMBER_ROLES) {
            return Err(PermissionCacheError::MemberRolesOff);
        }
        let g = self.guild(guild).ok_or(PermissionCacheError::Guild)?;
        let owner_id = g.owner_id.ok_or(PermissionCacheError::Guild)?;
        if target == owner_id {
            return Ok(false);
        }
        if moderator == owner_id {
            return Ok(true);
        }
        let mod_member = self
            .member(guild, moderator)
            .ok_or(PermissionCacheError::Member)?;
        let target_member = self
            .member(guild, target)
            .ok_or(PermissionCacheError::Member)?;
        let mod_roles: Vec<Arc<Role>> = mod_member
            .roles
            .iter()
            .map(|id| self.role(guild, *id))
            .collect::<Option<Vec<_>>>()
            .ok_or(PermissionCacheError::Roles)?;
        let target_roles: Vec<Arc<Role>> = target_member
            .roles
            .iter()
            .map(|id| self.role(guild, *id))
            .collect::<Option<Vec<_>>>()
            .ok_or(PermissionCacheError::Roles)?;
        Ok(permission_calc::can_moderate(
            owner_id,
            moderator,
            mod_roles.iter().map(Arc::as_ref),
            target,
            target_roles.iter().map(Arc::as_ref),
        ))
    }

    /// Emoji by guild and id.
    pub fn emoji(&self, guild: GuildId, emoji: Id<EmojiMarker>) -> Option<Arc<Emoji>> {
        get_by_guild(&self.emojis, guild, &emoji)
    }

    /// Emojis of a guild.
    pub fn guild_emojis(&self, guild: GuildId) -> Vec<Arc<Emoji>> {
        all_by_guild(&self.emojis, guild)
    }

    /// Sticker by guild and id.
    pub fn sticker(&self, guild: GuildId, sticker: Id<StickerMarker>) -> Option<Arc<Sticker>> {
        get_by_guild(&self.stickers, guild, &sticker)
    }

    /// Stickers of a guild.
    pub fn guild_stickers(&self, guild: GuildId) -> Vec<Arc<Sticker>> {
        all_by_guild(&self.stickers, guild)
    }

    /// Soundboard sound by guild and id.
    pub fn soundboard_sound(
        &self,
        guild: GuildId,
        sound: Id<SoundMarker>,
    ) -> Option<Arc<SoundboardSound>> {
        get_by_guild(&self.sounds, guild, &sound)
    }

    /// Soundboard sounds of a guild.
    pub fn guild_soundboard_sounds(&self, guild: GuildId) -> Vec<Arc<SoundboardSound>> {
        all_by_guild(&self.sounds, guild)
    }

    /// Voice state of a user in a guild.
    pub fn voice_state(&self, guild: GuildId, user: UserId) -> Option<Arc<VoiceState>> {
        get_by_guild(&self.voice_states, guild, &user)
    }

    /// All voice states of a guild.
    pub fn guild_voice_states(&self, guild: GuildId) -> Vec<Arc<VoiceState>> {
        all_by_guild(&self.voice_states, guild)
    }

    /// Voice states of everyone connected to `channel`.
    pub fn channel_voice_states(&self, guild: GuildId, channel: ChannelId) -> Vec<Arc<VoiceState>> {
        all_by_guild(&self.voice_states, guild)
            .into_iter()
            .filter(|v| v.channel_id == Some(channel))
            .collect()
    }

    /// Presence of a user in a guild.
    pub fn presence(&self, guild: GuildId, user: UserId) -> Option<Arc<PresenceUpdate>> {
        get_by_guild(&self.presences, guild, &user)
    }

    /// Stage instance by guild and id.
    pub fn stage_instance(
        &self,
        guild: GuildId,
        id: Id<StageMarker>,
    ) -> Option<Arc<StageInstance>> {
        get_by_guild(&self.stage_instances, guild, &id)
    }

    /// Scheduled event by guild and id.
    pub fn scheduled_event(
        &self,
        guild: GuildId,
        id: Id<ScheduledEventMarker>,
    ) -> Option<Arc<ScheduledEvent>> {
        get_by_guild(&self.scheduled_events, guild, &id)
    }

    /// Scheduled events of a guild.
    pub fn guild_scheduled_events(&self, guild: GuildId) -> Vec<Arc<ScheduledEvent>> {
        all_by_guild(&self.scheduled_events, guild)
    }

    /// Cached message by channel and id.
    pub fn message(&self, channel: ChannelId, id: Id<MessageMarker>) -> Option<Arc<Message>> {
        self.messages
            .read()
            .get(&channel)
            .and_then(|ring| ring.iter().find(|m| m.id == id).cloned())
    }

    /// Cached messages of a channel, oldest first.
    pub fn channel_messages(&self, channel: ChannelId) -> Vec<Arc<Message>> {
        self.messages
            .read()
            .get(&channel)
            .map(|ring| ring.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Entry counts per resource.
    pub fn stats(&self) -> CacheStats {
        fn len<K, V>(map: &RwLock<IdMap<K, V>>) -> usize {
            map.read().len()
        }
        fn count<K, V>(map: &RwLock<IdMap<GuildId, IdMap<K, V>>>) -> usize {
            map.read().values().map(HashMap::len).sum()
        }
        // Each lock is released inside its helper. Guards in the struct
        // literal itself would all be held until the end of the literal and
        // could deadlock with updates that lock in another order.
        let unavailable_guilds = self.unavailable.read().len();
        CacheStats {
            guilds: len(&self.guilds),
            unavailable_guilds,
            channels: len(&self.channels),
            threads: len(&self.threads),
            users: len(&self.users),
            members: count(&self.members),
            roles: count(&self.roles),
            emojis: count(&self.emojis),
            stickers: count(&self.stickers),
            soundboard_sounds: count(&self.sounds),
            voice_states: count(&self.voice_states),
            presences: count(&self.presences),
            stage_instances: count(&self.stage_instances),
            scheduled_events: count(&self.scheduled_events),
            messages: self.message_count(),
        }
    }

    fn message_count(&self) -> usize {
        self.messages.read().values().map(VecDeque::len).sum()
    }
}

/// What `InMemoryCache::store_member` did.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stored {
    /// New entry; needs a user reference.
    New,
    /// The entry existed and is up to date now.
    Known,
    /// The guild is at its member cap.
    Rejected,
}

fn same_emoji(a: &Emoji, b: &Emoji) -> bool {
    match (a.id, b.id) {
        (Some(x), Some(y)) => x == y,
        (None, None) => a.name == b.name,
        _ => false,
    }
}

fn replace_guild_channels(
    map: &Flat<ChannelId, Channel>,
    index: &RwLock<IdMap<GuildId, IdSet<ChannelId>>>,
    gid: GuildId,
    list: &[Channel],
    c: &CacheConfig,
) {
    let old_ids = index.write().remove(&gid).unwrap_or_default();
    let mut new_ids = IdSet::with_capacity_and_hasher(list.len(), BuildHasherDefault::default());
    {
        let mut channels = map.write();
        for cid in old_ids {
            channels.remove(&cid);
        }
        channels.reserve(list.len());
        for ch in list {
            let mut ch = ch.clone();
            ch.guild_id = Some(gid);
            strip::channel(&mut ch, c);
            new_ids.insert(ch.id);
            channels.insert(ch.id, Arc::new(ch));
        }
    }
    if !new_ids.is_empty() {
        index.write().insert(gid, new_ids);
    }
}

fn insert_by_guild<K: Eq + Hash, V>(map: &ByGuild<K, V>, gid: GuildId, key: K, value: V) {
    map.write()
        .entry(gid)
        .or_default()
        .insert(key, Arc::new(value));
}

fn replace_guild<K: Eq + Hash, V>(
    map: &ByGuild<K, V>,
    gid: GuildId,
    items: impl Iterator<Item = (K, V)>,
) {
    let entries: IdMap<K, Arc<V>> = items.map(|(k, v)| (k, Arc::new(v))).collect();
    map.write().insert(gid, entries);
}

fn get_by_guild<K: Eq + Hash, V>(map: &ByGuild<K, V>, gid: GuildId, key: &K) -> Option<Arc<V>> {
    map.read().get(&gid).and_then(|g| g.get(key)).cloned()
}

fn all_by_guild<K, V>(map: &ByGuild<K, V>, gid: GuildId) -> Vec<Arc<V>> {
    map.read()
        .get(&gid)
        .map(|g| g.values().cloned().collect())
        .unwrap_or_default()
}

fn clear_unless<K, V>(enabled: bool, map: &ByGuild<K, V>) {
    if !enabled {
        map.write().clear();
    }
}

fn restrip_flat<K, V: Clone>(map: &Flat<K, V>, f: impl Fn(&mut V)) {
    for v in map.write().values_mut() {
        f(Arc::make_mut(v));
    }
}

fn restrip_by_guild<K, V: Clone>(map: &ByGuild<K, V>, f: impl Fn(&mut V)) {
    for g in map.write().values_mut() {
        for v in g.values_mut() {
            f(Arc::make_mut(v));
        }
    }
}

fn trim_by_guild<K: Clone + Eq + Hash, V>(map: &ByGuild<K, V>, cap: usize) {
    for g in map.write().values_mut() {
        if g.len() > cap {
            let extra: Vec<K> = g.keys().skip(cap).cloned().collect();
            for k in extra {
                g.remove(&k);
            }
        }
    }
}

fn shrink_by_guild<K: Eq + Hash, V>(map: &ByGuild<K, V>) {
    let mut outer = map.write();
    for inner in outer.values_mut() {
        inner.shrink_to_fit();
    }
    outer.shrink_to_fit();
}
