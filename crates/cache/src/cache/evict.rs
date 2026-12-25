//! Member and user limits: expiry, eviction and the user reference counts.
//!
//! Lock order, for code that needs more than one of them at a time:
//! `members` → `voice_states` / `bot_id` (read only) → `user_refs` → `users`.

use std::sync::Arc;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use cordex_model::guild::Member;
use cordex_model::id::Id;

use super::{GuildId, IdMap, IdSet, InMemoryCache, UserId};
use crate::config::{CacheConfig, ResourceType};

/// Maps smaller than this keep their capacity after evictions.
const MIN_SHRINK_CAPACITY: usize = 64;

/// A member and when an event last carried it.
#[derive(Debug, Clone)]
pub(super) struct CachedMember {
    pub(super) member: Arc<Member>,
    /// [`Clock`] milliseconds. A `u32` would not make the entry smaller
    /// because of its alignment.
    pub(super) last_seen: u64,
}

pub(super) type GuildMembers = IdMap<UserId, CachedMember>;

/// Milliseconds since the cache was created.
#[derive(Debug)]
pub(super) struct Clock {
    start: Instant,
    #[cfg(test)]
    skew: AtomicU64,
}

impl Default for Clock {
    fn default() -> Self {
        Self {
            start: Instant::now(),
            #[cfg(test)]
            skew: AtomicU64::new(0),
        }
    }
}

impl Clock {
    pub(super) fn now(&self) -> u64 {
        let now = millis(self.start.elapsed());
        #[cfg(test)]
        let now = now + self.skew.load(Ordering::Relaxed);
        now
    }

    #[cfg(test)]
    pub(super) fn advance(&self, by: Duration) {
        self.skew.fetch_add(millis(by), Ordering::Relaxed);
    }
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Number of guilds with a member entry for each user.
#[derive(Debug, Default)]
pub(super) struct UserRefs {
    counts: IdMap<UserId, u32>,
    /// Sum of all counts, i.e. member entries over all guilds.
    total: usize,
}

impl UserRefs {
    pub(super) fn add(&mut self, uid: UserId) {
        *self.counts.entry(uid).or_insert(0) += 1;
        self.total += 1;
    }

    /// Whether this was the last reference.
    fn release(&mut self, uid: UserId) -> bool {
        let Some(count) = self.counts.get_mut(&uid) else {
            return false;
        };
        self.total -= 1;
        *count -= 1;
        let last = *count == 0;
        if last {
            self.counts.remove(&uid);
        }
        last
    }

    pub(super) fn reserve(&mut self, additional: usize) {
        self.counts.reserve(additional);
    }

    pub(super) fn clear(&mut self) {
        self.counts.clear();
        self.total = 0;
    }

    pub(super) fn shrink_to_fit(&mut self) {
        self.counts.shrink_to_fit();
    }
}

/// Decides when a global limit is worth a scan. When protected entries keep
/// the cache above its cap, the next scan waits for more growth instead of
/// running on every insert.
#[derive(Debug, Default)]
pub(super) struct Gate(AtomicUsize);

impl Gate {
    fn is_over(&self, len: usize, cap: usize) -> bool {
        len > cap.max(self.0.load(Ordering::Relaxed))
    }

    fn evicted_to(&self, len: usize, cap: usize) {
        let next = if len > cap { len + block(cap) } else { 0 };
        self.0.store(next, Ordering::Relaxed);
    }

    pub(super) fn reset(&self) {
        self.0.store(0, Ordering::Relaxed);
    }
}

/// Entries freed at once when a cap is hit (10 %, at least one).
fn block(cap: usize) -> usize {
    (cap / 10).max(1)
}

/// Members no limit removes: the bot and everyone in a voice channel.
pub(super) struct Protected {
    bot: Option<UserId>,
    voice: IdMap<GuildId, IdSet<UserId>>,
}

impl Protected {
    fn contains(&self, gid: GuildId, uid: UserId) -> bool {
        self.bot == Some(uid) || self.voice.get(&gid).is_some_and(|g| g.contains(&uid))
    }
}

/// One insert operation: shared settings, and what it pushed out.
pub(super) struct Insert<'a> {
    pub(super) config: &'a CacheConfig,
    pub(super) now: u64,
    /// Users whose member entry was evicted; release them afterwards.
    pub(super) evicted: Vec<UserId>,
    /// The guild is full and nothing can be evicted (skips further scans).
    pub(super) full: bool,
}

impl InMemoryCache {
    /// Remove members that no event carried for longer than
    /// [`CacheConfig::member_ttl`], and users left without a member entry.
    /// Returns how many members were removed (always 0 without a TTL).
    ///
    /// [`Self::update`] does this by itself every tenth of the TTL (at least
    /// one second, at most five minutes apart), so members live up to that
    /// much longer. Call it yourself to expire members at an exact time or
    /// while no events arrive. The bot itself and members in a cached voice
    /// state never expire.
    ///
    /// Maps that are mostly empty afterwards give memory back; call
    /// [`Self::shrink_to_fit`] to release all spare capacity.
    pub fn sweep_expired(&self) -> usize {
        let guard = self.config.read();
        self.sweep(&guard, self.clock.now())
    }

    /// [`Self::sweep_expired`], when the last sweep is long enough ago.
    pub(super) fn sweep_if_due(&self, c: &CacheConfig) {
        let Some(ttl) = c.member_ttl_duration() else {
            return;
        };
        let now = self.clock.now();
        let due = self.next_sweep.load(Ordering::Relaxed);
        if now < due {
            return;
        }
        let pause = (ttl / 10).clamp(Duration::from_secs(1), Duration::from_mins(5));
        // Only one of several concurrent updates sweeps.
        if self
            .next_sweep
            .compare_exchange(
                due,
                now + millis(pause),
                Ordering::Relaxed,
                Ordering::Relaxed,
            )
            .is_ok()
        {
            self.sweep(c, now);
        }
    }

    fn sweep(&self, c: &CacheConfig, now: u64) -> usize {
        let Some(ttl) = c.member_ttl_duration().map(millis) else {
            return 0;
        };
        let is_expired = |m: &CachedMember| now.saturating_sub(m.last_seen) > ttl;
        let protected = self.protected();
        // Search under the read lock so lookups go on during the scan.
        let expired: Vec<(GuildId, UserId)> = self
            .members
            .read()
            .iter()
            .flat_map(|(&gid, guild)| {
                guild
                    .iter()
                    .filter(|(_, m)| is_expired(m))
                    .map(move |(&uid, _)| (gid, uid))
            })
            .filter(|&(gid, uid)| !protected.contains(gid, uid))
            .collect();
        if expired.is_empty() {
            return 0;
        }
        let mut removed = Vec::with_capacity(expired.len());
        {
            let mut members = self.members.write();
            for (gid, uid) in expired {
                // An event may have refreshed the member since the search.
                if let Some(guild) = members.get_mut(&gid)
                    && guild.get(&uid).is_some_and(is_expired)
                {
                    guild.remove(&uid);
                    removed.push(uid);
                }
            }
            tidy(&mut members);
        }
        self.release_users(&removed);
        removed.len()
    }

    /// Evict excess cached members so every guild holds at most
    /// `max_per_guild` entries. Members seen longest ago go first; the bot's
    /// own user and members in a voice channel only when nothing else is
    /// left. Releases orphaned users and returns the total number of evicted
    /// member entries.
    pub fn prune_members(&self, max_per_guild: usize) -> usize {
        let protected = self.protected();
        let mut removed = Vec::new();
        {
            let mut members = self.members.write();
            for (&gid, guild) in members.iter_mut() {
                let excess = guild.len().saturating_sub(max_per_guild);
                let candidates = guild
                    .iter()
                    .map(|(&uid, m)| ((protected.contains(gid, uid), m.last_seen), uid))
                    .collect();
                for uid in smallest(candidates, excess) {
                    guild.remove(&uid);
                    removed.push(uid);
                }
            }
            tidy(&mut members);
        }
        self.release_users(&removed);
        removed.len()
    }

    /// Apply the limits over all guilds (`max_members_total`, `max_users`).
    pub(super) fn enforce_limits(&self, c: &CacheConfig) {
        if let Some(cap) = c.total_member_cap() {
            let len = self.user_refs.read().total;
            if self.total_gate.is_over(len, cap) {
                self.evict_members(cap - cap / 10);
                self.total_gate.evicted_to(self.user_refs.read().total, cap);
            }
        }
        if let Some(cap) = c.max_users_cap() {
            let len = self.users.read().len();
            if self.users_gate.is_over(len, cap) {
                self.evict_users(cap - cap / 10);
                self.users_gate.evicted_to(self.users.read().len(), cap);
            }
        }
    }

    /// Make sure one more user fits; `false` when everyone is protected.
    pub(super) fn make_user_room(&self, cap: usize) -> bool {
        if self.users.read().len() < cap {
            return true;
        }
        self.evict_users(cap.saturating_sub(block(cap)));
        self.users.read().len() < cap
    }

    /// Reduce the members of all guilds to `target`, longest unseen first.
    fn evict_members(&self, target: usize) {
        let protected = self.protected();
        let mut removed = Vec::new();
        {
            let mut members = self.members.write();
            let len: usize = members.values().map(IdMap::len).sum();
            let candidates = members
                .iter()
                .flat_map(|(&gid, guild)| {
                    guild.iter().map(move |(&uid, m)| (m.last_seen, (gid, uid)))
                })
                .filter(|&(_, (gid, uid))| !protected.contains(gid, uid))
                .collect();
            for (gid, uid) in smallest(candidates, len.saturating_sub(target)) {
                if let Some(guild) = members.get_mut(&gid) {
                    guild.remove(&uid);
                    removed.push(uid);
                }
            }
            tidy(&mut members);
        }
        self.release_users(&removed);
    }

    /// Reduce the user store to `target`. Users without a member entry go
    /// first, then those seen longest ago in any guild, together with their
    /// member entries in all guilds (which hold most of the memory).
    fn evict_users(&self, target: usize) {
        let protected = self.protected();
        let voice: IdSet<UserId> = protected.voice.values().flatten().copied().collect();
        let mut removed = Vec::new();
        let victims: IdSet<UserId> = {
            let mut members = self.members.write();
            // `None` (no member entry) sorts before every time.
            let mut seen: IdMap<UserId, Option<u64>> =
                self.users.read().keys().map(|&uid| (uid, None)).collect();
            for (uid, m) in members.values().flatten() {
                if let Some(last) = seen.get_mut(uid) {
                    *last = (*last).max(Some(m.last_seen));
                }
            }
            let excess = seen.len().saturating_sub(target);
            let candidates = seen
                .into_iter()
                .filter(|(uid, _)| protected.bot != Some(*uid) && !voice.contains(uid))
                .map(|(uid, last)| (last, uid))
                .collect();
            let victims: IdSet<UserId> = smallest(candidates, excess).collect();
            if victims.is_empty() {
                return;
            }
            for guild in members.values_mut() {
                guild.retain(|uid, _| {
                    let keep = !victims.contains(uid);
                    if !keep {
                        removed.push(*uid);
                    }
                    keep
                });
            }
            tidy(&mut members);
            victims
        };
        self.release_users(&removed);
        // What is left had no member entry (unless it came back meanwhile).
        let refs = self.user_refs.read();
        let mut users = self.users.write();
        for uid in victims {
            if !refs.counts.contains_key(&uid) {
                users.remove(&uid);
            }
        }
    }

    /// Free a block of entries in a guild at its member cap. Entries of the
    /// running insert are kept, so a batch does not evict itself.
    pub(super) fn make_member_room(
        &self,
        gid: GuildId,
        guild: &mut GuildMembers,
        cap: usize,
        insert: &mut Insert<'_>,
    ) -> bool {
        let protected = self.protected();
        let excess = guild.len().saturating_sub(cap.saturating_sub(block(cap)));
        let candidates = guild
            .iter()
            .filter(|&(&uid, m)| m.last_seen < insert.now && !protected.contains(gid, uid))
            .map(|(&uid, m)| (m.last_seen, uid))
            .collect();
        for uid in smallest(candidates, excess) {
            guild.remove(&uid);
            insert.evicted.push(uid);
        }
        guild.len() < cap
    }

    /// Drop one reference per entry of `uids`, and the users without any
    /// left (never the bot itself).
    pub(super) fn release_users(&self, uids: &[UserId]) {
        if uids.is_empty() {
            return;
        }
        let bot = *self.bot_id.read();
        let mut refs = self.user_refs.write();
        // Both locks, so a member inserted meanwhile keeps its user.
        let mut users = self.users.write();
        for &uid in uids {
            if refs.release(uid) && bot != Some(uid) {
                users.remove(&uid);
            }
        }
        shrink_sparse(&mut refs.counts);
        shrink_sparse(&mut users);
    }

    fn protected(&self) -> Protected {
        // Without the resource the map is empty and nobody is protected.
        let voice = self
            .voice_states
            .read()
            .iter()
            .map(|(&gid, g)| (gid, g.keys().copied().collect()))
            .collect();
        Protected {
            bot: *self.bot_id.read(),
            voice,
        }
    }

    /// Automatic part of the limits, after each event.
    pub(super) fn after_member_event(&self, c: &CacheConfig) {
        if c.has(ResourceType::MEMBERS) {
            self.sweep_if_due(c);
        }
        self.enforce_limits(c);
    }
}

#[cfg(test)]
impl InMemoryCache {
    /// Let time pass without sleeping.
    pub(crate) fn advance(&self, by: Duration) {
        self.clock.advance(by);
    }

    /// Check that reference counts match the member entries and that every
    /// user of a member is stored exactly as long as it is referenced.
    pub(crate) fn assert_consistent(&self) {
        let mut expected: IdMap<UserId, u32> = IdMap::default();
        for guild in self.members.read().values() {
            for &uid in guild.keys() {
                *expected.entry(uid).or_insert(0) += 1;
            }
        }
        let refs = self.user_refs.read();
        assert_eq!(refs.counts, expected);
        assert_eq!(
            refs.total,
            expected.values().map(|&n| n as usize).sum::<usize>()
        );
        let bot = *self.bot_id.read();
        for uid in self.users.read().keys() {
            assert!(
                bot == Some(*uid) || expected.contains_key(uid),
                "user {uid} has no member entry"
            );
        }
    }
}

/// The `count` entries with the smallest keys, without sorting all of them.
fn smallest<K: Ord + Copy, V>(mut all: Vec<(K, V)>, count: usize) -> impl Iterator<Item = V> {
    if count > 0 && count < all.len() {
        all.select_nth_unstable_by_key(count - 1, |(key, _)| *key);
    }
    all.truncate(count);
    all.into_iter().map(|(_, value)| value)
}

/// Drop empty guilds and give back the capacity of sparse ones.
fn tidy(members: &mut IdMap<GuildId, GuildMembers>) {
    members.retain(|_, guild| !guild.is_empty());
    for guild in members.values_mut() {
        shrink_sparse(guild);
    }
}

/// Hash maps never shrink by themselves. Doing it only below a quarter of
/// the capacity keeps the cost amortized.
fn shrink_sparse<M, V>(map: &mut IdMap<Id<M>, V>) {
    if map.capacity() > MIN_SHRINK_CAPACITY && map.len() < map.capacity() / 4 {
        map.shrink_to(map.len() * 2);
    }
}
