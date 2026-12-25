//! Clear the parts of an entry that the configuration switches off.

use cordex_model::channel::Channel;
use cordex_model::gateway::presence::PresenceUpdate;
use cordex_model::guild::{Guild, Member};
use cordex_model::id::Id;
use cordex_model::id::marker::GuildMarker;
use cordex_model::message::Message;
use cordex_model::user::User;
use cordex_model::voice::VoiceState;

use crate::config::{CacheConfig, CacheParts};

pub(crate) fn user(u: &mut User, c: &CacheConfig) {
    if !c.has_part(CacheParts::USER_PROFILE) {
        u.avatar = None;
        u.banner = None;
        u.accent_color = None;
        u.avatar_decoration_data = None;
        u.collectibles = None;
        u.primary_guild = None;
    }
    // Never keep account-private fields the bot may receive about itself.
    u.email = None;
}

/// Members are stored without `user`; the user lives in the user store.
pub(crate) fn member(m: &mut Member, c: &CacheConfig) {
    m.user = None;
    if !c.has_part(CacheParts::MEMBER_ROLES) {
        m.roles = Box::default();
    }
    if !c.has_part(CacheParts::MEMBER_PROFILE) {
        m.nick = None;
        m.avatar = None;
        m.banner = None;
        m.avatar_decoration_data = None;
        m.collectibles = None;
    }
}

/// `on` parts must match, switched-off ones must be cleared.
fn part_unchanged<T: PartialEq + Default>(on: bool, stored: &T, new: &T) -> bool {
    if on {
        stored == new
    } else {
        *stored == T::default()
    }
}

/// Whether storing `new` for `gid` would give `stored` again. Saves the
/// clone; a field missing here would go stale, which a test guards.
pub(crate) fn member_unchanged(
    stored: &Member,
    new: &Member,
    gid: Id<GuildMarker>,
    c: &CacheConfig,
) -> bool {
    let profile = c.has_part(CacheParts::MEMBER_PROFILE);
    stored.guild_id == Some(gid)
        && stored.joined_at == new.joined_at
        && stored.premium_since == new.premium_since
        && stored.deaf == new.deaf
        && stored.mute == new.mute
        && stored.flags == new.flags
        && stored.pending == new.pending
        && stored.permissions == new.permissions
        && stored.communication_disabled_until == new.communication_disabled_until
        && part_unchanged(
            c.has_part(CacheParts::MEMBER_ROLES),
            &stored.roles,
            &new.roles,
        )
        && part_unchanged(profile, &stored.nick, &new.nick)
        && part_unchanged(profile, &stored.avatar, &new.avatar)
        && part_unchanged(profile, &stored.banner, &new.banner)
        && part_unchanged(
            profile,
            &stored.avatar_decoration_data,
            &new.avatar_decoration_data,
        )
        && part_unchanged(profile, &stored.collectibles, &new.collectibles)
}

/// Like [`member_unchanged`]. `email` is never stored.
pub(crate) fn user_unchanged(stored: &User, new: &User, c: &CacheConfig) -> bool {
    let profile = c.has_part(CacheParts::USER_PROFILE);
    stored.id == new.id
        && stored.username == new.username
        && stored.discriminator == new.discriminator
        && stored.global_name == new.global_name
        && stored.bot == new.bot
        && stored.system == new.system
        && stored.mfa_enabled == new.mfa_enabled
        && stored.locale == new.locale
        && stored.verified == new.verified
        && stored.flags == new.flags
        && stored.premium_type == new.premium_type
        && stored.public_flags == new.public_flags
        && part_unchanged(profile, &stored.avatar, &new.avatar)
        && part_unchanged(profile, &stored.banner, &new.banner)
        && part_unchanged(profile, &stored.accent_color, &new.accent_color)
        && part_unchanged(
            profile,
            &stored.avatar_decoration_data,
            &new.avatar_decoration_data,
        )
        && part_unchanged(profile, &stored.collectibles, &new.collectibles)
        && part_unchanged(profile, &stored.primary_guild, &new.primary_guild)
}

/// Like [`member_unchanged`]. `user` is never stored.
pub(crate) fn presence_unchanged(
    stored: &PresenceUpdate,
    new: &PresenceUpdate,
    gid: Id<GuildMarker>,
    c: &CacheConfig,
) -> bool {
    stored.guild_id == Some(gid)
        && stored.status == new.status
        && stored.client_status == new.client_status
        && part_unchanged(
            c.has_part(CacheParts::PRESENCE_ACTIVITIES),
            &stored.activities,
            &new.activities,
        )
}

/// Roles, emojis and stickers are own resources and not kept twice.
pub(crate) fn guild(g: &mut Guild, c: &CacheConfig) {
    g.roles = Box::default();
    g.emojis = Box::default();
    g.stickers = Box::default();
    if !c.has_part(CacheParts::GUILD_FEATURES) {
        g.features = Box::default();
    }
}

pub(crate) fn channel(ch: &mut Channel, c: &CacheConfig) {
    if !c.has_part(CacheParts::CHANNEL_OVERWRITES) {
        ch.permission_overwrites = Box::default();
    }
    // Thread member of the bot and DM recipients are not cached data here.
    ch.member = None;
}

pub(crate) fn message(msg: &mut Message, c: &CacheConfig) {
    if !c.has_part(CacheParts::MESSAGE_CONTENT) {
        msg.content = Box::from("");
    }
    if !c.has_part(CacheParts::MESSAGE_EMBEDS) {
        msg.embeds = Box::default();
    }
    if !c.has_part(CacheParts::MESSAGE_ATTACHMENTS) {
        msg.attachments = Box::default();
    }
    if !c.has_part(CacheParts::MESSAGE_COMPONENTS) {
        msg.components = Box::default();
    }
    // Nested copies would grow without bound; look them up by id instead.
    msg.referenced_message = None;
    msg.thread = None;
    user(&mut msg.author, c);
    if let Some(m) = msg.member.as_deref_mut() {
        member(m, c);
    }
}

pub(crate) fn voice_state(v: &mut VoiceState, c: &CacheConfig) {
    if c.has_part(CacheParts::VOICE_STATE_MEMBER) {
        if let Some(m) = v.member.as_deref_mut() {
            member(m, c);
        }
    } else {
        v.member = None;
    }
}

pub(crate) fn presence(p: &mut PresenceUpdate, c: &CacheConfig) {
    if !c.has_part(CacheParts::PRESENCE_ACTIVITIES) {
        p.activities = Box::default();
    }
    // Presence users are partial (often only the id); the id is the key.
    p.user = None;
}
