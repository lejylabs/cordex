//! Moderation command example: `CommandRules`, role hierarchy, optional
//! options, and audit-log reasons.
//!
//! Run with:
//! `DISCORD_TOKEN=... cargo run --example moderation --features cache`

use cordex::cache::{CacheConfig, ResourceType};
use cordex::prelude::*;

#[tokio::main]
async fn main() -> cordex::Result<()> {
    let Ok(token) = std::env::var("DISCORD_TOKEN") else {
        eprintln!("set DISCORD_TOKEN");
        return Ok(());
    };

    let kick = Command::slash("kick", "Kick a member from the server")
        .option(CommandOption::user("user", "Member to kick").required())
        .option(CommandOption::string("reason", "Optional audit log reason"));

    let rules = CommandRules::new()
        .guild_only()
        .user_permissions(Permissions::KICK_MEMBERS)
        .bot_permissions(Permissions::KICK_MEMBERS);

    let cache = CacheConfig::new().resources(
        ResourceType::GUILDS | ResourceType::MEMBERS | ResourceType::ROLES | ResourceType::USERS,
    );

    Bot::new(token)
        .cache(cache)
        .command_with(kick, rules, |ctx: CommandContext| async move {
            let guild_id = ctx.require_guild()?;
            let target = ctx.user_option("user")?;
            let reason = ctx
                .string_option_opt("reason")?
                .unwrap_or("No reason provided");
            let moderator_id = ctx.user().map(|u| u.id);

            if let (Some(cache), Some(mod_id)) = (ctx.cache(), moderator_id)
                && matches!(cache.can_moderate(guild_id, mod_id, target.id), Ok(false))
            {
                return Err(cordex::Error::user(
                    "You cannot moderate a member with an equal or higher role.",
                ));
            }

            ctx.http()
                .remove_guild_member(guild_id, target.id)
                .reason(reason)?
                .await?;

            ctx.reply_ephemeral(format!("Kicked **{}** ({reason}).", target.username))
                .await
        })
        .run_until_ctrl_c()
        .await
}
