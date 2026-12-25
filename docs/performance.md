# Performance

Measured with `cargo xtask bench` (criterion + dhat). The numbers below are
from a local development machine (Windows 11, release profile with fat LTO,
2026-11-23); they compare runs on the same machine. The official baseline
is measured on the production KVM (PLAN §16.1) and will replace
`benches/baseline.json` once taken there.

## Gateway parsing

Full frame (`{"op":0,"t":…,"d":…}`) to a typed `Event`, what a shard does
for every dispatch.

| Payload | Size | Mean | Target (§16.1) |
|---|---:|---:|---|
| `MESSAGE_CREATE` | 0.6 KiB | **1.33 µs** | p99 < 50 µs |
| `INTERACTION_CREATE` | 0.7 KiB | **1.38 µs** | – |
| `GUILD_CREATE`, 1000 members, 200 channels, 50 roles, 500 presences | 0.9 MiB | **2.13 ms** | – |
| Filtered event (envelope only), any size | – | **30 ns** | < 5 µs |

Measured 2026-12-23 (0.3.4). `RawEnvelope` cuts `d` out without scanning it:
Discord sends `t`, `s` and `op` first, so `d` is the rest of the message. Other
layouts fall back to `Envelope`. Before, every frame was scanned as a
`RawValue`, and `serde_json` 1.0.157 validates each `RawValue` a second time
(filtered `MESSAGE_CREATE` 0.7 µs, `GUILD_CREATE` 4.3 ms in 0.3.3).

`INTERACTION_CREATE` parses `data` in one pass when `type` comes before it
(Discord's usual key order); before, `data` was always copied into a raw
buffer and parsed a second time. The bench payload now keeps that key order.

## Allocations per frame

| Payload | Allocations | Bytes | Budget (§16.1) |
|---|---:|---:|---|
| Filtered event (envelope only) | 0 | 0 | 0 |
| `MESSAGE_CREATE` | 6 | 1145 | ≤ 15 |
| `INTERACTION_CREATE` | 13 | 1545 | – |
| `GUILD_CREATE` (1000 members) | 14001 | 1.3 MB | – |

`cargo xtask check` runs this bench and fails when a budget is exceeded.

`User::discriminator` is a `Discriminator(u16)` instead of a string: only
bots still have a legacy tag, everyone else sends `"0"`, which cost one
allocation per user. `GUILD_CREATE` allocates about 14 times per member
in this (rich) fixture: names, role lists, presences, and rarely used parts that
are boxed on purpose to keep cached entries small.

## Cache

| Operation | Mean | Target (§16.1) |
|---|---:|---|
| Lookup member by id | **22.7 ns** | < 200 ns |
| Lookup channel by id | **18.2 ns** | < 200 ns |
| `update(MESSAGE_CREATE)`, everything on, 100 messages per channel | 208 ns | – |
| `update(GUILD_CREATE)` with 1000 members, everything on | **491 µs** (was 794) | – |
| same, with 100 other guilds (20 000 channels) cached | 494 µs (was 821) | – |
| `update(GUILD_CREATE)` with the cache off (`CacheConfig::default()`) | **8.8 ns** | – |

With the cache off an event costs a few nanoseconds: the cache checks its
switches before doing any work.

`GUILD_CREATE` inserts members and presences with one lock per map instead
of one per entry, reserves map capacity up front, and skips scanning every
cached channel on a guild's first `GUILD_CREATE` (it used to grow with the
number of guilds). The bench does not time dropping the cache.

The two `GUILD_CREATE` rows were measured on 2026-12-23 (0.3.4); "was" is 0.3.3
on the same day. Members are stored without their user, but used to be cloned
with it first: 1000 dropped `User` copies cost about 290 µs plus freeing them.
`Member::without_user` leaves the user out.

## Binary size

`examples/bot.rs`, release profile with fat LTO: **9.16 MiB** (was 9.85 MiB
before removing `serde(flatten)`/`untagged` from deserialization and parsing
every body from `&str`). About half of a bot binary is serde code of the
models (`cargo bloat`); TLS (`aws-lc-rs`) is 0.2–0.5 MiB.

## Not measured yet

- Rate limiter acquire under contention, zlib-stream inflate, event dispatch
  through the shard task, load replay with p99 latency and RSS (PLAN §16.3).
- The numbers on the production KVM and the 72 h soak test.

## Reproduce

```bash
cargo xtask bench                 # run and compare with benches/baseline.json
cargo xtask bench --save          # make the current run the baseline
cargo xtask bench -- --measurement-time 3   # extra criterion arguments
```
