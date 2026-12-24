# Commands & Interactions

`cordex` supports all Discord application command types — **slash commands**, **user context-menu commands**, and **message context-menu commands** — along with typed option builders, autocomplete, permissions, and middleware hooks.

## Registering Commands

Use the shorthand helpers for simple commands, or `Command::slash` / `Command::user` / `Command::message` when you need options or permissions:

```rust,no_run
use cordex::prelude::*;

async fn run(token: String) -> cordex::Result<()> {
    Bot::new(token)
        // Shorthand for an optionless slash command
        .slash("ping", "Check if the bot is alive", |ctx: CommandContext| async move {
            ctx.reply("Pong!").await
        })
        // Slash command with typed option shortcuts
        .command(
            Command::slash("ban", "Ban a member")
                .required_user("target", "Member to ban")
                .string("reason", "Audit log reason")
                .default_member_permissions(Permissions::BAN_MEMBERS),
            |ctx: CommandContext| async move {
                let target = ctx.user_option("target")?;
                let reason = ctx.string_opt("reason")?.unwrap_or("No reason given");
                ctx.reply_ephemeral(format!("Would ban {} ({reason})", target.mention()))
                    .await
            },
        )
        // Right-click a user
        .user_command("User Info", |ctx: CommandContext| async move {
            ctx.reply_ephemeral("Showing user info…").await
        })
        // Right-click a message
        .message_command("Bookmark", |ctx: CommandContext| async move {
            ctx.reply_ephemeral("Bookmarked!").await
        })
        .run_until_ctrl_c()
        .await
}
```

### Option Builders & Getters

`Command` provides direct option builders for every Discord option type:

| Builder (optional) | Builder (required) | Getter on `CommandContext` |
|---|---|---|
| `.string(name, desc)` | `.required_string(name, desc)` | `ctx.string_opt(name)` / `ctx.string_option(name)?` |
| `.integer(name, desc)` | `.required_integer(name, desc)` | `ctx.integer_opt(name)` / `ctx.integer_option(name)?` |
| `.number(name, desc)` | `.required_number(name, desc)` | `ctx.number_opt(name)` / `ctx.number_option(name)?` |
| `.boolean(name, desc)` | `.required_boolean(name, desc)` | `ctx.boolean_opt(name)` / `ctx.boolean_option(name)?` |
| `.user_option(name, desc)` | `.required_user(name, desc)` | `ctx.user_opt(name)` / `ctx.user_option(name)?` |
| `.role(name, desc)` | `.required_role(name, desc)` | `ctx.role_opt(name)` / `ctx.role_option(name)?` |
| `.channel(name, desc)` | `.required_channel(name, desc)` | `ctx.channel_opt(name)` / `ctx.channel_option(name)?` |
| `.attachment(name, desc)` | `.required_attachment(name, desc)` | `ctx.attachment_opt(name)` / `ctx.attachment_option(name)?` |

For advanced options (min/max values, choices, channel types, autocomplete), pass a `CommandOption` to `.option(...)`.

## Command Sync & Guild-Scoped Commands

By default, `Bot` registers commands globally on the first `READY` — and skips the overwrite if Discord's registered commands already match your local definitions.

- **Instant testing on a dev server:** use `.guild_commands(guild_id)` (guild commands update immediately, unlike global commands).
- **External deployment:** call `.register_commands(false)` if a separate deploy script or another process manages command registration.
- **Modular bots:** group related commands, component/modal handlers, events, and module-scoped `before_command` guards in a `BotModule` and attach it with `Bot::mount(module)`.
- **Subcommands:** inspect the invoked subcommand with `ctx.subcommand()`, `ctx.subcommand_group()`, `ctx.subcommand_name()`, and `ctx.subcommand_path()`.

## Auto-Defer & Ephemeral Replies

Discord requires an initial response within **3 seconds**. `Bot` automatically defers an interaction after **2.5 seconds** if your handler hasn't responded yet, so slow database or HTTP calls won't fail with "Unknown interaction".

You can also defer explicitly:

```rust,no_run
use cordex::prelude::*;

async fn slow_command(ctx: CommandContext) -> cordex::Result<()> {
    ctx.defer_ephemeral().await?;
    // ... do slow work ...
    ctx.edit("Done!").await?;
    Ok(())
}
```

When editing messages, interaction responses, or webhook messages via `cordex-http` / `cordex-model`, you can explicitly remove existing components, embeds, or attachments with `.components(vec![])`, `.clear_embeds()`, and `.clear_attachments()` (for example `InteractionResponse::update_message("Closed.").clear_components()`).

## Checks & Limits per Command

`CommandRules` keeps checks out of the handler. The first failing check ends the command, and the user is told why:

```rust,no_run
use std::time::Duration;
use cordex::prelude::*;

fn wire(bot: Bot) -> Bot {
    bot.command_with(
        Command::slash("purge", "Deletes messages"),
        CommandRules::new()
            .guild_only()
            .user_permissions(Permissions::MANAGE_MESSAGES)
            .bot_permissions(Permissions::MANAGE_MESSAGES)
            .cooldown(3, Duration::from_secs(60), CooldownScope::User)
            .max_concurrent(1, CooldownScope::Channel),
        |ctx: CommandContext| async move { ctx.reply("Done.").await },
    )
}
```

Also available: `.nsfw_only()`, `.role(id)`, `.owners([...])`, `.entitlement(sku)`, and `.check(|ctx| async { ... })` for your own.

## Errors

Return `Error::user(...)` for texts the user should read, and use `ResultExt` for errors of other crates:

```rust,no_run
use cordex::prelude::*;

async fn buy(ctx: CommandContext) -> cordex::Result<()> {
    let coins: u32 = ctx
        .string_option("coins")?
        .parse()
        .or_user_error("Please enter a whole number.")?; // sent to the user
    let price = std::fs::read_to_string("price.txt").or_other()?; // only logged
    if price.trim() != coins.to_string() {
        return Err(cordex::Error::user("That is not the price."));
    }
    ctx.reply("Bought!").await
}
```

- **`Bot::error_text(|err, locale| ...)`** chooses or translates the text for any error, including failed guards.
- **`Bot::on_interaction_error(|ctx, err| ...)`** gives you the interaction of a failed command, component or modal; `ctx.answer(...)` always reaches the user, whatever the handler already sent.
- **`Bot::error_message(...)`** sets the general text for internal errors. If you set your own, failed guards use it too, unless `error_text` returns something for them.
- **`err.is_user_error()`** helps to leave wrong input and missing permissions out of your error reports.

## Typed Arguments

With the `macros` feature, options can be read into a struct:

```rust,ignore
use std::time::Duration;
use cordex::prelude::*;

#[derive(CommandArgs)]
struct Mute {
    /// Who to mute
    user: UserId,
    /// How long, e.g. 1h30m
    time: Duration,
    /// Audit log reason
    reason: Option<String>,
}

bot.command(
    Command::slash("mute", "Mutes a member").with_args::<Mute>(),
    |ctx: CommandContext| async move {
        let args: Mute = ctx.args()?;
        ctx.reply(format!("Muted {} for {:?}", args.user.mention(), args.time)).await
    },
)
```

Without macros, `ctx.duration_option("time")?` reads a string option as a duration.

## Autocomplete

`ctx.suggest_matching(choices)` keeps what matches the typed text, sorts the best matches first and sends up to 25:

```rust,no_run
use cordex::prelude::*;

fn wire(bot: Bot) -> Bot {
    bot.autocomplete("fruit", |ctx: AutocompleteContext| async move {
        let fruits = ["Apple", "Banana", "Pineapple"];
        ctx.suggest_matching(fruits.map(|f| Choice::string(f, f))).await
    })
}
```

## Text Commands

```rust,no_run
use cordex::prelude::*;

fn wire(bot: Bot) -> Bot {
    bot.prefix("!")
        .prefix_help("help") // !help and !help ban
        .prefix_command_with(
            PrefixCommand::new("ban")
                .alias("b")
                .description("Bans a user")
                .usage("<user> <reason>"),
            |ctx: PrefixContext| async move {
                let mut args = ctx.args();
                let user: UserId = args.required("user")?;
                let reason = args.required_rest("reason")?;
                ctx.reply(format!("Would ban {}: {reason}", user.mention())).await?;
                Ok(())
            },
        )
}
```

A missing or wrong argument is answered with an explanation and the usage line. `args.optional::<T>("name")?` returns `None` when nothing is left. Implement `PrefixArg` for your own types. Text commands need the privileged `MESSAGE_CONTENT` intent.

## Pre-Command Hooks, Cooldowns, Permissions & Error Handling

- **`.before_command(|ctx| ...)`** runs before every command handler (chainable; module-scoped when added on a `BotModule`). Return `Ok(false)` to block execution.
- **`.command_with_cooldown(cmd, duration, CooldownScope::User, handler)`** enforces per-command cooldowns (`User`, `Channel`, `Guild`, or `Global`) with automatic ephemeral notices (customizable via `.cooldown_message(...)`). For custom keys, `cordex::bot::Cooldowns<K>` is also available.
- **`ctx.require_user_perm(perm)?` / `ctx.require_bot_perm(perm)?`** return `Error::MissingPermission` when a required permission is absent.
- **Additional interaction guards:** `ctx.require_guild()?` (returns `GuildId`), `ctx.require_nsfw()?`, `ctx.require_role(role_id)?`, `ctx.require_entitlement(sku_id)?`, and `ctx.require_owner(&owners)?` short-circuit with typed `cordex::Error` variants (`GuildOnly`, `NsfwOnly`, `MissingRole`, `MissingEntitlement`, `OwnerOnly`).
- **`.on_error(|ctx, err| ...)`** catches every `Err` returned by any handler in one central place.
