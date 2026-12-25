# Changelog

Release notes for `cordex`, organized by version. The project follows [Semantic Versioning](https://semver.org/); before `1.0`, a minor release (`0.x`) may break the API while patch releases stay backwards-compatible.

| Version | Date | Highlights |
| --- | --- | --- |
| [Unreleased](changelog/unreleased.md) | — | — |
| [0.3.6](changelog/0.3.6.md) | 2026-12-25 | Working `member_ttl` and `max_users` cache limits, `sweep_expired`, `max_members_total`, `MemberCapPolicy`, about 36 % smaller cached members, no copies of unchanged members, users and presences, and a cache deadlock fix. **Breaking:** `Member::user` is now `Option<Box<User>>`, and the unused `StringInterner` is gone |
| [0.3.5](changelog/0.3.5.md) | 2026-12-24 | Error texts for users (`Error::user`, `ResultExt`, `on_interaction_error`), `CommandRules`, typed `custom_id`s, `Paginator`, text commands with aliases and help, `daily_at`, `tracing` spans, and fixes for Components V2 pages and the derive macros |
| [0.3.4](changelog/0.3.4.md) | 2026-12-23 | Rate limiter fixes (requests hanging on a new route, shared buckets, late responses, global limit), `RawEnvelope` with allocation-free event filtering, about 2× faster `GUILD_CREATE` parsing, and longer connection reuse |
| [0.3.3](changelog/0.3.3.md) | 2026-12-18 | Added `Collapsible` (`24`), `OverflowMenu` (`25`), `MenuActionItem` (`26`), `ColorPicker` (`28`), `Thumbnail.size` (`ThumbnailSize`), and `SubmittedValue::Int(u32)` (`discord-api-docs@564757924c5d`, 100.0% API coverage), plus `mimalloc` allocator docs |
| [0.3.2](changelog/0.3.2.md) | 2026-12-06 | Full serverless & `wasm32-unknown-unknown` support (`cordex-http` `?Send` `Transport` & `NoopRateLimiter`, `cordex-interactions` `verify_and_parse`, `from_deferred` & `with_http_sink`, `cordex` WASM features), `OfflineBot::handle_http_interaction`, and `cordex-axum` `200 OK` JSON response + replay protection |
| [0.3.1](changelog/0.3.1.md) | 2026-12-03 | Added `Message.actor` (`discord-api-docs@0a2391b708a3`), fixed SOCKS5 IP targets, negative bounds, and Redis cache updates, and updated `curve25519-dalek` / `pin-project-lite` |
| [0.3.0](changelog/0.3.0.md) | 2026-11-29 | Prefix-command framework (`Bot`/`BotModule`), generic `EventCollector<T>`, full Lavalink v4 (Filters, REST & `LavalinkCluster`), `#[derive(Subcommands)]` & full `CommandArgs`, `cordex-axum` `bot_interactions_router`, HTTP/SOCKS5 `ProxyConfig` & `wasm32` `cordex-http`, OAuth2 `client_credentials`/`guilds.join`, and distributed Redis suite (`RedisIdentifyQueue`, `RedisRateLimiter`, `RedisCache`) |
| [0.2.6](changelog/0.2.6.md) | 2026-11-27 | Complete Forum, Media, Voice & Channel API support (`ForumTagInput`, `applied_tags`, `available_tags`, `flags`, `default_*` forum/media options, `rtc_region`, `video_quality_mode`, `icon`, and full starter-message/multipart helpers on `CreateForumThread`) |
| [0.2.5](changelog/0.2.5.md) | 2026-11-27 | Ergonomic Auto Moderation builders & local limit validation (`AutoModerationAction`, `TriggerMetadata`), clean `skip_serializing_if` payloads, `Client` AutoMod convenience & idempotent `upsert_auto_moderation_rule` helpers, typed `Bot`/`Module` AutoMod event handlers, and `prelude` re-exports |
| [0.2.4](changelog/0.2.4.md) | 2026-11-27 | Fix `Bot::session_store` shutdown mode, `reshard_loop` config retention, cluster shard warning, and `ButtonClicks` idle timeout; add connection reuse/pooling for `RedisSessionStore` & `UnixSocketTransport`, `StringInterner` auto-pruning, and fan-in channel cap |
| [0.2.3](changelog/0.2.3.md) | 2026-11-27 | Extended DB types (`Locale`, bitflags, enums, Postgres `JSONB`/`JSON`), interaction guards, `ButtonClicks` `.max()`/`.filter()`/`.end_reason()`, `RedisSessionStore`, flexible auto & manual sharding (`AutoShardingConfig`, `shard_ids`, `shard_cluster`, `session_store`, `presence_for_shard`) |
| [0.2.2](changelog/0.2.2.md) | 2026-11-26 | Fix `cordex-http` runtime panic on HTTP/2 connections by setting `.timer(TokioTimer::new())` on the `hyper` client builder |
| [0.2.1](changelog/0.2.1.md) | 2026-11-26 | `cordex-macros`, `cordex-axum`, opt-in `postgres-types`/`rusqlite`/`redis`/`mysql`/`simd-json`, `StringInterner`, `CacheConfig::compact()`, TCP/HTTP2 keepalive & UDS transport |
| [0.2.0](changelog/0.2.0.md) | 2026-11-26 | `cordex-test` offline harness & `.jsonl` gateway replay, `around_command` middleware, signed `CustomId`, Components V2 `LayoutBuilder`, `split_message`, `SessionStore`, priority rate limiter, cache eviction & write-through, `health_snapshot()`, perf & bug hardening |
| [0.1.9](changelog/0.1.9.md) | 2026-11-25 | `cordex-migrate` CLI + full migration guide, `BotModule`, prefix/pattern routing, `confirm`/`select`/`prompt`/`ask_modal`, command cooldowns, `Embed` presets, ID aliases, `Bot::from_env`, `EmbedAudio`, `parse_invite_url` |
| [0.1.8](changelog/0.1.8.md) | 2026-11-24 | `PreviousState` diffs, role-hierarchy `can_moderate`, cache-first `Context` helpers, `shard_range`, prefix component routing |
| [0.1.7](changelog/0.1.7.md) | 2026-11-24 | New `cordex-voice` & `cordex-lavalink` crates |
| [0.1.6](changelog/0.1.6.md) | 2026-11-24 | `guild_members_with_ids`, `guild_voice_states`, `permission_overwrites` builders |
| [0.1.5](changelog/0.1.5.md) | 2026-11-24 | Attachment metadata on edits, `.clear_attachments()` / `.clear_embeds()` / `.clear_components()` |
| [0.1.4](changelog/0.1.4.md) | 2026-11-24 | Full `cordex-cache` cascade cleanups & reaction caching |
| [0.1.3](changelog/0.1.3.md) | 2026-11-23 | Optional `zstd-stream`, `Bot::data`, `on_error`, `MessageBuilder`, pagination, graceful shutdown |
| [0.1.2](changelog/0.1.2.md) | 2026-11-23 | HTTP/2 by default, optional `metrics` feature, `Box<[T]>` memory pass, zero-copy `zlib-stream` |
| [0.1.1](changelog/0.1.1.md) | 2026-11-23 | Per-resource `CachePolicy` (`Off`, `Lazy`, `Eager`) |
| [0.1.0](changelog/0.1.0.md) | 2026-11-23 | First regular release: 100% measured Discord v10 bot API coverage |
