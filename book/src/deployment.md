# Deployment & Performance

## Release build profile

Recommended settings in your bot's `Cargo.toml`:

```toml
[profile.release]
opt-level = 3
lto = "fat"
codegen-units = 1
strip = "debuginfo"
# Keep panic = "unwind" so cordex's shard panic guard can recover a single shard.
panic = "unwind"
```

## Allocator (Important for Multi-Threaded Tokio)

In multi-threaded Tokio services, work-stealing frequently allocates gateway/REST JSON objects on one worker thread and frees them on another. Default system allocators (`glibc` and especially `musl` `malloc`) suffer from severe lock contention under this cross-thread hand-off pattern, which can double JSON serialization/deserialization latency in production.

Because a library crate should never impose a `#[global_allocator]`, `cordex` leaves the choice to your binary crate. For native bots, overriding the default allocator is one of the highest-impact two-line optimizations you can make (already pre-configured in `cordex-template`):

```rust,ignore
// Cross-platform (Linux, macOS, Windows):
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
```

On Linux, `tikv-jemallocator` (`Jemalloc`) is an equally strong alternative:

```rust,ignore
#[cfg(not(target_env = "msvc"))]
#[global_allocator]
static GLOBAL: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;
```

*(Note: Do not set a native global allocator on `wasm32-unknown-unknown` / Cloudflare Workers targets.)*

## Hosting Models: VPS vs. Serverless

`cordex` supports both traditional long-running deployments and serverless HTTP interactions:

- **Traditional / VPS / Containers (Gateway + optional HTTP):** Run `Bot::run()` on any Linux/Windows host, Docker container, or Kubernetes pod with persistent WebSocket shards, optional in-memory/Redis cache, voice/Lavalink, and `cordex-axum` `/healthz` + `/readyz` probes.
- **Native Serverless (AWS Lambda, Cloud Run, Fly.io):** Mount `cordex_axum::bot_interactions_router` (or `InteractionEndpoint`) to handle Discord HTTP interactions with `200 OK` JSON responses, Ed25519 verification, and 5-minute replay protection.
- **Edge / WASM Serverless (Cloudflare Workers, Deno Deploy, Fastly Compute):** Use `cordex = { default-features = false, features = ["http", "interactions-verify"] }` on `wasm32-unknown-unknown` with `verify_and_parse`, a custom `Transport` (e.g. `worker::Fetch`), and `InteractionHandle::from_deferred`. See [HTTP Interactions & Serverless](http-interactions.md).

## Observability

- **Tracing:** `cordex` emits structured `tracing` spans (`shard{id=...}`, `http.request{method, route}`) without ever logging tokens.
- **Metrics:** Read live counters without extra dependencies via `ShardStatus::counters` (identifies, resumes, dispatches, dropped events, compressed/decompressed bytes) and `Client::metrics()` (requests, 429s by scope, 5xx, timeouts, invalid-request window, active buckets).
