#![doc = include_str!("../README.md")]

mod cache;
mod config;
mod intern;
#[cfg(feature = "redis")]
mod redis_cache;
mod strip;

pub use cache::{CacheStats, InMemoryCache, PermissionCacheError, PreviousState};
pub use config::{
    CacheConfig, CacheParts, CachePolicy, ConfigWarning, MemberCapPolicy, ResourceType,
};
pub use intern::StringInterner;
#[cfg(feature = "redis")]
pub use redis_cache::RedisCache;

#[cfg(test)]
mod tests;
