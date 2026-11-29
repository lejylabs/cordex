//! Optional external Redis cache backend (`redis` feature).
//!
//! Stores JSON-serialized Discord entities (`Guild`, `Channel`, `User`,
//! `Member`, `Role`, `Message`) in Redis with a configurable key prefix and
//! optional TTL so multiple bot processes/containers can share cache state.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use cordex_model::channel::Channel;
use cordex_model::gateway::Event;
use cordex_model::guild::{Guild, Member, Role};
use cordex_model::id::{ChannelId, GuildId, MessageId, RoleId, UserId};
use cordex_model::message::Message;
use cordex_model::user::User;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// External Redis-backed cache for multi-node bots (`redis` feature).
///
/// Reuses a pooled connection with automatic reconnect on error.
#[derive(Clone)]
pub struct RedisCache {
    client: redis::Client,
    conn: Arc<Mutex<Option<redis::Connection>>>,
    prefix: Box<str>,
    ttl_secs: Option<u64>,
}

impl std::fmt::Debug for RedisCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisCache")
            .field("prefix", &self.prefix)
            .field("ttl_secs", &self.ttl_secs)
            .finish_non_exhaustive()
    }
}

impl RedisCache {
    /// Open a Redis cache backend against `redis_url` (e.g. `"redis://127.0.0.1/"`).
    pub fn open(redis_url: &str) -> Result<Self, redis::RedisError> {
        let client = redis::Client::open(redis_url)?;
        Ok(Self {
            client,
            conn: Arc::new(Mutex::new(None)),
            prefix: "cordex:cache".into(),
            ttl_secs: None,
        })
    }

    /// Override the Redis key prefix (default `"cordex:cache"`).
    #[must_use]
    pub fn key_prefix(mut self, prefix: impl Into<Box<str>>) -> Self {
        self.prefix = prefix.into();
        self
    }

    /// Set a default expiration TTL for cached entries.
    #[must_use]
    pub fn ttl(mut self, ttl: Duration) -> Self {
        self.ttl_secs = Some(ttl.as_secs().max(1));
        self
    }

    fn with_conn<T, F>(&self, f: F) -> Result<T, redis::RedisError>
    where
        F: FnOnce(&mut redis::Connection) -> Result<T, redis::RedisError>,
    {
        let mut guard = self
            .conn
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.is_none() {
            *guard = Some(self.client.get_connection()?);
        }
        let Some(conn) = guard.as_mut() else {
            return Err(redis::RedisError::from((
                redis::ErrorKind::Io,
                "redis connection unavailable",
            )));
        };
        f(conn).inspect_err(|_| {
            *guard = None;
        })
    }

    fn set_json<T: Serialize>(&self, key: &str, value: &T) -> Result<(), redis::RedisError> {
        let Ok(payload) = serde_json::to_vec(value) else {
            return Ok(());
        };
        self.with_conn(|conn| {
            let mut cmd = redis::cmd("SET");
            cmd.arg(key).arg(payload);
            if let Some(secs) = self.ttl_secs {
                cmd.arg("EX").arg(secs);
            }
            let _: () = cmd.query(conn)?;
            Ok(())
        })
    }

    fn get_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, redis::RedisError> {
        let raw: Option<Vec<u8>> = self.with_conn(|conn| redis::cmd("GET").arg(key).query(conn))?;
        Ok(raw.and_then(|bytes| serde_json::from_slice(&bytes).ok()))
    }

    fn del_key(&self, key: &str) -> Result<(), redis::RedisError> {
        self.with_conn(|conn| {
            let _: () = redis::cmd("DEL").arg(key).query(conn)?;
            Ok(())
        })
    }

    /// Store a [`Guild`].
    pub fn set_guild(&self, guild: &Guild) -> Result<(), redis::RedisError> {
        self.set_json(&format!("{}:guild:{}", self.prefix, guild.id), guild)
    }

    /// Fetch a cached [`Guild`].
    pub fn guild(&self, guild_id: GuildId) -> Result<Option<Guild>, redis::RedisError> {
        self.get_json(&format!("{}:guild:{guild_id}", self.prefix))
    }

    /// Store a [`Channel`].
    pub fn set_channel(&self, channel: &Channel) -> Result<(), redis::RedisError> {
        self.set_json(&format!("{}:channel:{}", self.prefix, channel.id), channel)
    }

    /// Fetch a cached [`Channel`].
    pub fn channel(&self, channel_id: ChannelId) -> Result<Option<Channel>, redis::RedisError> {
        self.get_json(&format!("{}:channel:{channel_id}", self.prefix))
    }

    /// Store a [`User`].
    pub fn set_user(&self, user: &User) -> Result<(), redis::RedisError> {
        self.set_json(&format!("{}:user:{}", self.prefix, user.id), user)
    }

    /// Fetch a cached [`User`].
    pub fn user(&self, user_id: UserId) -> Result<Option<User>, redis::RedisError> {
        self.get_json(&format!("{}:user:{user_id}", self.prefix))
    }

    /// Store a guild [`Member`].
    pub fn set_member(
        &self,
        guild_id: GuildId,
        user_id: UserId,
        member: &Member,
    ) -> Result<(), redis::RedisError> {
        self.set_json(
            &format!("{}:member:{guild_id}:{user_id}", self.prefix),
            member,
        )
    }

    /// Fetch a cached guild [`Member`].
    pub fn member(
        &self,
        guild_id: GuildId,
        user_id: UserId,
    ) -> Result<Option<Member>, redis::RedisError> {
        self.get_json(&format!("{}:member:{guild_id}:{user_id}", self.prefix))
    }

    /// Store a guild [`Role`].
    pub fn set_role(&self, guild_id: GuildId, role: &Role) -> Result<(), redis::RedisError> {
        self.set_json(
            &format!("{}:role:{guild_id}:{}", self.prefix, role.id),
            role,
        )
    }

    /// Fetch a cached guild [`Role`].
    pub fn role(
        &self,
        guild_id: GuildId,
        role_id: RoleId,
    ) -> Result<Option<Role>, redis::RedisError> {
        self.get_json(&format!("{}:role:{guild_id}:{role_id}", self.prefix))
    }

    /// Store a [`Message`].
    pub fn set_message(&self, message: &Message) -> Result<(), redis::RedisError> {
        self.set_json(
            &format!(
                "{}:message:{}:{}",
                self.prefix, message.channel_id, message.id
            ),
            message,
        )
    }

    /// Fetch a cached [`Message`].
    pub fn message(
        &self,
        channel_id: ChannelId,
        message_id: MessageId,
    ) -> Result<Option<Message>, redis::RedisError> {
        self.get_json(&format!(
            "{}:message:{channel_id}:{message_id}",
            self.prefix
        ))
    }

    /// Apply a gateway [`Event`] to the Redis cache.
    pub fn update(&self, event: &Event) -> Result<(), redis::RedisError> {
        match event {
            Event::GuildCreate(cordex_model::gateway::event::GuildCreate::Available(avail)) => {
                self.set_guild(&avail.guild)
            }
            Event::GuildUpdate(g) => self.set_guild(g),
            Event::GuildDelete(g) => self.del_key(&format!("{}:guild:{}", self.prefix, g.id)),
            Event::ChannelCreate(c) | Event::ChannelUpdate(c) => self.set_channel(c),
            Event::ChannelDelete(c) => self.del_key(&format!("{}:channel:{}", self.prefix, c.id)),
            Event::UserUpdate(u) => self.set_user(u),
            Event::GuildMemberAdd(m) => {
                if let Some(user) = &m.user {
                    self.set_user(user)?;
                    if let Some(guild_id) = m.guild_id {
                        self.set_member(guild_id, user.id, m)?;
                    }
                }
                Ok(())
            }
            Event::GuildMemberRemove(m) => self.del_key(&format!(
                "{}:member:{}:{}",
                self.prefix, m.guild_id, m.user.id
            )),
            Event::GuildRoleCreate(r) | Event::GuildRoleUpdate(r) => {
                self.set_role(r.guild_id, &r.role)
            }
            Event::GuildRoleDelete(r) => self.del_key(&format!(
                "{}:role:{}:{}",
                self.prefix, r.guild_id, r.role_id
            )),
            Event::MessageCreate(m) | Event::MessageUpdate(m) => self.set_message(m),
            Event::MessageDelete(m) => self.del_key(&format!(
                "{}:message:{}:{}",
                self.prefix, m.channel_id, m.id
            )),
            _ => Ok(()),
        }
    }
}
