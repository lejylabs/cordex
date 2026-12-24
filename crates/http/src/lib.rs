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
#[cfg(not(target_arch = "wasm32"))]
mod typing;
mod validate;

pub use client::{AuthScheme, Client, ClientBuilder, ClientMetrics, DEFAULT_BASE_URL, USER_AGENT};
pub use endpoint::{
    AuditLogEntries, BanList, CommandBody, CommandPayload, CreateMessage, EditMessage,
    ExecuteWebhook, GetChannelMessages, InteractionClient, MessageHistory,
};
pub use error::{DiscordErrorCode, HttpError, flatten_discord_errors};
#[cfg(not(target_arch = "wasm32"))]
pub use limiter::InProcessRateLimiter;
pub use limiter::{NoopRateLimiter, RateLimitScope, RateLimiter, RequestPriority};
pub use multipart::{File, Multipart};
#[cfg(not(target_arch = "wasm32"))]
pub use proxy::{ProxyConfig, ProxyScheme};
#[cfg(all(feature = "redis", not(target_arch = "wasm32")))]
pub use redis_limiter::RedisRateLimiter;
pub use request::{RequestBuilder, Response, encode_audit_log_reason};
pub use route::{IntoPathParams, MajorParameters, Route};
pub use transport::{RawResponse, Transport, TransportFuture};
#[cfg(not(target_arch = "wasm32"))]
pub use typing::Typing;
pub use validate::{
    CONTENT_LIMIT, EMBED_COUNT_LIMIT, EMBED_TOTAL_LIMIT, FILE_COUNT_LIMIT, FILE_SIZE_LIMIT,
    STICKER_COUNT_LIMIT,
};

pub use http::{HeaderMap, HeaderValue, Method, StatusCode};

/// Marker trait equal to `Send` on native targets and unconstrained on
/// `wasm32` (so `!Send` JS `fetch` / Cloudflare Workers futures work natively).
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}

#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> MaybeSend for T {}

/// Marker trait equal to `Send` on native targets and unconstrained on
/// `wasm32`.
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}

#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSend for T {}

/// Boxed future type used by `IntoFuture` request builders (`+ Send` on native,
/// `?Send` on `wasm32`).
#[cfg(not(target_arch = "wasm32"))]
pub type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send>>;

/// Boxed future type used by `IntoFuture` request builders on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub type BoxFuture<T> = std::pin::Pin<Box<dyn std::future::Future<Output = T>>>;

#[cfg(test)]
mod tests;
