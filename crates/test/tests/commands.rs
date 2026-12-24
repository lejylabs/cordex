//! Command rules, error answers, pagination, typed ids and text commands of
//! the simple layer, driven through [`TestBot`].

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cordex::prelude::*;
use cordex_model::component::TextDisplay;
use cordex_test::{InteractionResult, TestBot, settle};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Id of every message the mock returns.
const MESSAGE: u64 = 900_000_000_000_000_001;

async fn ok(ctx: CommandContext) -> cordex::Result<()> {
    ctx.reply("ok").await
}

fn message_id() -> MessageId {
    MessageId::new(MESSAGE).unwrap_or_else(|| MessageId::from(std::num::NonZeroU64::MIN))
}

fn contents(result: &InteractionResult) -> Vec<String> {
    result
        .replies()
        .iter()
        .chain(&result.followups())
        .filter_map(|r| r.get("content")?.as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn rules_explain_why_a_command_is_refused() -> TestResult {
    let bot = Bot::new("mock")
        .command_with(
            Command::slash("server", "x"),
            CommandRules::new().guild_only(),
            ok,
        )
        .command_with(
            Command::slash("purge", "x"),
            CommandRules::new().bot_permissions(Permissions::MANAGE_MESSAGES),
            ok,
        )
        .command_with(
            Command::slash("custom", "x"),
            CommandRules::new().check(|_ctx: CommandContext| async {
                Err(cordex::Error::user("Not on Mondays."))
            }),
            ok,
        );
    let harness = TestBot::new(bot).await?;

    harness.slash("server").send().await.assert_replied("ok");
    let refused = harness.slash("server").in_dm().send().await;
    assert_eq!(contents(&refused), ["This can only be used in a server."]);
    refused.assert_ephemeral();

    let refused = harness.slash("purge").send().await;
    assert_eq!(
        contents(&refused),
        ["I need the permission Manage Messages to do this."]
    );
    let refused = harness.slash("custom").send().await;
    assert_eq!(contents(&refused), ["Not on Mondays."]);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn rules_limit_uses_and_parallel_runs() -> TestResult {
    let bot = Bot::new("mock")
        .command_with(
            Command::slash("roll", "x"),
            CommandRules::new().cooldown(2, Duration::from_secs(60), CooldownScope::User),
            ok,
        )
        .command_with(
            Command::slash("backup", "x"),
            CommandRules::new().max_concurrent(1, CooldownScope::Guild),
            |ctx: CommandContext| async move {
                tokio::time::sleep(Duration::from_secs(2)).await;
                ctx.reply("backup done").await
            },
        );
    let harness = TestBot::new(bot).await?;

    harness.slash("roll").send().await.assert_replied("ok");
    harness.slash("roll").send().await.assert_replied("ok");
    harness.slash("roll").send().await.assert_replied("60s");
    let bob = UserId::new(7).ok_or("id")?;
    harness
        .slash("roll")
        .as_user(bob)
        .send()
        .await
        .assert_replied("ok");
    tokio::time::advance(Duration::from_secs(60)).await;
    harness.slash("roll").send().await.assert_replied("ok");

    assert_eq!(contents(&harness.slash("backup").send().await), [""; 0]);
    harness
        .slash("backup")
        .send()
        .await
        .assert_replied("already running");
    tokio::time::sleep(Duration::from_secs(3)).await;
    // The slot is free again: the second run starts and answers nothing yet.
    assert_eq!(contents(&harness.slash("backup").send().await), [""; 0]);
    Ok(())
}

#[tokio::test]
async fn internal_errors_stay_hidden_and_reach_on_error() -> TestResult {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let bot = Bot::new("mock")
        .slash("db", "x", |_ctx: CommandContext| async {
            Err(cordex::Error::other("password=hunter2"))
        })
        .on_error(move |_ctx, err| {
            if let Ok(mut log) = log.lock() {
                log.push(err.to_string());
            }
            async {}
        });
    let harness = TestBot::new(bot).await?;
    let result = harness.slash("db").send().await;
    assert_eq!(
        contents(&result),
        ["Something went wrong while handling this."]
    );
    assert_eq!(
        *seen.lock().map_err(|e| e.to_string())?,
        ["password=hunter2"]
    );
    Ok(())
}

#[tokio::test]
async fn own_error_message_and_texts_replace_the_built_in_ones() -> TestResult {
    let fails = |_ctx: CommandContext| async { Err(cordex::Error::GuildOnly) };
    // An own general message must not be mixed with English guard texts.
    let harness = TestBot::new(
        Bot::new("mock")
            .error_message(Some("Das hat nicht geklappt."))
            .slash("x", "x", fails),
    )
    .await?;
    assert_eq!(
        contents(&harness.slash("x").send().await),
        ["Das hat nicht geklappt."]
    );

    let harness = TestBot::new(
        Bot::new("mock")
            .error_text(|err, _locale| {
                matches!(err, cordex::Error::GuildOnly).then(|| "Nur auf Servern.".to_owned())
            })
            .slash("x", "x", fails),
    )
    .await?;
    assert_eq!(
        contents(&harness.slash("x").send().await),
        ["Nur auf Servern."]
    );

    let harness = TestBot::new(Bot::new("mock").error_message(None).slash("x", "x", fails)).await?;
    assert_eq!(harness.slash("x").send().await.requests().len(), 0);
    Ok(())
}

#[tokio::test]
async fn interaction_error_hook_answers_once() -> TestResult {
    let bot = Bot::new("mock")
        .slash("a", "x", |_ctx: CommandContext| async {
            Err(cordex::Error::other("boom"))
        })
        .on_button("b", |ctx: ComponentContext| async move {
            ctx.defer_update().await?;
            Err(cordex::Error::other("boom"))
        })
        .on_interaction_error(|ctx: InteractionErrorContext, err| async move {
            ctx.answer(format!("{} failed: {err}", ctx.name())).await
        });
    let harness = TestBot::new(bot).await?;
    assert_eq!(
        contents(&harness.slash("a").send().await),
        ["a failed: boom"]
    );
    // After `defer_update` the message itself must stay untouched.
    let result = harness.click_button(message_id(), "b").send().await;
    assert_eq!(result.edits().len(), 0);
    assert_eq!(result.followups().len(), 1);
    result.assert_ephemeral();
    Ok(())
}

#[tokio::test]
async fn user_errors_arrive_after_an_earlier_answer() -> TestResult {
    let bot = || {
        Bot::new("mock")
            .slash("user", "x", |ctx: CommandContext| async move {
                ctx.reply("Working...").await?;
                Err(cordex::Error::user("Sold out."))
            })
            .slash("internal", "x", |ctx: CommandContext| async move {
                ctx.reply("Working...").await?;
                Err(cordex::Error::other("boom"))
            })
            .slash("hidden", "x", |ctx: CommandContext| async move {
                ctx.defer().await?;
                ctx.reply_ephemeral("Only for you.").await?;
                Err(cordex::Error::user("Sold out."))
            })
    };
    let harness = TestBot::new(bot()).await?;
    let result = harness.slash("user").send().await;
    assert_eq!(contents(&result), ["Working...", "Sold out."]);
    let result = harness.slash("internal").send().await;
    assert_eq!(contents(&result), ["Working..."]);
    let result = harness.slash("hidden").send().await;
    assert_eq!(contents(&result), ["Only for you.", "Sold out."]);

    // A hook that sends nothing changes nothing; one that answers replaces it.
    let harness = TestBot::new(bot().on_interaction_error(|_ctx, _err| async { Ok(()) })).await?;
    let result = harness.slash("user").send().await;
    assert_eq!(contents(&result), ["Working...", "Sold out."]);
    let harness = TestBot::new(bot().on_interaction_error(
        |ctx: InteractionErrorContext, _err| async move { ctx.answer("Hook.").await },
    ))
    .await?;
    let result = harness.slash("user").send().await;
    assert_eq!(contents(&result), ["Working...", "Hook."]);
    Ok(())
}

#[tokio::test]
async fn ephemeral_reply_after_defer_update_keeps_the_message() -> TestResult {
    let bot = Bot::new("mock").on_button("b", |ctx: ComponentContext| async move {
        ctx.defer_update().await?;
        ctx.reply_ephemeral("Saved.").await
    });
    let harness = TestBot::new(bot).await?;
    let result = harness.click_button(message_id(), "b").send().await;
    assert_eq!(contents(&result), ["Saved."]);
    assert!(
        result.requests().iter().all(|r| r.method != "DELETE"),
        "{:#?}",
        result.requests()
    );
    Ok(())
}

fn last_components(result: &InteractionResult) -> Vec<Value> {
    result
        .requests()
        .iter()
        .rev()
        .find_map(|r| {
            let json = r.json.as_ref()?;
            json.get("components")
                .or_else(|| json.get("data")?.get("components"))?
                .as_array()
                .cloned()
        })
        .unwrap_or_default()
}

#[tokio::test(start_paused = true)]
async fn pages_keep_their_own_components() -> TestResult {
    let bot = Bot::new("mock")
        .slash("pages", "x", |ctx: CommandContext| async move {
            let page = |text: &str| Reply::layout(vec![TextDisplay::new(text).into()]);
            ctx.paginate([page("one"), page("two")], Duration::from_secs(30))
                .await
        })
        .on_button("own", |ctx: ComponentContext| async move {
            ctx.reply_ephemeral("own button").await
        });
    let harness = TestBot::new(bot).await?;
    let shown = last_components(&harness.slash("pages").send().await);
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0]["content"], "one");
    assert_eq!(shown[1]["components"][1]["label"], "1 / 2");

    let click = harness
        .click_button(message_id(), "cordex_page:next")
        .send()
        .await;
    let shown = last_components(&click);
    assert_eq!(shown[0]["content"], "two");
    assert_eq!(shown[1]["components"][2]["disabled"], true);

    // Buttons of the page itself reach their normal handler.
    let own = harness.click_button(message_id(), "own").send().await;
    assert_eq!(contents(&own), ["own button"]);

    // After the timeout the last page stays, with disabled buttons.
    let before = harness.mock_http().len();
    tokio::time::sleep(Duration::from_secs(31)).await;
    settle().await;
    let closed = InteractionResult::from_requests(harness.mock_http().requests_since(before));
    let shown = last_components(&closed);
    assert_eq!(shown[0]["content"], "two");
    assert_eq!(shown[1]["components"][0]["disabled"], true);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn lazy_pages_load_on_demand_and_report_failures() -> TestResult {
    let loads = Arc::new(AtomicU32::new(0));
    let counter = Arc::clone(&loads);
    let bot = Bot::new("mock").slash("top", "x", move |ctx: CommandContext| {
        let counter = Arc::clone(&counter);
        async move {
            Paginator::new(Duration::from_secs(30))
                .jump_buttons(true)
                .run_lazy(&ctx, 100, |page| {
                    counter.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if page == 99 {
                            return Err(cordex::Error::user("The last page is broken."));
                        }
                        Ok(Reply::new(format!("page {page}")))
                    }
                })
                .await
        }
    });
    let harness = TestBot::new(bot).await?;
    harness.slash("top").send().await.assert_replied("page 0");
    assert_eq!(loads.load(Ordering::SeqCst), 1);

    let failed = harness
        .click_button(message_id(), "cordex_page:last")
        .send()
        .await;
    assert_eq!(
        contents(&failed),
        ["page 0", "The last page is broken."],
        "{:#?}",
        failed.requests()
    );
    assert_eq!(
        last_components(&failed)[0]["components"][3]["disabled"],
        true
    );
    assert_eq!(loads.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn failing_pages_use_the_texts_of_the_bot() -> TestResult {
    let pages = |ctx: CommandContext| async move {
        Paginator::new(Duration::from_secs(30))
            .run_lazy(&ctx, 2, |page| async move {
                if page == 1 {
                    return Err(cordex::Error::other("boom"));
                }
                Ok(Reply::new("page 0"))
            })
            .await
    };
    let bot = || {
        Bot::new("mock")
            .error_message(Some("Das hat nicht geklappt."))
            .slash("p", "x", pages)
    };
    let hooked = bot().on_interaction_error(|ctx: InteractionErrorContext, _err| async move {
        ctx.answer("Hook.").await
    });
    for (bot, text) in [(bot(), "Das hat nicht geklappt."), (hooked, "Hook.")] {
        let harness = TestBot::new(bot).await?;
        harness.slash("p").send().await.assert_replied("page 0");
        let failed = harness
            .click_button(message_id(), "cordex_page:next")
            .send()
            .await;
        assert_eq!(contents(&failed), ["page 0", text]);
    }
    Ok(())
}

#[tokio::test]
async fn a_single_page_is_a_plain_reply() -> TestResult {
    let bot = Bot::new("mock").slash("p", "x", |ctx: CommandContext| async move {
        ctx.paginate([Reply::new("only")], Duration::from_secs(30))
            .await
    });
    let harness = TestBot::new(bot).await?;
    let result = harness.slash("p").send().await;
    assert_eq!(contents(&result), ["only"]);
    assert_eq!(result.requests().len(), 1);
    Ok(())
}

#[derive(Debug, PartialEq)]
struct Vote {
    poll: u32,
}

impl CustomId for Vote {
    const PREFIX: &'static str = "vote";
    fn to_fields(&self) -> Vec<String> {
        vec![self.poll.to_field()]
    }
    fn from_fields(fields: &[&str]) -> Option<Self> {
        let [poll] = fields else { return None };
        CustomIdField::from_field(poll).map(|poll| Self { poll })
    }
}

#[tokio::test]
async fn typed_buttons_and_outdated_ids() -> TestResult {
    let bot = Bot::new("mock").mount(BotModule::new().on_typed_button(
        |ctx: ComponentContext, vote: Vote| async move {
            ctx.reply(format!("poll {}", vote.poll)).await
        },
    ));
    let harness = TestBot::new(bot).await?;
    let id = Vote { poll: 12 }.to_custom_id()?;
    let result = harness.click_button(message_id(), id).send().await;
    assert_eq!(contents(&result), ["poll 12"]);
    let result = harness
        .click_button(message_id(), "vote:old:1")
        .send()
        .await;
    assert_eq!(
        contents(&result),
        ["This is no longer valid. Please start again."]
    );
    Ok(())
}

#[tokio::test]
async fn text_commands_with_aliases_usage_and_help() -> TestResult {
    let bot = Bot::new("mock").prefix("!").prefix_help("help").mount(
        BotModule::new()
            .prefix_command_with(
                PrefixCommand::new("Mute")
                    .alias("M")
                    .description("Mutes a user")
                    .usage("<user> <time>"),
                |ctx: PrefixContext| async move {
                    let mut args = ctx.args();
                    let user: UserId = args.required("user")?;
                    let time: Duration = args.required("time")?;
                    let text = format!("{} {user} {}", ctx.command_name(), time.as_secs());
                    ctx.reply(text).await?;
                    Ok(())
                },
            )
            .prefix_command_with(
                PrefixCommand::new("secret").hidden(),
                |_ctx: PrefixContext| async { Err(cordex::Error::other("internal")) },
            ),
    );
    let harness = TestBot::new(bot).await?;
    let channel = ChannelId::new(5).ok_or("id")?;
    let sent = async |text: &str| {
        let result = harness.send_message(channel, text).send().await;
        result
            .sent_messages()
            .iter()
            .filter_map(|m| m["content"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };

    assert_eq!(sent("!m <@9> 2m").await, ["mute 9 120"]);
    assert_eq!(
        sent("!mute <@9>").await,
        ["`time` is missing.\nUsage: `!mute <user> <time>`"]
    );
    assert_eq!(sent("!secret").await, [""; 0]);
    assert_eq!(
        sent("!help").await,
        ["`!help [command]`: Lists all commands\n`!mute <user> <time>`: Mutes a user"]
    );
    assert_eq!(
        sent("!help M").await,
        ["`!mute <user> <time>`\nMutes a user\nAlso: `m`"]
    );
    assert_eq!(sent("!help nope").await, ["There is no such command."]);
    Ok(())
}

#[tokio::test]
async fn suggestions_are_ranked() -> TestResult {
    let bot = Bot::new("mock").autocomplete("fruit", |ctx: AutocompleteContext| async move {
        ctx.suggest_matching(["Pineapple", "Banana", "Apple"].map(|f| Choice::string(f, f)))
            .await
    });
    let harness = TestBot::new(bot).await?;
    harness
        .trigger_autocomplete("fruit", "name", "app")
        .send()
        .await
        .assert_autocomplete_choices(&["Apple", "Pineapple"]);
    Ok(())
}

#[tokio::test]
async fn invalid_daily_time_fails_before_connecting() {
    let result = Bot::new("mock")
        .daily_at(24, 0, |_ctx: Context| async { Ok(()) })
        .run()
        .await;
    assert!(result.is_err_and(|e| e.to_string().contains("daily_at(24, 0)")));
}

#[tokio::test(start_paused = true)]
async fn daily_task_does_not_run_at_startup() -> TestResult {
    let runs = Arc::new(AtomicU32::new(0));
    let counter = Arc::clone(&runs);
    // About twelve hours away, whenever this test runs.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    let hour = u8::try_from((now.as_secs() / 3600 + 12) % 24)?;
    let bot = Bot::new("mock").daily_at(hour, 0, move |_ctx: Context| {
        counter.fetch_add(1, Ordering::SeqCst);
        async { Ok(()) }
    });
    let harness = TestBot::new(bot).await?;
    let schedulers = harness.start_schedulers();
    settle().await;
    assert_eq!(runs.load(Ordering::SeqCst), 0);
    schedulers.shutdown(Duration::from_secs(1)).await;
    Ok(())
}
