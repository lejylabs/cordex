//! Guild members (resources/guild.mdx, "Guild Member Object").

use serde::{Deserialize, Serialize};

use crate::id::Id;
use crate::id::marker::{GuildMarker, RoleMarker};
use crate::image_hash::ImageHash;
use crate::permissions::Permissions;
use crate::serde_util::bitflags_serde_int;
use crate::timestamp::Timestamp;
use crate::user::{AvatarDecorationData, Collectibles, User};

/// A banned user (resources/guild.mdx, "Ban Object").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Ban {
    /// Ban reason, if Discord still has one.
    pub reason: Option<Box<str>>,
    /// Banned user.
    pub user: User,
}

/// A member of a guild.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Member {
    /// Guild ID (`GUILD_MEMBER_ADD` and similar gateway payloads).
    pub guild_id: Option<Id<GuildMarker>>,
    /// The user; missing in `MESSAGE_CREATE`/`MESSAGE_UPDATE` member objects.
    ///
    /// Boxed: cached members and message members have no user, so an inline
    /// one would more than double their size.
    pub user: Option<Box<User>>,
    /// Guild nickname.
    pub nick: Option<Box<str>>,
    /// Guild avatar hash.
    pub avatar: Option<ImageHash>,
    /// Guild banner hash.
    pub banner: Option<ImageHash>,
    /// Role IDs.
    #[serde(default)]
    pub roles: Box<[Id<RoleMarker>]>,
    /// When the user joined; `None` for guest members.
    pub joined_at: Option<Timestamp>,
    /// When the user started boosting.
    pub premium_since: Option<Timestamp>,
    /// Whether the user is deafened in voice.
    #[serde(default)]
    pub deaf: bool,
    /// Whether the user is muted in voice.
    #[serde(default)]
    pub mute: bool,
    /// Member flags.
    #[serde(default)]
    pub flags: MemberFlags,
    /// Whether the user has not yet passed membership screening.
    #[serde(default)]
    pub pending: bool,
    /// Total permissions in the channel (interaction payloads only).
    pub permissions: Option<Permissions>,
    /// Timeout end.
    pub communication_disabled_until: Option<Timestamp>,
    /// Guild avatar decoration.
    pub avatar_decoration_data: Option<Box<AvatarDecorationData>>,
    /// Guild collectibles.
    pub collectibles: Option<Box<Collectibles>>,
}

impl Member {
    /// Name to show: nickname, else display name, else username.
    pub fn display_name(&self) -> Option<&str> {
        self.nick
            .as_deref()
            .or_else(|| self.user.as_deref().map(User::display_name))
    }

    /// Copy without `user`. Much cheaper than a full clone when the user is
    /// kept elsewhere, as the cache does.
    #[must_use]
    pub fn without_user(&self) -> Self {
        Self {
            guild_id: self.guild_id,
            user: None,
            nick: self.nick.clone(),
            avatar: self.avatar.clone(),
            banner: self.banner.clone(),
            roles: self.roles.clone(),
            joined_at: self.joined_at,
            premium_since: self.premium_since,
            deaf: self.deaf,
            mute: self.mute,
            flags: self.flags,
            pending: self.pending,
            permissions: self.permissions,
            communication_disabled_until: self.communication_disabled_until,
            avatar_decoration_data: self.avatar_decoration_data.clone(),
            collectibles: self.collectibles.clone(),
        }
    }

    /// Whether the member is timed out at `now`.
    pub fn is_timed_out(&self, now: Timestamp) -> bool {
        self.communication_disabled_until
            .is_some_and(|until| until > now)
    }

    /// CDN URL of the guild avatar, if set.
    pub fn avatar_url(&self, guild_id: Id<GuildMarker>) -> Option<crate::cdn::CdnUrl> {
        self.avatar
            .as_ref()
            .zip(self.user.as_ref())
            .map(|(hash, user)| crate::cdn::member_avatar(guild_id, user.id, hash))
    }
}

bitflags::bitflags! {
    /// Guild member flags.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
    pub struct MemberFlags: u64 {
        /// Left and rejoined the guild.
        const DID_REJOIN = 1 << 0;
        /// Completed onboarding.
        const COMPLETED_ONBOARDING = 1 << 1;
        /// Exempt from verification requirements.
        const BYPASSES_VERIFICATION = 1 << 2;
        /// Started onboarding.
        const STARTED_ONBOARDING = 1 << 3;
        /// Guest, can only access the voice channel they were invited to.
        const IS_GUEST = 1 << 4;
        /// Started Server Guide new member actions.
        const STARTED_HOME_ACTIONS = 1 << 5;
        /// Completed Server Guide new member actions.
        const COMPLETED_HOME_ACTIONS = 1 << 6;
        /// Username, display name or nickname blocked by AutoMod.
        const AUTOMOD_QUARANTINED_USERNAME = 1 << 7;
        /// Dismissed the DM settings upsell.
        const DM_SETTINGS_UPSELL_ACKNOWLEDGED = 1 << 9;
        /// Guild tag blocked by AutoMod.
        const AUTOMOD_QUARANTINED_GUILD_TAG = 1 << 10;
    }
}

bitflags_serde_int!(MemberFlags, u64);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_user_drops_only_the_user() {
        let mut member: Member = serde_json::from_str(
            r#"{"guild_id":"1","user":{"id":"2","username":"u","discriminator":"0"},
                "nick":"n","avatar":"a_0123456789abcdef0123456789abcdef",
                "banner":"0123456789abcdef0123456789abcdef","roles":["3","4"],
                "joined_at":"2020-01-01T00:00:00+00:00",
                "premium_since":"2021-01-01T00:00:00+00:00","deaf":true,"mute":true,"flags":3,
                "pending":true,"permissions":"8",
                "communication_disabled_until":"2022-01-01T00:00:00+00:00",
                "avatar_decoration_data":{"asset":"0123456789abcdef0123456789abcdef","sku_id":"5"},
                "collectibles":{}}"#,
        )
        .unwrap();
        let copy = member.without_user();
        assert!(copy.user.is_none() && member.user.is_some());
        member.user = None;
        assert_eq!(copy, member);
    }
}
