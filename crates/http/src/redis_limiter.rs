//! Distributed Redis-backed [`RateLimiter`](crate::RateLimiter) for multi-process bots.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::{HeaderMap, StatusCode};

use crate::error::HttpError;
use crate::limiter::{InProcessRateLimiter, RateLimiter, RequestPriority};
use crate::route::Route;

const DEFAULT_GLOBAL_RPS: u32 = 50;

/// Distributed Redis-backed [`RateLimiter`] for multi-process bots (`redis` feature).
///
/// Coordinates Discord's global RPS limit and per-route rate-limit windows
/// across separate processes/containers via Redis while keeping fast
/// in-process priority queuing via [`InProcessRateLimiter`].
#[derive(Clone)]
pub struct RedisRateLimiter {
    local: Arc<InProcessRateLimiter>,
    client: redis::Client,
    conn: Arc<Mutex<Option<redis::Connection>>>,
    prefix: Box<str>,
    global_rps: u32,
}

impl std::fmt::Debug for RedisRateLimiter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RedisRateLimiter")
            .field("prefix", &self.prefix)
            .field("global_rps", &self.global_rps)
            .finish_non_exhaustive()
    }
}

impl RedisRateLimiter {
    /// Connect to `redis_url` (e.g. `"redis://127.0.0.1/"`) with Discord's
    /// default 50 req/s global limit.
    pub fn open(redis_url: &str) -> Result<Self, redis::RedisError> {
        Self::open_with_global_rps(redis_url, DEFAULT_GLOBAL_RPS)
    }

    /// Connect to `redis_url` with a custom global requests-per-second cap.
    pub fn open_with_global_rps(
        redis_url: &str,
        global_rps: u32,
    ) -> Result<Self, redis::RedisError> {
        let client = redis::Client::open(redis_url)?;
        let rps = global_rps.max(1);
        Ok(Self {
            local: Arc::new(InProcessRateLimiter::with_global_rps(rps)),
            client,
            conn: Arc::new(Mutex::new(None)),
            prefix: "cordex:rl".into(),
            global_rps: rps,
        })
    }

    /// Override the Redis key prefix (default `"cordex:rl"`).
    #[must_use]
    pub fn key_prefix(mut self, prefix: impl Into<Box<str>>) -> Self {
        self.prefix = prefix.into();
        self
    }

    fn route_key(&self, route: &Route) -> String {
        format!(
            "{}:route:{}:{}:{:?}",
            self.prefix,
            route.method(),
            route.template(),
            route.major()
        )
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

    fn check_shared_wait_sync(&self, route_key: &str) -> Result<Option<u64>, redis::RedisError> {
        let global_block_key = format!("{}:global_block", self.prefix);
        let now_sec = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let sec_key = format!("{}:global:{now_sec}", self.prefix);

        self.with_conn(|conn| {
            let (global_pttl, route_pttl, count): (i64, i64, u32) = redis::pipe()
                .cmd("PTTL")
                .arg(&global_block_key)
                .cmd("PTTL")
                .arg(route_key)
                .cmd("INCR")
                .arg(&sec_key)
                .cmd("EXPIRE")
                .arg(&sec_key)
                .arg(2u64)
                .arg("NX")
                .ignore()
                .query(conn)?;
            if global_pttl > 0 {
                return Ok(Some(u64::try_from(global_pttl).unwrap_or(100)));
            }
            if route_pttl > 0 {
                return Ok(Some(u64::try_from(route_pttl).unwrap_or(100)));
            }
            if count > self.global_rps {
                return Ok(Some(100));
            }
            Ok(None)
        })
    }

    fn record_block_sync(&self, key: &str, ms: u64) {
        if ms == 0 {
            return;
        }
        if let Err(err) = self.with_conn(|conn| {
            let _: () = redis::cmd("SET")
                .arg(key)
                .arg(1u8)
                .arg("PX")
                .arg(ms)
                .query(conn)?;
            Ok(())
        }) {
            tracing::warn!(%err, %key, "failed to record rate-limit block in redis");
        }
    }
}

impl RateLimiter for RedisRateLimiter {
    fn acquire<'a>(
        &'a self,
        route: &'a Route,
    ) -> Pin<Box<dyn Future<Output = Result<(), HttpError>> + Send + 'a>> {
        self.acquire_with_priority(route, RequestPriority::Normal)
    }

    fn acquire_with_priority<'a>(
        &'a self,
        route: &'a Route,
        priority: RequestPriority,
    ) -> Pin<Box<dyn Future<Output = Result<(), HttpError>> + Send + 'a>> {
        let route_key = self.route_key(route);
        Box::pin(async move {
            self.local.acquire_with_priority(route, priority).await?;
            loop {
                let this = self.clone();
                let rk = route_key.clone();
                let res =
                    tokio::task::spawn_blocking(move || this.check_shared_wait_sync(&rk)).await;
                match res {
                    Ok(Ok(None)) | Err(_) => return Ok(()),
                    Ok(Ok(Some(wait_ms))) => {
                        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                    }
                    Ok(Err(err)) => {
                        tracing::warn!(%err, "redis rate limiter error; falling back to local");
                        return Ok(());
                    }
                }
            }
        })
    }

    fn record(&self, route: &Route, headers: &HeaderMap, status: StatusCode) {
        self.local.record(route, headers, status);
        let is_global = headers
            .get("x-ratelimit-global")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let remaining = headers
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u32>().ok());
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let reset_after_ms = headers
            .get("x-ratelimit-reset-after")
            .or_else(|| headers.get(http::header::RETRY_AFTER))
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v > 0.0)
            .map(|secs| (secs * 1000.0).ceil() as u64);

        if let Some(ms) = reset_after_ms {
            if status == StatusCode::TOO_MANY_REQUESTS && is_global {
                let key = format!("{}:global_block", self.prefix);
                let this = self.clone();
                tokio::task::spawn_blocking(move || this.record_block_sync(&key, ms));
            } else if status == StatusCode::TOO_MANY_REQUESTS || remaining == Some(0) {
                let key = self.route_key(route);
                let this = self.clone();
                tokio::task::spawn_blocking(move || this.record_block_sync(&key, ms));
            }
        }
    }

    fn release(&self, route: &Route) {
        self.local.release(route);
    }

    fn bucket_count(&self) -> Option<usize> {
        self.local.bucket_count()
    }
}
