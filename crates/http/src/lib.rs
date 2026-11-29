#![doc = include_str!("../README.md")]

pub mod endpoint;
pub mod error;
pub mod limiter;
pub mod mock;
#[cfg(feature = "oauth2")]
pub mod oauth2;
#[cfg(not(target_arch = "wasm32"))]
pub mod proxy;
pub mod route;

mod client;
mod multipart;
#[cfg(all(feature = "redis", not(target_arch = "wasm32")))]
mod redis_limiter;
mod request;
mod transport;
mod typing;
mod validate;

pub use client::{AuthScheme, Client, ClientBuilder, ClientMetrics, DEFAULT_BASE_URL, USER_AGENT};
pub use endpoint::{
    CommandBody, CommandPayload, CreateMessage, EditMessage, ExecuteWebhook, GetChannelMessages,
    InteractionClient, MessageHistory,
};
pub use error::{DiscordErrorCode, HttpError, flatten_discord_errors};
pub use limiter::{InProcessRateLimiter, RateLimitScope, RateLimiter, RequestPriority};
pub use multipart::{File, Multipart};
#[cfg(not(target_arch = "wasm32"))]
pub use proxy::{ProxyConfig, ProxyScheme};
#[cfg(all(feature = "redis", not(target_arch = "wasm32")))]
pub use redis_limiter::RedisRateLimiter;
pub use request::{RequestBuilder, Response, encode_audit_log_reason};
pub use route::{IntoPathParams, MajorParameters, Route};
pub use transport::{RawResponse, Transport};
pub use typing::Typing;
pub use validate::{
    CONTENT_LIMIT, EMBED_COUNT_LIMIT, EMBED_TOTAL_LIMIT, FILE_COUNT_LIMIT, FILE_SIZE_LIMIT,
    STICKER_COUNT_LIMIT,
};

pub use http::{HeaderMap, HeaderValue, Method, StatusCode};

#[cfg(test)]
mod tests;
