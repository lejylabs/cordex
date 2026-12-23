//! In-process rate limiter and invalid-request guard.

#[cfg(not(target_arch = "wasm32"))]
use std::borrow::Cow;
#[cfg(not(target_arch = "wasm32"))]
use std::collections::{HashMap, VecDeque, hash_map::DefaultHasher};
#[cfg(not(target_arch = "wasm32"))]
use std::fmt;
use std::future::Future;
#[cfg(not(target_arch = "wasm32"))]
use std::hash::{Hash, Hasher};
use std::pin::Pin;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_arch = "wasm32")]
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use http::{HeaderMap, StatusCode};
#[cfg(not(target_arch = "wasm32"))]
use parking_lot::Mutex;
#[cfg(not(target_arch = "wasm32"))]
use tokio::sync::Notify;
#[cfg(not(target_arch = "wasm32"))]
use tokio::time::Instant;

use crate::error::HttpError;
use crate::route::Route;

#[cfg(not(target_arch = "wasm32"))]
const SHARDS: usize = 16;
#[cfg(not(target_arch = "wasm32"))]
const BUCKET_TTL: Duration = Duration::from_mins(10);
/// A bucket idle for this long has no request on its way any more.
#[cfg(not(target_arch = "wasm32"))]
const IN_FLIGHT_TTL: Duration = Duration::from_mins(1);
#[cfg(not(target_arch = "wasm32"))]
const INVALID_WINDOW: Duration = Duration::from_mins(10);
#[cfg(not(target_arch = "wasm32"))]
const DEFAULT_GLOBAL_RPS: u32 = 50;
pub(crate) const DEFAULT_WARN_AT: u32 = 8000;
pub(crate) const DEFAULT_REJECT_AT: u32 = 9500;

/// `X-RateLimit-Scope` values Discord sends on 429s.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RateLimitScope {
    /// This bot / application.
    User,
    /// The global per-bot limit.
    Global,
    /// A shared resource (does **not** count toward the invalid-request guard).
    Shared,
    /// A value this version does not know yet.
    Unknown(Box<str>),
}

impl RateLimitScope {
    pub(crate) fn parse(value: &str) -> Self {
        match value {
            "user" => Self::User,
            "global" => Self::Global,
            "shared" => Self::Shared,
            other => Self::Unknown(other.into()),
        }
    }
}

/// Scheduling priority for the global HTTP rate limiter.
///
/// Interaction callbacks default to [`Self::Critical`]; regular requests
/// default to [`Self::Normal`]; bulk or background jobs can opt into
/// [`Self::Background`] via [`RequestBuilder::priority`](crate::RequestBuilder::priority).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Hash)]
pub enum RequestPriority {
    /// Highest priority: interaction responses, defers, and modal replies.
    Critical = 0,
    /// Default priority for regular bot API calls.
    #[default]
    Normal = 1,
    /// Lowest priority: bulk jobs, audit/log posts, and background tasks.
    Background = 2,
}

#[cfg(not(target_arch = "wasm32"))]
impl RequestPriority {
    const fn index(self) -> usize {
        self as usize
    }
}

/// Future returned by [`RateLimiter::acquire`].
#[cfg(not(target_arch = "wasm32"))]
pub type LimiterFuture<'a> = Pin<Box<dyn Future<Output = Result<(), HttpError>> + Send + 'a>>;

/// Future returned by [`RateLimiter::acquire`] on `wasm32` (`!Send` supported).
#[cfg(target_arch = "wasm32")]
pub type LimiterFuture<'a> = Pin<Box<dyn Future<Output = Result<(), HttpError>> + 'a>>;

/// Pluggable rate limiter. The default is `InProcessRateLimiter` on native
/// targets and [`NoopRateLimiter`] on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait RateLimiter: Send + Sync + 'static {
    /// Wait until `route` may be sent. Decrements the bucket; call [`record`](Self::record)
    /// after a response or [`release`](Self::release) if no usable headers came back.
    fn acquire<'a>(&'a self, route: &'a Route) -> LimiterFuture<'a>;

    /// Priority-aware variant of [`Self::acquire`]. Defaults to [`Self::acquire`].
    fn acquire_with_priority<'a>(
        &'a self,
        route: &'a Route,
        _priority: RequestPriority,
    ) -> LimiterFuture<'a> {
        self.acquire(route)
    }

    /// Update bucket state from response headers (including 429s).
    fn record(&self, route: &Route, headers: &HeaderMap, status: StatusCode);

    /// Return a permit taken by [`acquire`](Self::acquire) when the request failed
    /// before headers (timeout, reset, transport error).
    fn release(&self, route: &Route);

    /// Rate-limit buckets currently tracked, for metrics; `None` when the
    /// limiter cannot tell (the default).
    fn bucket_count(&self) -> Option<usize> {
        None
    }
}

/// Pluggable rate limiter on `wasm32` (does not require `Send + Sync`).
#[cfg(target_arch = "wasm32")]
pub trait RateLimiter: 'static {
    /// Wait until `route` may be sent.
    fn acquire<'a>(&'a self, route: &'a Route) -> LimiterFuture<'a>;

    /// Priority-aware variant of [`Self::acquire`]. Defaults to [`Self::acquire`].
    fn acquire_with_priority<'a>(
        &'a self,
        route: &'a Route,
        _priority: RequestPriority,
    ) -> LimiterFuture<'a> {
        self.acquire(route)
    }

    /// Update bucket state from response headers (including 429s).
    fn record(&self, route: &Route, headers: &HeaderMap, status: StatusCode);

    /// Return a permit taken by [`acquire`](Self::acquire) when the request failed
    /// before headers.
    fn release(&self, route: &Route);

    /// Rate-limit buckets currently tracked, for metrics.
    fn bucket_count(&self) -> Option<usize> {
        None
    }
}

/// No-op [`RateLimiter`] for serverless/edge isolates (default on `wasm32`)
/// and tests that handle rate limits externally (e.g. via a proxy or Durable Object).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopRateLimiter;

impl RateLimiter for NoopRateLimiter {
    fn acquire<'a>(&'a self, _route: &'a Route) -> LimiterFuture<'a> {
        Box::pin(std::future::ready(Ok(())))
    }

    fn record(&self, _route: &Route, _headers: &HeaderMap, _status: StatusCode) {}

    fn release(&self, _route: &Route) {}
}

#[cfg(not(target_arch = "wasm32"))]
pub use in_process::InProcessRateLimiter;

#[cfg(not(target_arch = "wasm32"))]
mod in_process {
    use super::{
        BUCKET_TTL, Cow, DEFAULT_GLOBAL_RPS, DefaultHasher, Duration, Future, Hash, HashMap,
        Hasher, HeaderMap, HttpError, IN_FLIGHT_TTL, Instant, Mutex, Notify, Pin, RateLimitScope,
        RateLimiter, RequestPriority, Route, SHARDS, StatusCode, fmt, parse_secs,
    };

    /// Default in-process limiter: per-route buckets, global 50 rps, global 429 lock.
    pub struct InProcessRateLimiter {
        shards: Box<[Shard]>,
        global_lock: GlobalLock,
        global_rps: GlobalRps,
        last_cleanup: Mutex<Instant>,
    }

    struct Shard {
        inner: Mutex<ShardInner>,
    }

    struct ShardInner {
        route_to_hash: HashMap<RouteKey, Box<str>>,
        unknown: HashMap<RouteKey, std::sync::Arc<Bucket>>,
        buckets: HashMap<BucketKey, std::sync::Arc<Bucket>>,
    }

    #[derive(Clone, PartialEq, Eq, Hash)]
    struct RouteKey {
        method: http::Method,
        template: Cow<'static, str>,
        channel_id: Option<u64>,
        guild_id: Option<u64>,
        webhook_id: Option<u64>,
        webhook_token: Option<Box<str>>,
    }

    impl RouteKey {
        fn from_route(route: &Route) -> Self {
            Self {
                method: route.method.clone(),
                template: route.template.clone(),
                channel_id: route.major.channel_id,
                guild_id: route.major.guild_id,
                webhook_id: route.major.webhook_id,
                webhook_token: route.major.webhook_token().map(Box::from),
            }
        }
    }

    #[derive(Clone, PartialEq, Eq, Hash)]
    struct BucketKey {
        hash: Box<str>,
        channel_id: Option<u64>,
        guild_id: Option<u64>,
        webhook_id: Option<u64>,
        webhook_token: Option<Box<str>>,
    }

    impl BucketKey {
        fn new(hash: Box<str>, key: &RouteKey) -> Self {
            Self {
                hash,
                channel_id: key.channel_id,
                guild_id: key.guild_id,
                webhook_id: key.webhook_id,
                webhook_token: key.webhook_token.clone(),
            }
        }
    }

    struct Bucket {
        state: Mutex<BucketState>,
        notify: Notify,
    }

    struct BucketState {
        remaining: i64,
        limit: i64,
        reset_at: Instant,
        /// Length of a full window, used until a response tells the real reset.
        window: Duration,
        last_used: Instant,
        /// Granted requests whose response has not been recorded yet.
        in_flight: i64,
        /// Whether Discord's headers have filled in `limit` yet.
        learned: bool,
    }

    impl Bucket {
        fn new(reset_in: Duration) -> std::sync::Arc<Self> {
            let now = Instant::now();
            std::sync::Arc::new(Self {
                state: Mutex::new(BucketState {
                    remaining: 1,
                    limit: 1,
                    reset_at: now + reset_in,
                    window: Duration::from_secs(1),
                    last_used: now,
                    in_flight: 0,
                    learned: false,
                }),
                notify: Notify::new(),
            })
        }

        /// Bucket of a route whose hash is unknown: one request at a time.
        fn probe() -> std::sync::Arc<Self> {
            // Far future: waiters sleep until `record` notifies.
            Self::new(Duration::from_hours(1))
        }

        fn known() -> std::sync::Arc<Self> {
            Self::new(Duration::ZERO)
        }

        fn unused_since(&self, now: Instant) -> Duration {
            now.saturating_duration_since(self.state.lock().last_used)
        }

        /// Whether a permit is free, without taking it; else the time to wait.
        fn check(&self) -> Result<(), Duration> {
            Self::check_locked(&mut self.state.lock())
        }

        fn try_take(&self) -> Result<(), Duration> {
            let mut st = self.state.lock();
            Self::check_locked(&mut st)?;
            st.remaining -= 1;
            st.in_flight += 1;
            Ok(())
        }

        fn check_locked(st: &mut BucketState) -> Result<(), Duration> {
            let now = Instant::now();
            if now.saturating_duration_since(st.last_used) > IN_FLIGHT_TTL {
                // Responses that never came back must not count forever.
                st.in_flight = 0;
            }
            st.last_used = now;
            if now >= st.reset_at {
                st.remaining = st.limit.max(0);
                st.reset_at = now + st.window;
            }
            if st.remaining > 0 {
                Ok(())
            } else {
                Err(st
                    .reset_at
                    .saturating_duration_since(now)
                    .max(Duration::from_millis(1)))
            }
        }

        /// Update from a response. `taken_here` is false when the request took
        /// its permit from another bucket (the probe before the hash was known).
        fn apply(&self, headers: &ParsedHeaders, taken_here: bool) {
            let now = Instant::now();
            let mut st = self.state.lock();
            st.last_used = now;
            if taken_here {
                st.in_flight = (st.in_flight - 1).max(0);
            }
            if headers.limit.is_none()
                && headers.remaining.is_none()
                && headers.reset_after.is_none()
                && headers.retry_after.is_none()
            {
                // No rate limit information at all (some routes send none):
                // the request is done, so let the next one through now instead
                // of waiting for a reset that never comes (a probe bucket's
                // `reset_at` is an hour away). A bucket with a known limit
                // keeps its window.
                if !st.learned {
                    st.reset_at = now;
                }
                drop(st);
                self.notify.notify_waiters();
                return;
            }
            let reset_at = headers.reset_after.map(|after| now + after);
            let limit = headers.limit.map(i64::from);
            let relearn = !st.learned || limit.is_some_and(|limit| limit != st.limit);
            // Within one window the reset stays put (up to latency); the next
            // window ends about one window length later.
            let next_window = reset_at.is_some_and(|at| at > st.reset_at + st.window / 2);
            if let Some(limit) = limit {
                st.limit = limit;
                st.learned = true;
            }
            if let Some(remaining) = headers.remaining.map(i64::from) {
                st.remaining = if relearn || next_window {
                    // Requests still on their way are not in Discord's count yet.
                    (remaining - st.in_flight).max(0)
                } else {
                    // Our count includes the requests on their way, so an older
                    // or overtaken response must never raise it.
                    st.remaining.min(remaining)
                };
            }
            if let (Some(after), Some(reset_at)) = (headers.reset_after, reset_at) {
                let first = headers
                    .remaining
                    .is_some_and(|remaining| i64::from(remaining) + 1 == st.limit);
                let after = after.max(Duration::from_millis(1));
                // Only a window's first response shows its full length.
                st.window = if relearn || first {
                    after
                } else {
                    st.window.max(after)
                };
                st.reset_at = reset_at;
            } else if let Some(wait) = headers.retry_after
                && st.remaining <= 0
            {
                st.reset_at = now + wait.max(Duration::from_millis(1));
            }
            drop(st);
            self.notify.notify_waiters();
        }

        fn release_one(&self) {
            let mut st = self.state.lock();
            st.in_flight = (st.in_flight - 1).max(0);
            st.remaining = (st.remaining + 1).min(st.limit.max(1));
            drop(st);
            self.notify.notify_waiters();
        }

        /// The route moved to another bucket: forget the request that found
        /// out (if it was counted here) and send every waiter to the new one.
        fn supersede(&self) {
            let mut st = self.state.lock();
            st.in_flight = (st.in_flight - 1).max(0);
            drop(st);
            self.notify.notify_waiters();
        }
    }

    struct GlobalLock {
        until: Mutex<Option<Instant>>,
        notify: Notify,
    }

    impl GlobalLock {
        fn new() -> Self {
            Self {
                until: Mutex::new(None),
                notify: Notify::new(),
            }
        }

        async fn wait(&self) {
            loop {
                let delay = {
                    let until = self.until.lock();
                    match *until {
                        None => return,
                        Some(t) => {
                            let now = Instant::now();
                            if now >= t {
                                None
                            } else {
                                Some(t.saturating_duration_since(now))
                            }
                        }
                    }
                };
                match delay {
                    None => {
                        *self.until.lock() = None;
                        return;
                    }
                    Some(d) => {
                        let notified = self.notify.notified();
                        tokio::select! {
                            () = tokio::time::sleep(d) => {}
                            () = notified => {}
                        }
                    }
                }
            }
        }

        fn set(&self, retry_after: Duration) {
            let until = Instant::now() + retry_after;
            {
                let mut slot = self.until.lock();
                match *slot {
                    Some(existing) if existing >= until => {}
                    _ => *slot = Some(until),
                }
            }
            self.notify.notify_waiters();
        }
    }

    /// Maximum consecutive higher-priority grants before a waiting lower-priority
    /// request is allowed through (anti-starvation aging).
    const AGING_BURST: u32 = 8;

    struct GlobalRpsState {
        tokens: f64,
        last_refill: Instant,
        waiters: [usize; 3],
        high_streak: u32,
    }

    struct GlobalRpsWaiter<'a> {
        rps: &'a GlobalRps,
        idx: usize,
    }

    impl Drop for GlobalRpsWaiter<'_> {
        fn drop(&mut self) {
            let mut g = self.rps.state.lock();
            g.waiters[self.idx] = g.waiters[self.idx].saturating_sub(1);
        }
    }

    struct GlobalRps {
        rate: f64,
        state: Mutex<GlobalRpsState>,
        notify: Notify,
    }

    impl GlobalRps {
        fn new(per_sec: u32) -> Self {
            let rate = f64::from(per_sec.max(1));
            Self {
                rate,
                state: Mutex::new(GlobalRpsState {
                    tokens: rate,
                    last_refill: Instant::now(),
                    waiters: [0; 3],
                    high_streak: 0,
                }),
                notify: Notify::new(),
            }
        }

        fn refill_locked(rate: f64, state: &mut GlobalRpsState) {
            let now = Instant::now();
            let elapsed = now
                .saturating_duration_since(state.last_refill)
                .as_secs_f64();
            state.tokens = (state.tokens + elapsed * rate).min(rate);
            state.last_refill = now;
        }

        fn can_take(state: &GlobalRpsState, priority: RequestPriority) -> bool {
            match priority {
                RequestPriority::Critical => {
                    let lower_waiting = state.waiters[1] > 0 || state.waiters[2] > 0;
                    !(lower_waiting && state.high_streak >= AGING_BURST)
                }
                RequestPriority::Normal => {
                    if state.waiters[0] > 0 && state.high_streak < AGING_BURST {
                        return false;
                    }
                    !(state.waiters[2] > 0 && state.high_streak >= AGING_BURST * 2)
                }
                RequestPriority::Background => {
                    (state.waiters[0] == 0 && state.waiters[1] == 0)
                        || state.high_streak >= AGING_BURST
                }
            }
        }

        /// Wait for a global token and take it together with a permit from
        /// `bucket`. If the bucket ran empty meanwhile, no token is spent and
        /// the time to wait for the bucket is returned.
        async fn take(&self, priority: RequestPriority, bucket: &Bucket) -> Result<(), Duration> {
            let idx = priority.index();
            {
                self.state.lock().waiters[idx] += 1;
            }
            let _guard = GlobalRpsWaiter { rps: self, idx };

            loop {
                let wait = {
                    let mut g = self.state.lock();
                    Self::refill_locked(self.rate, &mut g);
                    if g.tokens >= 1.0 && Self::can_take(&g, priority) {
                        bucket.try_take()?;
                        g.tokens -= 1.0;
                        let lower_waiting = match priority {
                            RequestPriority::Critical => g.waiters[1] > 0 || g.waiters[2] > 0,
                            RequestPriority::Normal => g.waiters[2] > 0,
                            RequestPriority::Background => false,
                        };
                        if lower_waiting {
                            g.high_streak = g.high_streak.saturating_add(1);
                        } else {
                            g.high_streak = 0;
                        }
                        None
                    } else if g.tokens >= 1.0 {
                        // A different priority should go first; wake it and wait briefly.
                        drop(g);
                        self.notify.notify_waiters();
                        Some(Duration::from_millis(1))
                    } else {
                        let need = (1.0 - g.tokens) / self.rate;
                        Some(Duration::from_secs_f64(need.max(0.001)))
                    }
                };
                match wait {
                    None => return Ok(()),
                    Some(d) => {
                        let notified = self.notify.notified();
                        tokio::select! {
                            () = tokio::time::sleep(d) => {}
                            () = notified => {}
                        }
                    }
                }
            }
        }

        fn give_back(&self) {
            let mut g = self.state.lock();
            Self::refill_locked(self.rate, &mut g);
            g.tokens = (g.tokens + 1.0).min(self.rate);
            drop(g);
            self.notify.notify_waiters();
        }
    }

    struct ParsedHeaders {
        limit: Option<u32>,
        remaining: Option<u32>,
        reset_after: Option<Duration>,
        retry_after: Option<Duration>,
        bucket: Option<Box<str>>,
        global: bool,
        scope: Option<RateLimitScope>,
    }

    impl ParsedHeaders {
        fn from_headers(headers: &HeaderMap, status: StatusCode) -> Self {
            let header_str = |name: &str| {
                headers
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .map(str::trim)
            };
            let parse_u32 = |name: &str| header_str(name).and_then(|s| s.parse().ok());
            let parse_dur = |name: &str| header_str(name).and_then(parse_secs);

            let global = header_str("x-ratelimit-global")
                .is_some_and(|v| v.eq_ignore_ascii_case("true"))
                || (status.as_u16() == 429
                    && header_str("x-ratelimit-scope").is_some_and(|s| s == "global"));

            Self {
                limit: parse_u32("x-ratelimit-limit"),
                remaining: parse_u32("x-ratelimit-remaining"),
                reset_after: parse_dur("x-ratelimit-reset-after"),
                retry_after: parse_dur("retry-after"),
                bucket: header_str("x-ratelimit-bucket").map(Box::from),
                global,
                scope: header_str("x-ratelimit-scope").map(RateLimitScope::parse),
            }
        }
    }

    /// Shard by major parameters only: routes that share a Discord bucket have
    /// the same ones, so they must meet in one shard to share its state.
    fn shard_index(key: &RouteKey) -> usize {
        let mut hasher = DefaultHasher::new();
        (
            key.channel_id,
            key.guild_id,
            key.webhook_id,
            &key.webhook_token,
        )
            .hash(&mut hasher);
        // Remainder is in `0..SHARDS`, so it always fits in `usize`.
        #[allow(clippy::cast_possible_truncation)]
        {
            hasher.finish() as usize % SHARDS
        }
    }

    impl InProcessRateLimiter {
        /// 50 requests/second global default.
        #[must_use]
        pub fn new() -> Self {
            Self::with_global_rps(DEFAULT_GLOBAL_RPS)
        }

        /// Global token bucket at `per_sec` (interaction routes skip it).
        #[must_use]
        pub fn with_global_rps(per_sec: u32) -> Self {
            let now = Instant::now();
            let shards = (0..SHARDS)
                .map(|_| Shard {
                    inner: Mutex::new(ShardInner {
                        route_to_hash: HashMap::new(),
                        unknown: HashMap::new(),
                        buckets: HashMap::new(),
                    }),
                })
                .collect();
            Self {
                shards,
                global_lock: GlobalLock::new(),
                global_rps: GlobalRps::new(per_sec),
                last_cleanup: Mutex::new(now),
            }
        }

        fn shard(&self, key: &RouteKey) -> &Shard {
            &self.shards[shard_index(key)]
        }

        fn maybe_cleanup_all(&self) {
            let now = Instant::now();
            {
                let mut last = self.last_cleanup.lock();
                if now.saturating_duration_since(*last) < BUCKET_TTL {
                    return;
                }
                *last = now;
            }
            for shard in &self.shards {
                let mut inner = shard.inner.lock();
                inner
                    .unknown
                    .retain(|_, b| b.unused_since(now) < BUCKET_TTL);
                inner
                    .buckets
                    .retain(|_, b| b.unused_since(now) < BUCKET_TTL);
                let live: std::collections::HashSet<BucketKey> =
                    inner.buckets.keys().cloned().collect();
                inner
                    .route_to_hash
                    .retain(|key, hash| live.contains(&BucketKey::new(hash.clone(), key)));
            }
        }

        fn bucket_for(&self, key: &RouteKey) -> std::sync::Arc<Bucket> {
            self.maybe_cleanup_all();
            let shard = self.shard(key);
            let mut inner = shard.inner.lock();
            if let Some(hash) = inner.route_to_hash.get(key) {
                let bkey = BucketKey::new(hash.clone(), key);
                inner
                    .buckets
                    .entry(bkey)
                    .or_insert_with(Bucket::known)
                    .clone()
            } else {
                inner
                    .unknown
                    .entry(key.clone())
                    .or_insert_with(Bucket::probe)
                    .clone()
            }
        }

        async fn acquire_inner(
            &self,
            route: &Route,
            priority: RequestPriority,
        ) -> Result<(), HttpError> {
            let key = RouteKey::from_route(route);
            loop {
                self.global_lock.wait().await;
                let bucket = self.bucket_for(&key);
                let notified = bucket.notify.notified();
                // Requests waiting for their own bucket must not use up (or
                // queue for) the global limit other routes need.
                let taken = if route.global_exempt {
                    bucket.try_take()
                } else {
                    match bucket.check() {
                        Ok(()) => self.global_rps.take(priority, &bucket).await,
                        Err(wait) => Err(wait),
                    }
                };
                match taken {
                    Ok(()) => return Ok(()),
                    Err(wait) => {
                        tokio::select! {
                            () = tokio::time::sleep(wait) => {}
                            () = notified => {}
                        }
                    }
                }
            }
        }

        fn record_inner(&self, route: &Route, headers: &HeaderMap, status: StatusCode) {
            let parsed = ParsedHeaders::from_headers(headers, status);
            if parsed.global || matches!(parsed.scope, Some(RateLimitScope::Global)) {
                let wait = parsed
                    .retry_after
                    .or(parsed.reset_after)
                    .unwrap_or(Duration::from_secs(1));
                self.global_lock.set(wait);
            }

            let key = RouteKey::from_route(route);
            let Some(hash) = parsed.bucket.clone() else {
                self.bucket_for(&key).apply(&parsed, true);
                return;
            };
            let (bucket, probe, moved, taken_here) = {
                let mut inner = self.shard(&key).inner.lock();
                let previous = inner.route_to_hash.insert(key.clone(), hash.clone());
                let taken_here = previous.as_deref() == Some(&*hash);
                let moved = previous
                    .filter(|_| !taken_here)
                    .and_then(|old| inner.buckets.get(&BucketKey::new(old, &key)).cloned());
                let probe = inner.unknown.remove(&key);
                let bucket = inner
                    .buckets
                    .entry(BucketKey::new(hash, &key))
                    .or_insert_with(Bucket::known)
                    .clone();
                (bucket, probe, moved, taken_here)
            };
            bucket.apply(&parsed, taken_here);
            // Wake requests still waiting on the bucket this route had before.
            for old in probe.iter().chain(&moved) {
                old.supersede();
            }
        }

        fn release_inner(&self, route: &Route) {
            if !route.global_exempt {
                self.global_rps.give_back();
            }
            let key = RouteKey::from_route(route);
            self.bucket_for(&key).release_one();
        }

        #[cfg(test)]
        pub(crate) fn known_bucket_count(&self) -> usize {
            self.shards
                .iter()
                .map(|s| s.inner.lock().buckets.len())
                .sum()
        }

        #[cfg(test)]
        pub(crate) fn unknown_bucket_count(&self) -> usize {
            self.shards
                .iter()
                .map(|s| s.inner.lock().unknown.len())
                .sum()
        }
    }

    impl Default for InProcessRateLimiter {
        fn default() -> Self {
            Self::new()
        }
    }

    impl RateLimiter for InProcessRateLimiter {
        fn acquire<'a>(
            &'a self,
            route: &'a Route,
        ) -> Pin<Box<dyn Future<Output = Result<(), HttpError>> + Send + 'a>> {
            Box::pin(self.acquire_inner(route, RequestPriority::Normal))
        }

        fn acquire_with_priority<'a>(
            &'a self,
            route: &'a Route,
            priority: RequestPriority,
        ) -> Pin<Box<dyn Future<Output = Result<(), HttpError>> + Send + 'a>> {
            Box::pin(self.acquire_inner(route, priority))
        }

        fn record(&self, route: &Route, headers: &HeaderMap, status: StatusCode) {
            self.record_inner(route, headers, status);
        }

        fn release(&self, route: &Route) {
            self.release_inner(route);
        }

        fn bucket_count(&self) -> Option<usize> {
            Some(
                self.shards
                    .iter()
                    .map(|s| {
                        let inner = s.inner.lock();
                        inner.buckets.len() + inner.unknown.len()
                    })
                    .sum(),
            )
        }
    }

    impl fmt::Debug for InProcessRateLimiter {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("InProcessRateLimiter")
                .finish_non_exhaustive()
        }
    }
} // mod in_process

pub(crate) fn parse_secs(raw: &str) -> Option<Duration> {
    let v: f64 = raw.parse().ok()?;
    if !v.is_finite() || v < 0.0 {
        return None;
    }
    Some(Duration::from_secs_f64(v.min(86_400.0)))
}

/// Sliding 10-minute window of invalid responses (401, 403, 429 except shared).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct InvalidRequestGuard {
    events: Mutex<VecDeque<Instant>>,
    warn_at: u32,
    reject_at: u32,
    warned: AtomicBool,
}

#[cfg(not(target_arch = "wasm32"))]
impl InvalidRequestGuard {
    pub(crate) fn new(warn_at: u32, reject_at: u32) -> Self {
        Self {
            events: Mutex::new(VecDeque::new()),
            warn_at,
            reject_at,
            warned: AtomicBool::new(false),
        }
    }

    fn prune_locked(events: &mut VecDeque<Instant>, now: Instant) {
        while events
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) > INVALID_WINDOW)
        {
            events.pop_front();
        }
    }

    pub(crate) fn check(&self) -> Result<(), HttpError> {
        let now = Instant::now();
        let mut events = self.events.lock();
        Self::prune_locked(&mut events, now);
        let count = u32::try_from(events.len()).unwrap_or(u32::MAX);
        if count >= self.reject_at {
            Err(HttpError::InvalidRequestLimit {
                count,
                threshold: self.reject_at,
            })
        } else {
            Ok(())
        }
    }

    /// Invalid responses in the current 10-minute window.
    pub(crate) fn window_count(&self) -> u32 {
        let mut events = self.events.lock();
        Self::prune_locked(&mut events, Instant::now());
        u32::try_from(events.len()).unwrap_or(u32::MAX)
    }

    pub(crate) fn record(&self) {
        let now = Instant::now();
        let mut events = self.events.lock();
        Self::prune_locked(&mut events, now);
        events.push_back(now);
        let count = u32::try_from(events.len()).unwrap_or(u32::MAX);
        if count >= self.warn_at
            && (count == self.warn_at
                || count.is_multiple_of(500)
                || !self.warned.swap(true, Ordering::Relaxed))
        {
            tracing::warn!(
                count,
                warn_at = self.warn_at,
                reject_at = self.reject_at,
                "invalid Discord requests approaching the Cloudflare ban window"
            );
        }
    }

    pub(crate) fn is_invalid(status: StatusCode, headers: &HeaderMap) -> bool {
        match status.as_u16() {
            401 | 403 => true,
            429 => {
                let scope = headers
                    .get("x-ratelimit-scope")
                    .and_then(|v| v.to_str().ok());
                scope != Some("shared")
            }
            _ => false,
        }
    }
}

/// Lightweight invalid-request counter on `wasm32` (no `Instant::now()`).
#[cfg(target_arch = "wasm32")]
pub(crate) struct InvalidRequestGuard {
    count: AtomicU32,
    reject_at: u32,
}

#[cfg(target_arch = "wasm32")]
impl InvalidRequestGuard {
    pub(crate) fn new(_warn_at: u32, reject_at: u32) -> Self {
        Self {
            count: AtomicU32::new(0),
            reject_at,
        }
    }

    pub(crate) fn check(&self) -> Result<(), HttpError> {
        let count = self.count.load(Ordering::Relaxed);
        if count >= self.reject_at {
            Err(HttpError::InvalidRequestLimit {
                count,
                threshold: self.reject_at,
            })
        } else {
            Ok(())
        }
    }

    pub(crate) fn window_count(&self) -> u32 {
        self.count.load(Ordering::Relaxed)
    }

    pub(crate) fn record(&self) {
        self.count.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn is_invalid(status: StatusCode, headers: &HeaderMap) -> bool {
        match status.as_u16() {
            401 | 403 => true,
            429 => {
                let scope = headers
                    .get("x-ratelimit-scope")
                    .and_then(|v| v.to_str().ok());
                scope != Some("shared")
            }
            _ => false,
        }
    }
}

/// Drop guard that returns a limiter permit unless `commit` is called.
pub(crate) struct PermitGuard<'a> {
    limiter: &'a dyn RateLimiter,
    route: &'a Route,
    pub(crate) committed: bool,
}

impl<'a> PermitGuard<'a> {
    pub(crate) fn new(limiter: &'a dyn RateLimiter, route: &'a Route) -> Self {
        Self {
            limiter,
            route,
            committed: false,
        }
    }
}

impl Drop for PermitGuard<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.limiter.release(self.route);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;
    use http::Method;

    fn route(path: &'static str, channel: u64) -> Route {
        let mut r = Route::raw(path, channel);
        r.method = Method::GET;
        r
    }

    fn headers(limit: u32, remaining: u32, reset_after: f64, bucket: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            "x-ratelimit-limit",
            HeaderValue::from_str(&limit.to_string()).unwrap(),
        );
        h.insert(
            "x-ratelimit-remaining",
            HeaderValue::from_str(&remaining.to_string()).unwrap(),
        );
        h.insert(
            "x-ratelimit-reset-after",
            HeaderValue::from_str(&reset_after.to_string()).unwrap(),
        );
        h.insert("x-ratelimit-bucket", HeaderValue::from_str(bucket).unwrap());
        h
    }

    #[tokio::test(start_paused = true)]
    async fn unknown_bucket_serializes_probes() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}", 1);
        limiter.acquire(&a).await.unwrap();
        let wait = tokio::time::timeout(Duration::from_millis(5), limiter.acquire(&a)).await;
        assert!(
            wait.is_err(),
            "second probe must wait for the first response"
        );
        limiter.record(&a, &headers(5, 4, 1.0, "abc"), StatusCode::OK);
        limiter.acquire(&a).await.unwrap();
        assert_eq!(limiter.known_bucket_count(), 1);
        assert_eq!(limiter.unknown_bucket_count(), 0);
    }

    /// A response without any rate limit headers must not block the route.
    #[tokio::test]
    async fn response_without_headers_frees_the_probe() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}/messages", 1);
        for _ in 0..3 {
            tokio::time::timeout(Duration::from_secs(1), limiter.acquire(&a))
                .await
                .expect("route stays usable")
                .unwrap();
            limiter.record(&a, &HeaderMap::new(), StatusCode::OK);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn shared_bucket_hash_is_reused() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}/x", 1);
        let b = route("/channels/{channel_id}/y", 1);
        limiter.acquire(&a).await.unwrap();
        limiter.record(&a, &headers(2, 1, 5.0, "same"), StatusCode::OK);
        limiter.acquire(&b).await.unwrap();
        limiter.record(&b, &headers(2, 0, 5.0, "same"), StatusCode::OK);
        assert_eq!(limiter.known_bucket_count(), 1);
        let blocked = tokio::time::timeout(Duration::from_millis(10), limiter.acquire(&a)).await;
        assert!(blocked.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn major_parameters_split_buckets() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}", 1);
        let b = route("/channels/{channel_id}", 2);
        limiter.acquire(&a).await.unwrap();
        limiter.record(&a, &headers(1, 0, 5.0, "h"), StatusCode::OK);
        limiter.acquire(&b).await.unwrap();
        limiter.record(&b, &headers(1, 0, 5.0, "h"), StatusCode::OK);
        assert_eq!(limiter.known_bucket_count(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn reset_after_unblocks_without_wall_clock() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}", 1);
        limiter.acquire(&a).await.unwrap();
        limiter.record(&a, &headers(1, 0, 1.0, "h"), StatusCode::OK);
        let start = Instant::now();
        limiter.acquire(&a).await.unwrap();
        assert!(start.elapsed() >= Duration::from_secs(1));
    }

    #[tokio::test(start_paused = true)]
    async fn missing_headers_release_permit() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}", 1);
        limiter.acquire(&a).await.unwrap();
        limiter.release(&a);
        limiter.acquire(&a).await.unwrap();
    }

    /// Grants `limiter` hands out for `route` within a few milliseconds.
    async fn grants(limiter: &InProcessRateLimiter, route: &Route) -> u32 {
        let mut count = 0;
        while count < 50
            && tokio::time::timeout(Duration::from_millis(5), limiter.acquire(route))
                .await
                .is_ok()
        {
            count += 1;
        }
        count
    }

    /// Waiters on the probe slept up to an hour once the bucket was known.
    #[tokio::test(start_paused = true)]
    async fn probe_waiters_move_to_the_known_bucket() {
        let limiter = std::sync::Arc::new(InProcessRateLimiter::new());
        let a = route("/channels/{channel_id}", 1);
        limiter.acquire(&a).await.unwrap();
        let start = Instant::now();
        let waiters: Vec<_> = (0..3)
            .map(|_| {
                let (limiter, a) = (std::sync::Arc::clone(&limiter), a.clone());
                tokio::spawn(async move { limiter.acquire(&a).await })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(100)).await;
        limiter.record(&a, &headers(5, 4, 1.0, "h"), StatusCode::OK);
        for waiter in waiters {
            waiter.await.unwrap().unwrap();
        }
        assert!(start.elapsed() < Duration::from_millis(200));
    }

    /// A response must not hand back permits of requests still on their way.
    #[tokio::test(start_paused = true)]
    async fn overtaken_responses_do_not_raise_remaining() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}", 1);
        limiter.acquire(&a).await.unwrap();
        limiter.record(&a, &headers(5, 4, 5.0, "h"), StatusCode::OK);
        assert_eq!(grants(&limiter, &a).await, 4);
        // Answers of the four, out of order.
        for remaining in [1, 3, 0, 2] {
            limiter.record(&a, &headers(5, remaining, 4.9, "h"), StatusCode::OK);
            assert_eq!(grants(&limiter, &a).await, 0, "remaining {remaining}");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(grants(&limiter, &a).await, 5);
    }

    /// Discord starts a new window while requests are on their way.
    #[tokio::test(start_paused = true)]
    async fn next_window_is_adopted_minus_requests_in_flight() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}", 1);
        limiter.acquire(&a).await.unwrap();
        limiter.record(&a, &headers(5, 4, 5.0, "h"), StatusCode::OK);
        assert_eq!(grants(&limiter, &a).await, 4);
        tokio::time::sleep(Duration::from_millis(4_900)).await;
        // The first of the four opened a new window; three are still out.
        limiter.record(&a, &headers(5, 4, 5.0, "h"), StatusCode::OK);
        assert_eq!(grants(&limiter, &a).await, 1);
    }

    /// An error page without headers must not refill a known bucket.
    #[tokio::test(start_paused = true)]
    async fn response_without_headers_keeps_a_known_window() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}", 1);
        limiter.acquire(&a).await.unwrap();
        limiter.record(&a, &headers(2, 1, 5.0, "h"), StatusCode::OK);
        limiter.acquire(&a).await.unwrap();
        limiter.record(&a, &HeaderMap::new(), StatusCode::OK);
        assert_eq!(grants(&limiter, &a).await, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn routes_of_one_bucket_share_its_state() {
        let limiter = InProcessRateLimiter::new();
        let routes: Vec<Route> = (0..8)
            .map(|n| {
                let mut r = Route::raw(format!("/channels/{{channel_id}}/r{n}"), 1u64);
                r.method = Method::GET;
                r
            })
            .collect();
        for r in &routes {
            limiter.acquire(r).await.unwrap();
            limiter.record(r, &headers(9, 1, 5.0, "same"), StatusCode::OK);
        }
        assert_eq!(limiter.known_bucket_count(), 1);
        limiter.acquire(&routes[0]).await.unwrap();
        for r in &routes {
            assert_eq!(grants(&limiter, r).await, 0, "{}", r.template());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_for_a_bucket_spends_no_global_tokens() {
        let limiter = std::sync::Arc::new(InProcessRateLimiter::with_global_rps(10));
        let busy = route("/channels/{channel_id}", 1);
        limiter.acquire(&busy).await.unwrap();
        limiter.record(&busy, &headers(5, 0, 60.0, "h"), StatusCode::OK);
        for _ in 0..100 {
            let (limiter, busy) = (std::sync::Arc::clone(&limiter), busy.clone());
            tokio::spawn(async move { limiter.acquire(&busy).await });
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let start = Instant::now();
        for channel in 2..12 {
            let other = route("/channels/{channel_id}", channel);
            limiter.acquire(&other).await.unwrap();
        }
        assert!(start.elapsed() < Duration::from_millis(5));
    }

    #[tokio::test(start_paused = true)]
    async fn global_429_blocks_all_routes() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}", 1);
        let b = route("/guilds/{guild_id}", 9);
        limiter.acquire(&a).await.unwrap();
        let mut h = headers(5, 0, 2.0, "h");
        h.insert("x-ratelimit-global", HeaderValue::from_static("true"));
        h.insert("retry-after", HeaderValue::from_static("2"));
        limiter.record(&a, &h, StatusCode::TOO_MANY_REQUESTS);
        let start = Instant::now();
        limiter.acquire(&b).await.unwrap();
        assert!(start.elapsed() >= Duration::from_secs(2));
    }

    #[tokio::test(start_paused = true)]
    async fn interaction_routes_skip_global_rps() {
        let limiter = InProcessRateLimiter::with_global_rps(1);
        let mut interaction = Route::raw(
            "/interactions/{interaction_id}/{interaction_token}/callback",
            (1u64, "t"),
        );
        interaction.method = Method::POST;
        for _ in 0..5 {
            limiter.acquire(&interaction).await.unwrap();
            let mut h = HeaderMap::new();
            h.insert("x-ratelimit-limit", HeaderValue::from_static("100"));
            h.insert("x-ratelimit-remaining", HeaderValue::from_static("99"));
            h.insert("x-ratelimit-reset-after", HeaderValue::from_static("1"));
            h.insert("x-ratelimit-bucket", HeaderValue::from_static("i"));
            limiter.record(&interaction, &h, StatusCode::OK);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn unused_buckets_are_cleaned_after_ten_minutes() {
        let limiter = InProcessRateLimiter::new();
        let a = route("/channels/{channel_id}", 1);
        limiter.acquire(&a).await.unwrap();
        limiter.record(&a, &headers(5, 4, 1.0, "h"), StatusCode::OK);
        assert_eq!(limiter.known_bucket_count(), 1);
        tokio::time::advance(BUCKET_TTL + Duration::from_secs(1)).await;
        let b = route("/channels/{channel_id}", 2);
        limiter.acquire(&b).await.unwrap();
        assert_eq!(limiter.known_bucket_count(), 0);
        assert_eq!(limiter.unknown_bucket_count(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn invalid_guard_rejects_at_threshold() {
        let guard = InvalidRequestGuard::new(3, 5);
        for _ in 0..4 {
            guard.check().unwrap();
            guard.record();
        }
        guard.check().unwrap();
        guard.record();
        let err = guard.check().unwrap_err();
        assert!(matches!(
            err,
            HttpError::InvalidRequestLimit { count: 5, .. }
        ));
    }

    #[test]
    fn shared_429_is_not_invalid() {
        let mut h = HeaderMap::new();
        h.insert("x-ratelimit-scope", HeaderValue::from_static("shared"));
        assert!(!InvalidRequestGuard::is_invalid(
            StatusCode::TOO_MANY_REQUESTS,
            &h
        ));
        assert!(InvalidRequestGuard::is_invalid(
            StatusCode::TOO_MANY_REQUESTS,
            &HeaderMap::new()
        ));
        assert!(InvalidRequestGuard::is_invalid(
            StatusCode::UNAUTHORIZED,
            &HeaderMap::new()
        ));
    }
}
