//! Member TTL, eviction by caps, and user reference counts.

use std::time::Duration;

use cordex_model::gateway::presence::PresenceUpdate;
use cordex_model::guild::Member;
use cordex_model::user::User;
use serde_json::{Value, json};

use super::{
    ALICE, BOB, BOT, GUILD, TEXT, all, ev, id, member, message, presence, ready, replay, user,
};
use crate::{CacheConfig, InMemoryCache, MemberCapPolicy, PreviousState, ResourceType, strip};

const TTL: Duration = Duration::from_mins(10);
const STEP: Duration = Duration::from_secs(1);

type Marked<T> = cordex_model::id::Id<T>;

fn key<T>(n: u64) -> Marked<T> {
    Marked::new(n).unwrap()
}

/// Members, users and voice states, cached on first sight.
fn lazy() -> CacheConfig {
    CacheConfig::new()
        .lazy(ResourceType::MEMBERS | ResourceType::USERS | ResourceType::VOICE_STATES)
        .parts(crate::CacheParts::all())
}

fn new(config: CacheConfig) -> InMemoryCache {
    let cache = InMemoryCache::new(config);
    cache.update(&ev("READY", &ready()));
    cache
}

fn join(cache: &InMemoryCache, guild: u64, n: u64) {
    let mut m = member(n);
    m["guild_id"] = id(guild);
    cache.update(&ev("GUILD_MEMBER_ADD", &m));
}

fn voice(cache: &InMemoryCache, guild: u64, n: u64, channel: Option<u64>) {
    cache.update(&ev(
        "VOICE_STATE_UPDATE",
        &json!({"guild_id": id(guild), "user_id": id(n), "session_id": "s",
            "channel_id": channel.map(id), "member": member(n), "deaf": false,
            "mute": false, "self_deaf": false, "self_mute": false,
            "self_video": false, "suppress": false}),
    ));
}

fn has(cache: &InMemoryCache, guild: u64, n: u64) -> bool {
    cache.member(key(guild), key(n)).is_some()
}

#[test]
fn ttl_expires_members_and_events_extend_it() {
    let cache = new(lazy().member_ttl(Some(TTL)));
    join(&cache, GUILD, ALICE);
    join(&cache, GUILD, BOB);
    cache.advance(TTL);
    assert_eq!(cache.sweep_expired(), 0, "exactly the TTL is not too old");
    // The identical event only refreshes the time.
    join(&cache, GUILD, BOB);
    cache.advance(STEP);
    assert_eq!(cache.sweep_expired(), 1);
    assert!(!has(&cache, GUILD, ALICE) && has(&cache, GUILD, BOB));
    assert!(cache.user(key(ALICE)).is_none());
    assert!(cache.user(key(BOB)).is_some());
    cache.assert_consistent();
}

#[test]
fn update_sweeps_by_itself() {
    let cache = new(lazy().member_ttl(Some(TTL)));
    join(&cache, GUILD, ALICE);
    cache.advance(TTL * 2);
    join(&cache, GUILD, BOB);
    assert!(!has(&cache, GUILD, ALICE) && has(&cache, GUILD, BOB));
    cache.assert_consistent();
}

#[test]
fn nothing_expires_without_ttl() {
    let cache = new(lazy());
    join(&cache, GUILD, ALICE);
    cache.advance(TTL * 1000);
    join(&cache, GUILD, BOB);
    assert_eq!(cache.sweep_expired(), 0);
    assert_eq!(cache.stats().members, 2);
}

#[test]
fn bot_and_voice_members_are_protected() {
    let config = lazy().member_ttl(Some(TTL));
    let cache = new(config.clone());
    join(&cache, GUILD, BOT);
    voice(&cache, GUILD, ALICE, Some(TEXT));
    join(&cache, GUILD, BOB);
    cache.advance(TTL * 2);
    assert_eq!(cache.sweep_expired(), 1);
    assert!(has(&cache, GUILD, BOT) && has(&cache, GUILD, ALICE));

    // Everyone is protected: the caps may be exceeded.
    for limited in [
        config.clone().max_users(Some(1)),
        config.clone().max_members_total(Some(1)),
    ] {
        cache.set_config(limited);
        cache.advance(STEP);
        join(&cache, GUILD, BOT);
        assert!(has(&cache, GUILD, BOT) && has(&cache, GUILD, ALICE));
    }

    // Leaving the channel ends the protection.
    cache.set_config(config);
    voice(&cache, GUILD, ALICE, None);
    cache.advance(TTL * 2);
    assert_eq!(cache.sweep_expired(), 1);
    assert!(has(&cache, GUILD, BOT));
    cache.assert_consistent();
}

#[test]
fn bot_is_protected_without_users() {
    let cache = new(CacheConfig::new()
        .lazy(ResourceType::MEMBERS)
        .member_ttl(Some(TTL)));
    join(&cache, GUILD, BOT);
    cache.advance(TTL * 2);
    assert_eq!(cache.sweep_expired(), 0);
    assert!(has(&cache, GUILD, BOT));
}

#[test]
fn max_users_holds_for_every_event() {
    const CAP: usize = 20;
    let chunk = |n: u64| {
        json!({"guild_id": id(GUILD), "members": [member(n)],
            "chunk_index": 0, "chunk_count": 1})
    };
    let interaction = |n: u64| {
        json!({"id": "1", "application_id": "2", "type": 2, "token": "t", "version": 1,
            "guild_id": id(GUILD), "member": member(n), "entitlements": [],
            "authorizing_integration_owners": {}, "attachment_size_limit": 1,
            "data": {"id": "3", "name": "x", "type": 1}})
    };
    let with_author = |n: u64| {
        let mut m = message(n, TEXT);
        m["author"] = user(n);
        m["member"] = member(n);
        m["member"].as_object_mut().unwrap().remove("user");
        m
    };
    let reaction = |n: u64| {
        json!({"user_id": id(n), "channel_id": id(TEXT), "message_id": "1",
            "guild_id": id(GUILD), "member": member(n), "emoji": {"id": null, "name": "x"},
            "burst": false, "type": 0})
    };
    let joined = |n: u64| {
        let mut m = member(n);
        m["guild_id"] = id(GUILD);
        m
    };
    let voice_state = |n: u64| {
        // No channel: voice members would be protected.
        json!({"guild_id": id(GUILD), "user_id": id(n), "session_id": "s",
            "channel_id": null, "member": member(n), "deaf": false, "mute": false,
            "self_deaf": false, "self_mute": false, "self_video": false, "suppress": false})
    };
    let events: [(&str, &dyn Fn(u64) -> Value); 7] = [
        ("MESSAGE_CREATE", &with_author),
        ("INTERACTION_CREATE", &interaction),
        ("MESSAGE_REACTION_ADD", &reaction),
        ("VOICE_STATE_UPDATE", &voice_state),
        ("GUILD_MEMBER_ADD", &joined),
        ("GUILD_MEMBER_UPDATE", &joined),
        ("GUILD_MEMBERS_CHUNK", &chunk),
    ];
    let config = CacheConfig::new()
        .resources(ResourceType::MEMBERS | ResourceType::USERS)
        .max_users(Some(CAP));
    for (name, build) in events {
        let cache = new(config.clone());
        for n in 1000..1100 {
            cache.advance(STEP);
            cache.update(&ev(name, &build(n)));
            assert!(has(&cache, GUILD, n), "{name}: newest member is stored");
            assert!(cache.stats().users <= CAP, "{name}");
        }
        assert!(cache.stats().members <= CAP, "{name}");
        cache.assert_consistent();
    }

    let cache = new(config);
    let members: Vec<Member> = (1000..1100)
        .map(|n| serde_json::from_value(member(n)).unwrap())
        .collect();
    let left = cache.insert_members(key(GUILD), members);
    assert!(left <= CAP && cache.stats().users <= CAP);
    cache.assert_consistent();
    // Users without a member entry count too, and are stored when full.
    for n in 2000..2100 {
        cache.insert_user(serde_json::from_value(user(n)).unwrap());
        assert!(cache.user(key(n)).is_some());
        assert!(cache.stats().users <= CAP);
    }
}

#[test]
fn users_live_as_long_as_one_member_entry() {
    let cache = new(lazy().member_ttl(Some(TTL)));
    join(&cache, 1, ALICE);
    cache.advance(TTL);
    join(&cache, 2, ALICE);
    cache.advance(STEP);
    assert_eq!(cache.sweep_expired(), 1);
    assert!(!has(&cache, 1, ALICE) && has(&cache, 2, ALICE));
    assert!(cache.user(key(ALICE)).is_some());
    cache.assert_consistent();
}

#[test]
fn max_users_evicts_from_all_guilds_oldest_first() {
    let cache = new(lazy().max_users(Some(3)));
    for guild in 1..=3 {
        join(&cache, guild, ALICE);
    }
    cache.advance(STEP);
    join(&cache, 1, BOB);
    cache.advance(STEP);
    join(&cache, 1, 502);
    cache.advance(STEP);
    // Seen again in one guild only: that counts for the user.
    join(&cache, 3, ALICE);
    cache.advance(STEP);
    join(&cache, 1, 503);
    assert!(!has(&cache, 1, BOB), "oldest user goes");
    assert!((1..=3).all(|g| has(&cache, g, ALICE)));
    cache.assert_consistent();
    for n in 504..507 {
        cache.advance(STEP);
        join(&cache, 1, n);
    }
    assert!((1..=3).all(|g| !has(&cache, g, ALICE)));
    assert!(cache.user(key(ALICE)).is_none());
    cache.assert_consistent();
}

#[test]
fn refs_stay_right_after_leave_and_guild_delete() {
    let cache = replay(all().member_ttl(Some(TTL)).max_users(Some(4)));
    for n in 600..620 {
        cache.advance(STEP);
        join(&cache, 1 + n % 3, n);
        cache.assert_consistent();
    }
    cache.update(&ev(
        "GUILD_MEMBER_REMOVE",
        &json!({"guild_id": id(1 + 619 % 3), "user": user(619)}),
    ));
    cache.assert_consistent();
    cache.update(&ev("GUILD_DELETE", &json!({"id": id(1)})));
    cache.assert_consistent();
    cache.advance(TTL * 2);
    cache.sweep_expired();
    cache.assert_consistent();
    assert_eq!(cache.stats().members, 0);
}

#[test]
fn prune_removes_oldest_first() {
    let cache = new(lazy());
    voice(&cache, GUILD, 700, Some(TEXT));
    for n in 701..710 {
        cache.advance(STEP);
        join(&cache, GUILD, n);
    }
    cache.advance(STEP);
    join(&cache, GUILD, 701);
    assert_eq!(cache.prune_members(3), 7);
    let mut left = cache.guild_member_ids(key(GUILD));
    left.sort_unstable();
    assert_eq!(left, [key(700), key(701), key(709)]);
    assert_eq!(cache.prune_members(0), 3, "protected only as a preference");
    cache.assert_consistent();
}

#[test]
fn member_cap_policies() {
    for (policy, newest) in [
        (MemberCapPolicy::RejectNew, false),
        (MemberCapPolicy::EvictOldest, true),
    ] {
        let cache = new(lazy()
            .max_members_per_guild(Some(5))
            .member_cap_policy(policy));
        for n in 800..810 {
            cache.advance(STEP);
            join(&cache, GUILD, n);
            assert!(cache.stats().members <= 5);
        }
        assert_eq!(has(&cache, GUILD, 809), newest);
        assert_eq!(has(&cache, GUILD, 800), !newest);
        cache.assert_consistent();
    }
    // A batch larger than the cap does not evict its own entries.
    let cache = new(lazy()
        .max_members_per_guild(Some(5))
        .member_cap_policy(MemberCapPolicy::EvictOldest));
    let members = (800..810).map(|n| serde_json::from_value(member(n)).unwrap());
    assert_eq!(cache.insert_members(key(GUILD), members), 5);
    cache.assert_consistent();
}

#[test]
fn total_member_cap_spans_guilds() {
    let cache = new(lazy().max_members_total(Some(20)));
    for n in 0..60 {
        cache.advance(STEP);
        join(&cache, 1 + n % 4, 900 + n);
        assert!(cache.stats().members <= 20);
    }
    assert!(has(&cache, 1 + 59 % 4, 959) && !has(&cache, 1, 900));
    cache.assert_consistent();
}

#[test]
fn lower_limits_apply_at_once() {
    let cache = new(lazy());
    for n in 1000..1100 {
        cache.advance(STEP);
        join(&cache, GUILD, n);
    }
    cache.set_config(lazy().max_users(Some(50)));
    assert!(cache.stats().users <= 50 && cache.stats().members <= 50);
    cache.set_config(lazy().max_members_per_guild(Some(10)));
    assert_eq!(cache.stats().members, 10);
    assert!(has(&cache, GUILD, 1099) && !has(&cache, GUILD, 1050));
    cache.assert_consistent();
}

/// The `*_unchanged` checks list the fields by hand. This
/// fails when a new model field is not compared.
#[test]
fn unchanged_checks_cover_every_field() {
    let hash = "0123456789abcdef0123456789abcdef";
    let deco = json!({"asset": hash, "sku_id": "5"});
    let time = "2024-01-01T00:00:00.000000+00:00";
    let full_member = json!({"nick": "n", "avatar": hash, "banner": hash, "roles": ["3"],
        "joined_at": time, "premium_since": time, "deaf": true, "mute": true, "flags": 1,
        "pending": true, "permissions": "8", "communication_disabled_until": time,
        "avatar_decoration_data": deco, "collectibles": {}});
    let full_user = json!({"username": "u", "discriminator": "0042", "global_name": "g",
        "avatar": hash, "bot": true, "system": true, "mfa_enabled": true, "banner": hash,
        "accent_color": 1, "locale": "de", "verified": true, "flags": 1, "premium_type": 1,
        "public_flags": 1, "avatar_decoration_data": deco, "collectibles": {},
        "primary_guild": {"identity_guild_id": "1", "identity_enabled": true, "tag": "T",
            "badge": hash}});
    let config = all();
    let gid = key(GUILD);

    let mut stored: Member = serde_json::from_value(full_member.clone()).unwrap();
    stored.guild_id = Some(gid);
    let mut names: Vec<String> = field_names(&serde_json::to_value(&stored).unwrap());
    names.retain(|n| n != "guild_id" && n != "user");
    for name in names {
        let mut changed = full_member.clone();
        assert!(
            changed.as_object_mut().unwrap().remove(&name).is_some(),
            "add `{name}` to this test and to `member_unchanged`"
        );
        let changed: Member = serde_json::from_value(changed).unwrap();
        assert!(
            !strip::member_unchanged(&stored, &changed, gid, &config),
            "{name}"
        );
    }
    let same: Member = serde_json::from_value(full_member).unwrap();
    assert!(strip::member_unchanged(&stored, &same, gid, &config));

    let with_id = |mut v: Value| -> User {
        v["id"] = id(1);
        serde_json::from_value(v).unwrap()
    };
    let stored = with_id(full_user.clone());
    let mut names = field_names(&serde_json::to_value(&stored).unwrap());
    names.retain(|n| n != "id" && n != "email");
    for name in names {
        let mut changed = full_user.clone();
        assert!(
            changed.as_object_mut().unwrap().remove(&name).is_some(),
            "add `{name}` to this test and to `user_unchanged`"
        );
        assert!(
            !strip::user_unchanged(&stored, &with_id(changed), &config),
            "{name}"
        );
    }
    assert!(strip::user_unchanged(&stored, &with_id(full_user), &config));

    let full_presence = presence(ALICE);
    let stored: PresenceUpdate = serde_json::from_value(full_presence.clone()).unwrap();
    let mut names = field_names(&serde_json::to_value(&stored).unwrap());
    names.retain(|n| n != "guild_id" && n != "user");
    for name in names {
        let mut changed = full_presence.clone();
        assert!(
            changed.as_object_mut().unwrap().remove(&name).is_some(),
            "add `{name}` to this test and to `presence_unchanged`"
        );
        let changed: PresenceUpdate = serde_json::from_value(changed).unwrap();
        assert!(
            !strip::presence_unchanged(&stored, &changed, gid, &config),
            "{name}"
        );
    }
    assert!(strip::presence_unchanged(&stored, &stored, gid, &config));
}

#[test]
fn unchanged_presences_are_kept() {
    let get = |c: &InMemoryCache| c.presence(key(GUILD), key(ALICE)).unwrap();
    let update = |c: &InMemoryCache, p: &Value| c.update(&ev("PRESENCE_UPDATE", p));
    let idle = {
        let mut p = presence(ALICE);
        p["status"] = json!("idle");
        p
    };
    let quiet = {
        let mut p = presence(ALICE);
        p["activities"] = json!([]);
        p
    };

    let cache = new(all());
    update(&cache, &presence(ALICE));
    let before = get(&cache);
    update(&cache, &presence(ALICE));
    assert!(std::sync::Arc::ptr_eq(&before, &get(&cache)));
    update(&cache, &quiet);
    assert!(get(&cache).activities.is_empty());
    update(&cache, &idle);
    assert_eq!(
        get(&cache).status,
        cordex_model::gateway::presence::Status::Idle
    );

    // Activities are not stored, so changing them changes nothing.
    let cache = new(CacheConfig::new().resources(ResourceType::PRESENCES));
    update(&cache, &presence(ALICE));
    let before = get(&cache);
    update(&cache, &quiet);
    assert!(std::sync::Arc::ptr_eq(&before, &get(&cache)));
}

fn field_names(value: &Value) -> Vec<String> {
    value.as_object().unwrap().keys().cloned().collect()
}

#[test]
fn unchanged_entries_are_kept_with_parts_off() {
    // Nothing of the profile is stored, so its changes do not matter.
    let cache = new(CacheConfig::new().lazy(ResourceType::MEMBERS | ResourceType::USERS));
    join(&cache, GUILD, ALICE);
    let before = (
        cache.member(key(GUILD), key(ALICE)).unwrap(),
        cache.user(key(ALICE)).unwrap(),
    );
    let mut m = member(ALICE);
    m["guild_id"] = id(GUILD);
    m["nick"] = json!("other");
    m["user"]["avatar"] = Value::Null;
    cache.update(&ev("GUILD_MEMBER_ADD", &m));
    let after = (
        cache.member(key(GUILD), key(ALICE)).unwrap(),
        cache.user(key(ALICE)).unwrap(),
    );
    assert!(std::sync::Arc::ptr_eq(&before.0, &after.0));
    assert!(std::sync::Arc::ptr_eq(&before.1, &after.1));
    m["user"]["username"] = json!("renamed");
    m["mute"] = json!(true);
    cache.update(&ev("GUILD_MEMBER_ADD", &m));
    assert_eq!(&*cache.user(key(ALICE)).unwrap().username, "renamed");
    assert!(cache.member(key(GUILD), key(ALICE)).unwrap().mute);
}

#[test]
fn expired_member_has_no_previous_state() {
    let cache = new(lazy().member_ttl(Some(TTL)));
    join(&cache, GUILD, ALICE);
    cache.advance(TTL * 2);
    cache.sweep_expired();
    let previous = cache.update_with_previous(&ev(
        "GUILD_MEMBER_REMOVE",
        &json!({"guild_id": id(GUILD), "user": user(ALICE)}),
    ));
    assert!(matches!(previous, PreviousState::None));
}

#[test]
fn concurrent_updates_keep_refs_consistent() {
    let cache = new(lazy().max_users(Some(30)).member_ttl(Some(TTL)));
    std::thread::scope(|s| {
        for t in 0..4_u64 {
            let cache = &cache;
            s.spawn(move || {
                for i in 0..500_u64 {
                    let n = 1000 + (i * 7 + t * 13) % 90;
                    join(cache, 1 + (i + t) % 3, n);
                    if i % 5 == 0 {
                        cache.update(&ev(
                            "GUILD_MEMBER_REMOVE",
                            &json!({"guild_id": id(1 + i % 3), "user": user(n)}),
                        ));
                    }
                    if i % 50 == 0 {
                        cache.advance(TTL / 4);
                        cache.sweep_expired();
                    }
                }
            });
        }
    });
    cache.assert_consistent();
    join(&cache, 1, 5000);
    assert!(cache.stats().users <= 30);
}
