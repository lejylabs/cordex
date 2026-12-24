# REST Client (`cordex-http`)

`cordex-http` is a typed, rate-limit-aware Discord v10 REST client built on Hyper and `rustls`.

## Creating a Client

When using `Bot`, access the shared client via `ctx.http()`. For standalone REST usage (scripts, web servers, workers):

```rust,no_run
use cordex::http::Client;

let client = Client::new(std::env::var("DISCORD_TOKEN")?);
let me = client.current_user().await?;
println!("Logged in as {}", me.username);
```

## HTTP/2 & TLS

- **HTTP/2 via ALPN** is enabled by default (`http2` feature) with adaptive flow control (`http2_adaptive_window(true)`), falling back to HTTP/1.1 automatically.
- Force HTTP/1.1 at runtime with `ClientBuilder::new(token).http1_only(true)`, or disable the `http2` feature for smaller binaries.
- Uses `rustls` with `aws-lc-rs` and system root certificates (`rustls-platform-verifier`) — no OpenSSL dependency.

## Scoped Audit-Log Reasons

Attach an `X-Audit-Log-Reason` header to one or more moderation calls without mutating the shared client:

```rust,no_run
use cordex::http::Client;

let scoped = client.with_reason("Spam cleanup");
scoped.delete_message(channel_id, message_id).await?;
```

`with_reason` is a cheap clone sharing the same connection pool and rate limiter.

## Application & Interaction Endpoints (`InteractionClient`)

Avoid passing `application_id` repeatedly by creating an `InteractionClient`:

```rust,no_run
let ic = client.interaction_for_current_app().await?;
let commands = ic.global_commands().await?;
```

`InteractionClient` covers global and guild commands (including bulk `set_*_commands`), command permissions, interaction responses and follow-ups, application emojis, entitlements, SKUs, and role connection metadata.

## Reading Long Lists

`messages_iter`, `bans_iter` and `audit_log_iter` fetch page after page as you go:

```rust,no_run
use cordex::model::audit_log::AuditLogEvent;

let mut log = client
    .audit_log_iter(guild_id)
    .action_type(AuditLogEvent::MemberBanAdd)
    .limit(500);
while let Some(entry) = log.next().await {
    let entry = entry?;
    println!("{:?} banned {:?}", entry.user_id, entry.target_id);
}
```

## Auto Moderation

Build AutoMod rules ergonomically with `TriggerMetadata`, `AutoModerationAction`, and the typed `Client` helpers (`create_keyword_rule`, `create_spam_rule`, `create_keyword_preset_rule`, `create_mention_spam_rule`, `create_member_profile_rule`, and idempotent `upsert_auto_moderation_rule`):

```rust,no_run
use cordex::model::auto_moderation::{AutoModerationAction, TriggerMetadata};

let actions = [
    AutoModerationAction::block_message_with("Blocked by AutoMod."),
    AutoModerationAction::send_alert(log_channel_id),
    AutoModerationAction::timeout(60),
];

client
    .create_keyword_rule(
        guild_id,
        "Bad Words",
        &TriggerMetadata::keywords(["spam", "scam"]).with_allow_list(["scamper"]),
        &actions,
    )
    .enabled(true)
    .await?;
```

## Rate Limiting & Metrics

- Per-route buckets and global rate limits are handled automatically with retry-after backoff (`InProcessRateLimiter`, optional `RedisRateLimiter`, or `NoopRateLimiter` for ephemeral serverless isolates).
- Inspect live counters via `client.metrics()` (`ClientMetrics`: total requests, transport errors, timeouts, 429s by scope, 5xx, active buckets) or export them via the optional `metrics` feature.

## Custom Transport & `wasm32` (Serverless)

`cordex-http` compiles to `wasm32-unknown-unknown` without Tokio or native TLS. On `wasm32`, `Transport` and `RateLimiter` do not require `Send + Sync` (so JS `fetch` / Cloudflare Workers `worker::Fetch` futures work directly), and `NoopRateLimiter` is used by default. Plug in your platform transport via `ClientBuilder::custom_transport(...)` — see [HTTP Interactions & Serverless](http-interactions.md) for a full Cloudflare Workers example.
