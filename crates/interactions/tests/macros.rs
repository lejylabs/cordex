//! Integration tests for the derive macros.

#![cfg(feature = "macros")]

use std::time::Duration;

use cordex_interactions::{
    Command, CommandArgs, CommandChoice, CommandOptions, CustomId, InteractionError,
};
use cordex_model::id::{AttachmentId, ChannelId, GenericId, RoleId, UserId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, CommandChoice)]
enum Color {
    #[choice(name = "Discord Blurple", value = "blurple")]
    Blurple,
    Red,
}

#[derive(Debug, PartialEq, CommandArgs)]
struct GreetArgs {
    /// Message to include
    note: String,
    #[arg(choice, description = "Embed color")]
    color: Color,
    #[arg(description = "Repeat count")]
    count: Option<i64>,
}

#[test]
fn derive_command_choice_and_args_generate_valid_command() {
    let choices = Color::choices();
    assert_eq!(choices.len(), 2);
    assert_eq!(Color::from_choice_value("blurple"), Some(Color::Blurple));
    assert_eq!(Color::from_choice_value("red"), Some(Color::Red));
    assert_eq!(Color::from_choice_value("unknown"), None);

    let opts = GreetArgs::options();
    assert_eq!(opts.len(), 3);

    let cmd = Command::slash("greet", "Greet someone").with_args::<GreetArgs>();
    assert!(cmd.validate().is_ok());
}

#[derive(Debug, PartialEq, CommandArgs)]
struct RemindArgs {
    /// When to remind
    after: Duration,
    /// How often to repeat
    every: Option<Duration>,
}

fn remind(options: &str) -> Result<RemindArgs, Box<dyn std::error::Error>> {
    let data: cordex_model::interaction::CommandData = serde_json::from_str(&format!(
        r#"{{"id":"1","name":"remind","type":1,"options":[{options}]}}"#
    ))?;
    Ok(RemindArgs::from_options(&CommandOptions::new(&data))?)
}

#[test]
fn duration_arguments_are_string_options() {
    let cmd = Command::slash("remind", "Reminds you").with_args::<RemindArgs>();
    assert!(cmd.validate().is_ok());
    assert_eq!(
        remind(r#"{"name":"after","type":3,"value":"1h30m"}"#).unwrap(),
        RemindArgs {
            after: Duration::from_mins(90),
            every: None
        }
    );
    let err = remind(r#"{"name":"after","type":3,"value":"soon"}"#).unwrap_err();
    assert!(
        matches!(err.downcast_ref(), Some(InteractionError::InvalidInput(_))),
        "{err}"
    );
    assert!(err.to_string().contains("`after`"), "{err}");
}

#[derive(Debug, PartialEq, CustomId)]
#[custom_id(prefix = "ban")]
struct BanButton {
    user: UserId,
    reason: Option<String>,
    silent: bool,
}

#[derive(Debug, PartialEq, CustomId)]
#[custom_id(prefix = "ticket:close")]
struct CloseTicket;

#[test]
fn derived_custom_ids_round_trip() {
    let id = BanButton {
        user: UserId::new(42).unwrap(),
        reason: Some("a:b".to_owned()),
        silent: true,
    };
    let raw = id.to_custom_id().unwrap();
    assert_eq!(raw, "ban:42:+a%3Ab:1");
    assert_eq!(BanButton::from_custom_id(&raw).unwrap(), id);
    assert!(BanButton::from_custom_id("ban:42").is_err());
    assert!(BanButton::from_custom_id("ban:0::1").is_err());

    assert_eq!(CloseTicket.to_custom_id().unwrap(), "ticket:close");
    assert!(CloseTicket::from_custom_id("ticket:close").is_ok());
    assert!(CloseTicket::from_custom_id("ticket:close:1").is_err());
}

/// Every other supported field type, required and optional.
#[derive(Debug, PartialEq, CommandArgs)]
struct EveryType {
    user: UserId,
    #[arg(channel_types = [GuildText, GuildVoice])]
    channel: ChannelId,
    role: RoleId,
    #[arg(min_value = -1.5, max_value = 2.5)]
    ratio: f64,
    flag: bool,
    other_user: Option<UserId>,
    other_channel: Option<ChannelId>,
    other_role: Option<RoleId>,
    file: Option<AttachmentId>,
    #[arg(mentionable)]
    target: Option<GenericId>,
}

#[test]
fn every_argument_type_is_read() {
    let cmd = Command::slash("all", "Everything").with_args::<EveryType>();
    assert!(cmd.validate().is_ok());
    let data: cordex_model::interaction::CommandData = serde_json::from_str(
        r#"{"id":"1","name":"all","type":1,"options":[
            {"name":"user","type":6,"value":"5"},
            {"name":"channel","type":7,"value":"6"},
            {"name":"role","type":8,"value":"7"},
            {"name":"ratio","type":10,"value":0.5},
            {"name":"flag","type":5,"value":true},
            {"name":"other_role","type":8,"value":"8"}
        ]}"#,
    )
    .unwrap();
    assert_eq!(
        EveryType::from_options(&CommandOptions::new(&data)).unwrap(),
        EveryType {
            user: UserId::new(5).unwrap(),
            channel: ChannelId::new(6).unwrap(),
            role: RoleId::new(7).unwrap(),
            ratio: 0.5,
            flag: true,
            other_user: None,
            other_channel: None,
            other_role: RoleId::new(8),
            file: None,
            target: None,
        }
    );
}
