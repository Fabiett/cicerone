use teloxide::prelude::*;
use teloxide::types::BotCommand;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Start(String),
    Help,
    SetKey(String),
    DelKey(String),
    SetModel(String),
    Status,
    Style(String),
    Tone(String),
    Ask(String),
    Chat(String),
    Stop,
    Mediate(String),
    Verdict(String),
    Recap(String),
    Debate(String),
    Steelman(String),
    Fallacy(String),
    Poll(String),
    Watch(String),
    Context(String),
    Usage(String),
    SetBudget(String),
    Forget,
    IgnoreMe,
    Admin(String),
    MyId,
}

/// Parses a Telegram slash command (handling optional `@bot_username` suffix).
/// Returns `None` if the text does not start with `/` or targets another bot.
pub fn parse_command(text: &str, bot_username: &str) -> Option<Command> {
    let trimmed = text.trim();
    if !trimmed.starts_with('/') {
        return None;
    }

    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next()?;
    let args = parts.next().unwrap_or("").trim().to_string();

    let cmd_raw = head.trim_start_matches('/');
    let (cmd_name, target_bot) = match cmd_raw.split_once('@') {
        Some((name, target)) => (name, Some(target)),
        None => (cmd_raw, None),
    };

    if let Some(target) = target_bot {
        if !bot_username.is_empty() && !target.eq_ignore_ascii_case(bot_username) {
            return None;
        }
    }

    match cmd_name.to_lowercase().as_str() {
        "start" => Some(Command::Start(args)),
        "help" => Some(Command::Help),
        "setkey" => Some(Command::SetKey(args)),
        "delkey" => Some(Command::DelKey(args)),
        "setmodel" | "models" => Some(Command::SetModel(args)),
        "status" => Some(Command::Status),
        "style" | "persona" => Some(Command::Style(args)),
        "tone" => Some(Command::Tone(args)),
        "ask" => Some(Command::Ask(args)),
        "chat" | "talk" | "converse" => Some(Command::Chat(args)),
        "stop" | "endchat" => Some(Command::Stop),
        "mediate" => Some(Command::Mediate(args)),
        "verdict" | "judge" => Some(Command::Verdict(args)),
        "recap" | "tldr" => Some(Command::Recap(args)),
        "debate" => Some(Command::Debate(args)),
        "steelman" => Some(Command::Steelman(args)),
        "fallacy" | "fallacies" => Some(Command::Fallacy(args)),
        "poll" => Some(Command::Poll(args)),
        "watch" => Some(Command::Watch(args)),
        "context" | "ctx" => Some(Command::Context(args)),
        "usage" | "tokens" => Some(Command::Usage(args)),
        "setbudget" => Some(Command::SetBudget(args)),
        "forget" => Some(Command::Forget),
        "ignoreme" => Some(Command::IgnoreMe),
        "admin" => Some(Command::Admin(args)),
        "myid" | "id" => Some(Command::MyId),
        _ => None,
    }
}

pub async fn register_bot_commands(bot: &Bot) -> ResponseResult<()> {
    let cmds = vec![
        BotCommand::new("ask", "One-shot answer to a single question"),
        BotCommand::new("chat", "Start continuous conversation (until /stop)"),
        BotCommand::new("stop", "End continuous /chat conversation"),
        BotCommand::new("mediate", "Mediate an ongoing group conflict"),
        BotCommand::new("verdict", "Deliver a reasoned verdict on a dilemma"),
        BotCommand::new("recap", "Summarize recent group messages"),
        BotCommand::new("debate", "Thesis / Antithesis / Synthesis breakdown"),
        BotCommand::new("steelman", "Restate a user's argument at its strongest"),
        BotCommand::new("fallacy", "Spot logical fallacies in recent messages"),
        BotCommand::new("poll", "Create a Telegram poll from group options"),
        BotCommand::new("style", "Set rhetorical persona (cicero, plato, aurelius...)"),
        BotCommand::new("tone", "Set persona intensity (subtle, balanced, theatrical)"),
        BotCommand::new("watch", "Toggle opt-in tension detector (off by default)"),
        BotCommand::new("context", "Control group context permission (auto, ask, off)"),
        BotCommand::new("usage", "View token usage (yours, @user, or users)"),
        BotCommand::new("setmodel", "Browse live provider models & switch active model"),
        BotCommand::new("status", "Show your active provider, model & settings"),
        BotCommand::new("setkey", "DM only: register your encrypted LLM API key"),
        BotCommand::new("setbudget", "Set personal daily token cap"),
        BotCommand::new("delkey", "DM only: delete stored API key(s)"),
        BotCommand::new("forget", "Wipe buffered message history for this chat"),
        BotCommand::new("ignoreme", "Toggle opt-out of message buffering"),
        BotCommand::new("myid", "Show your Telegram user ID and current chat ID"),
        BotCommand::new("admin", "Admin toolbox (requires ADMIN_USER_ID)"),
        BotCommand::new("help", "Show all commands and setup instructions"),
    ];
    bot.set_my_commands(cmds).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_commands_with_and_without_bot_mention() {
        assert_eq!(
            parse_command("/mediate@cicerone_bot last 30", "cicerone_bot"),
            Some(Command::Mediate("last 30".into()))
        );
        assert_eq!(
            parse_command("/usage @alice", "cicerone_bot"),
            Some(Command::Usage("@alice".into()))
        );
        assert_eq!(
            parse_command("/chat Let's brainstorm", "cicerone_bot"),
            Some(Command::Chat("Let's brainstorm".into()))
        );
        assert_eq!(parse_command("/stop", "cicerone_bot"), Some(Command::Stop));
        assert_eq!(
            parse_command("/context ask", "cicerone_bot"),
            Some(Command::Context("ask".into()))
        );
        assert_eq!(
            parse_command("/admin users", "cicerone_bot"),
            Some(Command::Admin("users".into()))
        );
        assert_eq!(parse_command("/myid", "cicerone_bot"), Some(Command::MyId));
        assert_eq!(
            parse_command("/ask@other_bot hello", "cicerone_bot"),
            None
        );
        assert_eq!(parse_command("plain text", "cicerone_bot"), None);
    }
}
