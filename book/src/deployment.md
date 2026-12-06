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

## Allocator

`cordex` never sets a global allocator. In your binary crate, `mimalloc` is a good default for low latency and steady RSS:

```rust,ignore
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
```

## Hosting Models: VPS vs. Serverless

`cordex` supports both traditional long-running deployments and serverless HTTP interactions:

- **Traditional / VPS / Containers (Gateway + optional HTTP):** Run `Bot::run()` on any Linux/Windows host, Docker container, or Kubernetes pod with persistent WebSocket shards, optional in-memory/Redis cache, voice/Lavalink, and `cordex-axum` `/healthz` + `/readyz` probes.
- **Native Serverless (AWS Lambda, Cloud Run, Fly.io):** Mount `cordex_axum::bot_interactions_router` (or `InteractionEndpoint`) to handle Discord HTTP interactions with `200 OK` JSON responses, Ed25519 verification, and 5-minute replay protection.
- **Edge / WASM Serverless (Cloudflare Workers, Deno Deploy, Fastly Compute):** Use `cordex = { default-features = false, features = ["http", "interactions-verify"] }` on `wasm32-unknown-unknown` with `verify_and_parse`, a custom `Transport` (e.g. `worker::Fetch`), and `InteractionHandle::from_deferred`. See [HTTP Interactions & Serverless](http-interactions.md).

## Observability

- **Tracing:** `cordex` emits structured `tracing` spans (`shard{id=...}`, `http.request{method, route}`) without ever logging tokens.
- **Metrics:** Read live counters without extra dependencies via `ShardStatus::counters` (identifies, resumes, dispatches, dropped events, compressed/decompressed bytes) and `Client::metrics()` (requests, 429s by scope, 5xx, timeouts, invalid-request window, active buckets).
