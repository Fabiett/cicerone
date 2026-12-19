use crate::bot::admin::handle_admin_command;
use crate::bot::commands::{parse_command, Command};
use crate::bot::context::{send_context_permission_prompt, PendingContextRequest};
use crate::bot::AppState;
use crate::db::{
    ChatRecord, DecryptedApiKey, NewErrorLog, NewUsageRecord, UserGroupSummary, UserRecord,
    UserUsageReport,
};
use crate::format::{escape_html, markdown_to_telegram_html, render_markdown_chunks};
use crate::llm::{pricing, ChatTurn, LlmRequest, ModelInfo, Provider, Role};
use crate::personas::{build_system_prompt, parse_inline_overrides, Persona, Tone};
use crate::prompts::{
    dm_cross_group_permission_directive, extract_context_request, format_transcript,
    group_context_permission_directive, looks_like_leaked_api_key, strip_partial_context_marker,
    ContextPermissionRequest, PollSpec, DIRECTIVE_ASK_DM, DIRECTIVE_ASK_GROUP,
    DIRECTIVE_CHAT_CONTINUOUS, DIRECTIVE_DEBATE, DIRECTIVE_FALLACY, DIRECTIVE_MEDIATE,
    DIRECTIVE_POLL, DIRECTIVE_RECAP, DIRECTIVE_STEELMAN, DIRECTIVE_VERDICT,
};
use crate::tension::evaluate_tension;
use chrono::{Duration, Utc};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant};
use teloxide::payloads::{EditMessageTextSetters, SendMessageSetters};
use teloxide::prelude::*;
use teloxide::types::{
    ChatAction, InlineKeyboardButton, InlineKeyboardMarkup, MessageId, ParseMode, ReplyParameters,
};

pub async fn handle_message(bot: Bot, msg: Message, state: Arc<AppState>) -> ResponseResult<()> {
    let Some(from) = msg.from.as_ref() else {
        return Ok(());
    };
    if from.is_bot {
        return Ok(());
    }

    // Intercept inline messages posted via Cicerone in groups where the bot is present:
    // capture `reply_to_message` for `ChosenInlineResult` and avoid buffering our own placeholder.
    if msg
        .via_bot
        .as_ref()
        .map(|b| b.id == state.bot_id)
        .unwrap_or(false)
    {
        let user_id = from.id.0 as i64;
        let (replied_author, replied_text) = match msg.reply_to_message() {
            Some(replied) => {
                let author = replied.from.as_ref().map(format_user_display);
                let content = replied
                    .text()
                    .or_else(|| replied.caption())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                (author, content)
            }
            None => (None, None),
        };
        state
            .inline_cache
            .record_reply_context(user_id, msg.chat.id.0, replied_author, replied_text)
            .await;
        return Ok(());
    }

    let text = match msg.text().or_else(|| msg.caption()) {
        Some(t) if !t.trim().is_empty() => t.trim().to_string(),
        _ => return Ok(()),
    };

    let user_id = from.id.0 as i64;
    let chat_id = msg.chat.id.0;
    let is_private = msg.chat.is_private();
    let display_name = format_user_display(from);
    let username = from.username.as_deref();
    let chat_type = chat_type_str(&msg);
    let chat_title = msg.chat.title();

    // Group API-key leak protection BEFORE buffering or persisting anything
    if !is_private && (text.starts_with("/setkey") || looks_like_leaked_api_key(&text)) {
        let _ = bot.delete_message(msg.chat.id, msg.id).await;
        let warning = format!(
            "⚠️ <b>Security warning</b>\nNever paste API keys in a group chat! \
             I attempted to delete your message. Please revoke/rotate that key if it was exposed, \
             then configure a key privately via DM: https://t.me/{}?start=setup",
            escape_html(&state.bot_username)
        );
        let _ = send_html_reply(&bot, msg.chat.id, None, &warning, None).await;
        return Ok(());
    }

    let user = match state.db.upsert_user(user_id, username, &display_name).await {
        Ok(u) => u,
        Err(err) => {
            tracing::error!(error = %err, user_id, "Failed to upsert user");
            return Ok(());
        }
    };

    let chat = match state
        .db
        .upsert_chat(
            chat_id,
            chat_type,
            chat_title,
            state.config.buffer_max_messages,
        )
        .await
    {
        Ok(c) => c,
        Err(err) => {
            tracing::error!(error = %err, chat_id, "Failed to upsert chat");
            return Ok(());
        }
    };

    if let Some(cmd) = parse_command(&text, &state.bot_username) {
        dispatch_command(&bot, &msg, &state, &user, &chat, cmd).await?;
        return Ok(());
    }

    // Non-command message flow
    if is_private {
        if chat.chat_active != 0 {
            // Continuous /chat session active in DM: buffer user turn & reply with memory
            let _ = state
                .db
                .push_buffered_message(
                    chat_id,
                    msg.id.0 as i64,
                    user_id,
                    &display_name,
                    username,
                    msg.reply_to_message().map(|r| r.id.0 as i64),
                    &text,
                    40,
                    state.config.buffer_max_age_hours,
                )
                .await;

            handle_continuous_chat_turn(&bot, &msg, &state, &user, &chat, &text).await?;
        } else {
            // One-shot mode: do not implicitly reply to plain DM text; offer a clear hint + button
            let kb = InlineKeyboardMarkup::new(vec![vec![InlineKeyboardButton::callback(
                "💬 Start Continuous /chat",
                "chat:start",
            )]]);
            let hint = "💬 <b>Continuous chat is OFF</b>\n\
                        Use <code>/ask &lt;question&gt;</code> for a one-shot answer, \
                        or run <code>/chat</code> to keep conversing until <code>/stop</code>.";
            send_html_reply(&bot, msg.chat.id, Some(msg.id), hint, Some(kb)).await?;
        }
        return Ok(());
    }

    // Group passive buffering (respecting /ignoreme)
    if user.ignore_me == 0 {
        if let Err(err) = state
            .db
            .push_buffered_message(
                chat_id,
                msg.id.0 as i64,
                user_id,
                &display_name,
                username,
                msg.reply_to_message().map(|r| r.id.0 as i64),
                &text,
                chat.max_buffer_messages,
                state.config.buffer_max_age_hours,
            )
            .await
        {
            tracing::warn!(error = %err, chat_id, "Failed to buffer group message");
        }
    }

    // Explicit @mention in a group triggers a one-shot /ask
    let mention_tag = format!("@{}", state.bot_username);
    let is_mentioned = !state.bot_username.is_empty()
        && text.to_lowercase().contains(&mention_tag.to_lowercase());

    if is_mentioned {
        let stripped = text
            .replace(&mention_tag, "")
            .replace(&mention_tag.to_lowercase(), "")
            .trim()
            .to_string();
        let prompt_text = if stripped.is_empty() {
            "Respond to the message I replied to or the current discussion.".to_string()
        } else {
            stripped
        };
        handle_ask(&bot, &msg, &state, &user, &chat, &prompt_text).await?;
        return Ok(());
    }

    // Continuous /chat session active in group: answer messages from key-holding members only
    // (silently skip members without keys so we don't spam the group)
    if chat.chat_active != 0 {
        if state.db.has_any_api_key(user_id).await.unwrap_or(false) {
            handle_continuous_chat_turn(&bot, &msg, &state, &user, &chat, &text).await?;
        }
        return Ok(());
    }

    // Opt-in proactive tension detector (strictly OFF unless chat enabled /watch on)
    if chat.watch_enabled != 0 {
        let since = Utc::now() - Duration::minutes(6);
        if let Ok(recent) = state.db.get_recent_messages_since(chat_id, since, 20).await {
            if let Some(signal) = evaluate_tension(
                &chat,
                &recent,
                Utc::now(),
                state.config.watch_cooldown_minutes,
            ) {
                tracing::info!(
                    chat_id,
                    score = signal.score,
                    speakers = signal.distinct_speakers,
                    "Opt-in tension heuristic triggered"
                );
                let _ = state.db.record_watch_nudge(chat_id).await;
                let keyboard = InlineKeyboardMarkup::new(vec![
                    vec![
                        InlineKeyboardButton::callback("⚖️ Mediate", "watch:mediate"),
                        InlineKeyboardButton::callback("🎭 Spot Fallacies", "watch:fallacy"),
                    ],
                    vec![
                        InlineKeyboardButton::callback("📊 Create Poll", "watch:poll"),
                        InlineKeyboardButton::callback("✖ Dismiss", "watch:dismiss"),
                    ],
                ]);
                let nudge = "🏛 <b>Spirits seem high in the Forum.</b>\n\
                             Would a registered member like Cicerone to step in?\n\
                             <i>Action uses the clicking user's personal API key.</i>";
                let _ = send_html_reply(&bot, msg.chat.id, None, nudge, Some(keyboard)).await;
            }
        }
    }

    Ok(())
}

async fn dispatch_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    cmd: Command,
) -> ResponseResult<()> {
    match cmd {
        Command::Start(_) | Command::Help => {
            send_help(bot, msg, state).await?;
        }
        Command::SetKey(args) => {
            handle_setkey(bot, msg, state, user, &args).await?;
        }
        Command::DelKey(args) => {
            handle_delkey(bot, msg, state, user, &args).await?;
        }
        Command::Status => {
            handle_status(bot, msg, state, user, chat).await?;
        }
        Command::IgnoreMe => {
            handle_ignoreme(bot, msg, state, user).await?;
        }
        Command::Forget => {
            handle_forget(bot, msg, state, chat).await?;
        }
        Command::Admin(args) => {
            handle_admin_command(bot, msg, state, &args).await?;
        }
        Command::MyId => {
            let role_badge = if state.config.is_admin(user.telegram_user_id) {
                " · <b>Admin</b>"
            } else {
                ""
            };
            let html = format!(
                "🪪 <b>Telegram IDs</b>\n\
                 • Your User ID: <code>{}</code>{role_badge}\n\
                 • This Chat ID: <code>{}</code>",
                user.telegram_user_id, chat.telegram_chat_id
            );
            send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
        }
        Command::Usage(args) => {
            handle_usage(bot, msg, state, user, &args).await?;
        }
        Command::SetModel(args) => {
            handle_setmodel(bot, msg, state, user, &args).await?;
        }
        Command::SetBudget(args) => {
            handle_setbudget(bot, msg, state, user, &args).await?;
        }
        Command::Style(args) => {
            handle_style(bot, msg, state, user, chat, &args).await?;
        }
        Command::Tone(args) => {
            handle_tone(bot, msg, state, user, chat, &args).await?;
        }
        Command::Watch(args) => {
            handle_watch(bot, msg, state, user, chat, &args).await?;
        }
        Command::Context(args) => {
            handle_context(bot, msg, state, user, chat, &args).await?;
        }
        Command::Ask(args) => {
            handle_ask(bot, msg, state, user, chat, &args).await?;
        }
        Command::Chat(args) => {
            handle_chat_command(bot, msg, state, user, chat, &args).await?;
        }
        Command::Stop => {
            handle_stop(bot, msg, state, chat).await?;
        }
        Command::Mediate(args) => {
            handle_group_analysis(bot, msg, state, user, chat, "/mediate", DIRECTIVE_MEDIATE, &args)
                .await?;
        }
        Command::Verdict(args) => {
            handle_group_analysis(bot, msg, state, user, chat, "/verdict", DIRECTIVE_VERDICT, &args)
                .await?;
        }
        Command::Recap(args) => {
            handle_group_analysis(bot, msg, state, user, chat, "/recap", DIRECTIVE_RECAP, &args)
                .await?;
        }
        Command::Debate(args) => {
            handle_group_analysis(bot, msg, state, user, chat, "/debate", DIRECTIVE_DEBATE, &args)
                .await?;
        }
        Command::Steelman(args) => {
            handle_steelman(bot, msg, state, user, chat, &args).await?;
        }
        Command::Fallacy(args) => {
            handle_group_analysis(bot, msg, state, user, chat, "/fallacy", DIRECTIVE_FALLACY, &args)
                .await?;
        }
        Command::Poll(args) => {
            handle_poll(bot, msg, state, user, chat, &args).await?;
        }
    }
    Ok(())
}

async fn send_help(bot: &Bot, msg: &Message, state: &Arc<AppState>) -> ResponseResult<()> {
    let bot_user = escape_html(&state.bot_username);
    let html = format!(
        "🏛 <b>Cicerone</b> — Philosophical Group Mediator &amp; BYOK AI Assistant\n\n\
         <b>1. Setup (Private DM only — required before invoking AI)</b>\n\
         • <code>/setkey gemini &lt;API_KEY&gt;</code> <i>(default: gemini-2.5-flash)</i>\n\
         • Also supports: <code>openai</code>, <code>anthropic</code>, <code>openrouter</code>, <code>openai_compat &lt;key&gt; &lt;url&gt;</code>\n\
         • <code>/setmodel</code> — browse live provider models &amp; tap to switch\n\
         • <code>/delkey &lt;provider|all&gt;</code> — delete stored encrypted keys\n\
         • <code>/status</code> — view your active setup &amp; chat settings\n\n\
         <b>2. Q&amp;A, Continuous Chat, Inline Mode &amp; Group Mediation</b>\n\
         • <code>/ask &lt;question&gt;</code> — one-shot answer (or <code>@{bot_user} &lt;question&gt;</code>)\n\
         • <b>Inline anywhere:</b> type <code>@{bot_user} &lt;question&gt;</code> in <i>any</i> chat &amp; pick a voice card\n\
         • <code>/chat [message]</code> — start continuous conversation until <code>/stop</code>\n\
         • <code>/stop</code> — end continuous conversation mode\n\
         • <code>/mediate [focus]</code> — resolve a group conflict fairly\n\
         • <code>/verdict [topic]</code> — deliver a reasoned ruling on a dilemma\n\
         • <code>/recap [count]</code> — catch up on recent group messages\n\
         • <code>/debate [topic]</code> — Thesis / Antithesis / Synthesis breakdown\n\
         • <code>/steelman [@user|reply]</code> — restate an argument at its strongest\n\
         • <code>/fallacy [reply]</code> — spot logical fallacies with classical wit\n\
         • <code>/poll [topic]</code> — turn a group dilemma into a native Telegram poll\n\n\
         <b>3. Personas, Watch Mode &amp; Usage</b>\n\
         • <code>/style &lt;cicero|plato|aurelius|aristotle|machiavelli|neutral|custom ...&gt;</code>\n\
         • <code>/tone &lt;subtle|balanced|theatrical&gt;</code> <i>(or inline <code>--style plato</code>)</i>\n\
         • <code>/watch &lt;on [mins]|off|status&gt;</code> — opt-in tension detector (OFF by default)\n\
         • <code>/context &lt;auto|ask|off|status&gt;</code> — ask permission before pulling group messages\n\
         • <code>/usage</code> · <code>/usage @user</code> · <code>/usage users [24h|7d|30d|all]</code>\n\
         • <code>/setbudget &lt;daily_tokens|off&gt;</code> — personal 24h token cap\n\
         • <code>/forget</code> — clear buffered history · <code>/ignoreme</code> — opt out of buffering\n\
         • <code>/myid</code> — show your Telegram user/chat ID · <code>/admin</code> — admin toolbox"
    );
    send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await
}

async fn handle_setkey(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    args: &str,
) -> ResponseResult<()> {
    if !msg.chat.is_private() {
        let _ = bot.delete_message(msg.chat.id, msg.id).await;
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "🔒 <code>/setkey</code> only works in a private DM with me. Please revoke/rotate any key posted in a group.",
            None,
        )
        .await?;
        return Ok(());
    }

    // Attempt to delete the DM message right away so the plaintext key doesn't linger in chat history
    let _ = bot.delete_message(msg.chat.id, msg.id).await;

    let parts: Vec<&str> = args.split_whitespace().collect();
    if parts.len() < 2 {
        let usage = "<b>Usage (Private DM only)</b>\n\
                     • <code>/setkey gemini &lt;YOUR_GEMINI_API_KEY&gt;</code>\n\
                     • <code>/setkey openai &lt;YOUR_OPENAI_API_KEY&gt;</code>\n\
                     • <code>/setkey anthropic &lt;YOUR_ANTHROPIC_API_KEY&gt;</code>\n\
                     • <code>/setkey openrouter &lt;YOUR_OPENROUTER_KEY&gt;</code>\n\
                     • <code>/setkey openai_compat &lt;API_KEY&gt; &lt;https://host/v1&gt;</code>";
        send_html_reply(bot, msg.chat.id, None, usage, None).await?;
        return Ok(());
    }

    let Some(provider) = Provider::parse(parts[0]) else {
        send_html_reply(
            bot,
            msg.chat.id,
            None,
            "Unknown provider. Supported: <code>gemini</code>, <code>openai</code>, <code>anthropic</code>, <code>openrouter</code>, <code>openai_compat</code>.",
            None,
        )
        .await?;
        return Ok(());
    };

    let raw_key = parts[1].trim();
    if raw_key.len() < 8 {
        send_html_reply(
            bot,
            msg.chat.id,
            None,
            "That API key looks too short. Please double-check and retry.",
            None,
        )
        .await?;
        return Ok(());
    }

    let custom_base_url = parts.get(2).copied();
    if provider == Provider::OpenAiCompat && custom_base_url.is_none() {
        send_html_reply(
            bot,
            msg.chat.id,
            None,
            "For <code>openai_compat</code>, please include a base URL:\n<code>/setkey openai_compat &lt;API_KEY&gt; &lt;https://host/v1&gt;</code>",
            None,
        )
        .await?;
        return Ok(());
    }

    let _ = bot.send_chat_action(msg.chat.id, ChatAction::Typing).await;

    // Zero-token validation ping before storing
    if let Err(err) = state
        .llm
        .validate_key(provider, raw_key, custom_base_url)
        .await
    {
        let _ = state
            .db
            .record_error_log(&NewErrorLog {
                level: "warn".to_string(),
                source: "setkey".to_string(),
                error_code: Some(err.error_code().to_string()),
                telegram_user_id: Some(user.telegram_user_id),
                telegram_chat_id: Some(msg.chat.id.0),
                command: Some("/setkey".to_string()),
                provider: Some(provider.as_str().to_string()),
                model: None,
                message: err.to_string(),
            })
            .await;
        let html = format!(
            "❌ Could not validate your <code>{}</code> key:\n<blockquote>{}</blockquote>",
            escape_html(provider.as_str()),
            escape_html(&err.to_string())
        );
        send_html_reply(bot, msg.chat.id, None, &html, None).await?;
        return Ok(());
    }

    match state
        .db
        .set_api_key(
            user.telegram_user_id,
            provider.as_str(),
            raw_key,
            custom_base_url,
            provider.default_model(),
        )
        .await
    {
        Ok(hint) => {
            let html = format!(
                "✅ <b>Encrypted and saved your {} key</b> (<code>{}</code>)\n\n\
                 • Active provider: <code>{}</code>\n\
                 • Active model: <code>{}</code>\n\n\
                 You can now invoke Cicerone in DM or any group! Run <code>/setmodel</code> to browse live models from your provider.",
                escape_html(provider.as_str()),
                escape_html(&hint),
                escape_html(provider.as_str()),
                escape_html(provider.default_model())
            );
            send_html_reply(bot, msg.chat.id, None, &html, None).await?;
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to save encrypted API key");
            send_html_reply(
                bot,
                msg.chat.id,
                None,
                "❌ Internal error saving key. Please try again.",
                None,
            )
            .await?;
        }
    }

    Ok(())
}

async fn handle_delkey(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    args: &str,
) -> ResponseResult<()> {
    if !msg.chat.is_private() {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "🔒 Please manage API keys via private DM.",
            None,
        )
        .await?;
        return Ok(());
    }

    let arg = args.trim().to_lowercase();
    if arg.is_empty() {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "Usage: <code>/delkey &lt;provider|all&gt;</code> (e.g. <code>/delkey gemini</code> or <code>/delkey all</code>)",
            None,
        )
        .await?;
        return Ok(());
    }

    let target = if arg == "all" {
        None
    } else if let Some(p) = Provider::parse(&arg) {
        Some(p.as_str())
    } else {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "Unknown provider. Use <code>gemini</code>, <code>openai</code>, <code>anthropic</code>, <code>openrouter</code>, <code>openai_compat</code>, or <code>all</code>.",
            None,
        )
        .await?;
        return Ok(());
    };

    match state.db.delete_api_key(user.telegram_user_id, target).await {
        Ok(0) => {
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "No matching stored API keys found.",
                None,
            )
            .await?
        }
        Ok(n) => {
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &format!("🗑 Permanently deleted <b>{n}</b> encrypted API key(s)."),
                None,
            )
            .await?
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to delete API key");
            send_html_reply(bot, msg.chat.id, Some(msg.id), "❌ Failed to delete key.", None)
                .await?;
        }
    }
    Ok(())
}

async fn handle_status(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
) -> ResponseResult<()> {
    let keys = state
        .db
        .list_user_api_keys(user.telegram_user_id)
        .await
        .unwrap_or_default();

    let key_lines = if keys.is_empty() {
        "  • <i>None configured (run /setkey in private DM)</i>".to_string()
    } else {
        keys.iter()
            .map(|k| {
                format!(
                    "  • <code>{}</code> (<code>{}</code>)",
                    escape_html(&k.provider),
                    escape_html(&k.key_hint)
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let persona = Persona::from_db(&chat.persona, chat.custom_persona_prompt.as_deref());
    let tone = Tone::from_db(&chat.tone);
    let budget_str = if user.daily_token_budget > 0 {
        format!("<b>{}</b> tokens / 24h", format_int(user.daily_token_budget))
    } else if state.config.default_daily_token_budget > 0 {
        format!(
            "<b>{}</b> tokens / 24h (server default)",
            format_int(state.config.default_daily_token_budget)
        )
    } else {
        "Unlimited".to_string()
    };

    let watch_str = if msg.chat.is_private() {
        "N/A (DM)".to_string()
    } else if chat.watch_enabled != 0 {
        match &chat.watch_expires_at {
            Some(exp) => format!("<b>ON</b> (until <code>{}</code>)", escape_html(exp)),
            None => "<b>ON</b>".to_string(),
        }
    } else {
        "OFF".to_string()
    };

    let chat_mode_str = if chat.chat_active != 0 {
        "<b>ON</b> (stop with <code>/stop</code>)"
    } else {
        "OFF (one-shot <code>/ask</code> mode)"
    };

    let html = format!(
        "🏛 <b>Cicerone Status</b>\n\n\
         <b>Your Credentials</b>\n\
         {key_lines}\n\
         • Active model: <code>{}</code> / <code>{}</code>\n\
         • Daily budget: {budget_str}\n\
         • Privacy opt-out (<code>/ignoreme</code>): <b>{}</b>\n\n\
         <b>This Chat</b>\n\
         • Persona: <b>{}</b>\n\
         • Tone: <code>{}</code>\n\
         • Continuous Chat (<code>/chat</code>): {chat_mode_str}\n\
         • Group Context (<code>/context</code>): <code>{}</code>\n\
         • Tension Watch (<code>/watch</code>): {watch_str}",
        escape_html(&user.active_provider),
        escape_html(&user.active_model),
        if user.ignore_me != 0 { "ON" } else { "OFF" },
        escape_html(persona.display_name()),
        escape_html(tone.as_str()),
        escape_html(&chat.context_mode)
    );
    send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await
}

/// Encodes an inline-button callback payload for `/setmodel` within Telegram's 64-byte limit.
pub fn encode_model_callback(
    owner_uid: i64,
    provider: Provider,
    model_id: &str,
) -> Option<String> {
    let payload = format!("sm:{owner_uid}:{}:{model_id}", provider.short_code());
    if payload.len() <= 64 {
        Some(payload)
    } else {
        None
    }
}

/// Decodes a `sm:<owner_uid>:<p_code>:<model_id>` callback payload.
pub fn decode_model_callback(data: &str) -> Option<(i64, Provider, String)> {
    let rest = data.strip_prefix("sm:")?;
    let mut parts = rest.splitn(3, ':');
    let owner_uid: i64 = parts.next()?.parse().ok()?;
    let provider = Provider::from_short_code(parts.next()?)?;
    let model_id = parts.next()?.trim();
    if model_id.is_empty() {
        return None;
    }
    Some((owner_uid, provider, model_id.to_string()))
}

async fn handle_setmodel(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    args: &str,
) -> ResponseResult<()> {
    if !ensure_has_key(bot, msg, state, user).await? {
        return Ok(());
    }

    let parts: Vec<&str> = args.split_whitespace().collect();

    // Browse mode:
    // - `/setmodel`
    // - `/setmodel <provider>`
    // - `/setmodel search <query>`
    // - `/setmodel <provider> search <query>`
    let browse_request: Option<(Provider, Option<String>)> = match parts.as_slice() {
        [] => {
            let p = Provider::parse(&user.active_provider).unwrap_or(Provider::Gemini);
            Some((p, None))
        }
        [single] => Provider::parse(single).map(|p| (p, None)),
        [kw, query @ ..] if kw.eq_ignore_ascii_case("search") || kw.eq_ignore_ascii_case("list") => {
            let p = Provider::parse(&user.active_provider).unwrap_or(Provider::Gemini);
            let q = query.join(" ");
            Some((p, if q.is_empty() { None } else { Some(q) }))
        }
        [prov, kw, query @ ..]
            if Provider::parse(prov).is_some()
                && (kw.eq_ignore_ascii_case("search") || kw.eq_ignore_ascii_case("list")) =>
        {
            let p = Provider::parse(prov).unwrap();
            let q = query.join(" ");
            Some((p, if q.is_empty() { None } else { Some(q) }))
        }
        _ => None,
    };

    if let Some((provider, filter)) = browse_request {
        show_live_model_picker(bot, msg, state, user, provider, filter.as_deref()).await?;
        return Ok(());
    }

    // Direct switch mode: `/setmodel <model>` or `/setmodel <provider> <model>`
    let (provider, model) = if parts.len() == 1 {
        let p = Provider::parse(&user.active_provider).unwrap_or(Provider::Gemini);
        (p, parts[0])
    } else {
        let Some(p) = Provider::parse(parts[0]) else {
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "Unknown provider. Use <code>gemini</code>, <code>openai</code>, <code>anthropic</code>, <code>openrouter</code>, or <code>openai_compat</code>.",
                None,
            )
            .await?;
            return Ok(());
        };
        (p, parts[1])
    };

    match state
        .db
        .get_decrypted_api_key(user.telegram_user_id, provider.as_str())
        .await
    {
        Ok(Some(_)) => {
            if let Err(err) = state
                .db
                .set_user_provider_model(user.telegram_user_id, provider.as_str(), model)
                .await
            {
                tracing::error!(error = %err, "Failed to update model");
                send_html_reply(bot, msg.chat.id, Some(msg.id), "❌ Failed to update model.", None)
                    .await?;
            } else {
                let html = format!(
                    "✅ Active model switched to <code>{}</code> / <code>{}</code>.",
                    escape_html(provider.as_str()),
                    escape_html(model)
                );
                send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
            }
        }
        Ok(None) => {
            let html = format!(
                "🔑 You don't have a stored API key for <code>{}</code>.\n\
                 Add one in private DM via <code>/setkey {} &lt;API_KEY&gt;</code> first.",
                escape_html(provider.as_str()),
                escape_html(provider.as_str())
            );
            send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to check provider key");
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "❌ Error checking stored key.",
                None,
            )
            .await?;
        }
    }
    Ok(())
}

async fn show_live_model_picker(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    provider: Provider,
    filter: Option<&str>,
) -> ResponseResult<()> {
    let key = match state
        .db
        .get_decrypted_api_key(user.telegram_user_id, provider.as_str())
        .await
    {
        Ok(Some(k)) => k,
        Ok(None) => {
            let html = format!(
                "🔑 You don't have an API key stored for <code>{}</code>.\n\
                 Register one in private DM via <code>/setkey {} &lt;API_KEY&gt;</code> first.",
                escape_html(provider.as_str()),
                escape_html(provider.as_str())
            );
            send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
            return Ok(());
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to decrypt key for model listing");
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "❌ Error reading stored key.",
                None,
            )
            .await?;
            return Ok(());
        }
    };

    let _ = bot.send_chat_action(msg.chat.id, ChatAction::Typing).await;

    let (models, from_live_api, fallback_note) = match state
        .llm
        .list_models(provider, &key.api_key, key.custom_base_url.as_deref())
        .await
    {
        Ok(list) if !list.is_empty() => (list, true, None),
        Ok(_) => (
            provider
                .suggested_models()
                .iter()
                .map(|&id| ModelInfo {
                    id: id.to_string(),
                    display_name: None,
                })
                .collect(),
            false,
            Some("Provider returned no chat models; showing curated defaults.".to_string()),
        ),
        Err(err) => {
            tracing::warn!(provider = provider.as_str(), error = %err, "Live model listing failed; falling back to curated defaults");
            let _ = state
                .db
                .record_error_log(&NewErrorLog {
                    level: "warn".to_string(),
                    source: "setmodel".to_string(),
                    error_code: Some(err.error_code().to_string()),
                    telegram_user_id: Some(user.telegram_user_id),
                    telegram_chat_id: Some(msg.chat.id.0),
                    command: Some("/setmodel".to_string()),
                    provider: Some(provider.as_str().to_string()),
                    model: None,
                    message: err.to_string(),
                })
                .await;
            (
                provider
                    .suggested_models()
                    .iter()
                    .map(|&id| ModelInfo {
                        id: id.to_string(),
                        display_name: None,
                    })
                    .collect(),
                false,
                Some(format!(
                    "Live API lookup failed ({}); showing curated defaults.",
                    err.error_code()
                )),
            )
        }
    };

    let filtered: Vec<ModelInfo> = match filter {
        Some(q) if !q.trim().is_empty() => {
            let needle = q.trim().to_lowercase();
            models
                .into_iter()
                .filter(|m| {
                    m.id.to_lowercase().contains(&needle)
                        || m.display_name
                            .as_deref()
                            .map(|d| d.to_lowercase().contains(&needle))
                            .unwrap_or(false)
                })
                .collect()
        }
        _ => models,
    };

    let total_found = filtered.len();
    let display_slice: &[ModelInfo] = &filtered[..total_found.min(12)];

    let source_badge = if from_live_api {
        "live from provider API"
    } else {
        "curated fallback"
    };

    let mut html = format!(
        "🤖 <b>Models for <code>{}</code></b> <i>({source_badge})</i>\n\
         Current active: <code>{}</code> / <code>{}</code>\n",
        escape_html(provider.as_str()),
        escape_html(&user.active_provider),
        escape_html(&user.active_model)
    );

    if let Some(q) = filter {
        html.push_str(&format!("Filter: <code>{}</code>\n", escape_html(q)));
    }
    if let Some(note) = &fallback_note {
        html.push_str(&format!("<i>⚠️ {}</i>\n", escape_html(note)));
    }
    html.push('\n');

    if display_slice.is_empty() {
        html.push_str("No models matched your filter. Try a broader keyword with <code>/setmodel search &lt;keyword&gt;</code>.");
        send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
        return Ok(());
    }

    for m in display_slice {
        let is_current = user.active_provider == provider.as_str() && user.active_model == m.id;
        let marker = if is_current { "✅" } else { "•" };
        match &m.display_name {
            Some(dn) if !dn.eq_ignore_ascii_case(&m.id) => {
                html.push_str(&format!(
                    "{marker} <code>{}</code> — {}\n",
                    escape_html(&m.id),
                    escape_html(dn)
                ));
            }
            _ => {
                html.push_str(&format!("{marker} <code>{}</code>\n", escape_html(&m.id)));
            }
        }
    }

    if total_found > display_slice.len() {
        html.push_str(&format!(
            "\n<i>Showing {} of {} models. Narrow with </i><code>/setmodel {} search &lt;keyword&gt;</code>",
            display_slice.len(),
            total_found,
            escape_html(provider.as_str())
        ));
    }

    html.push_str(&format!(
        "\n\nTap a button below or run <code>/setmodel {} &lt;model_id&gt;</code>.",
        escape_html(provider.as_str())
    ));

    // Build tap-to-select inline buttons (up to 8 models, 2 per row)
    let mut rows: Vec<Vec<InlineKeyboardButton>> = Vec::new();
    let mut current_row: Vec<InlineKeyboardButton> = Vec::new();
    for m in display_slice.iter().take(8) {
        if let Some(cb) = encode_model_callback(user.telegram_user_id, provider, &m.id) {
            let is_current =
                user.active_provider == provider.as_str() && user.active_model == m.id;
            let short_label = if m.id.len() > 28 {
                format!("{}…", &m.id[..27])
            } else {
                m.id.clone()
            };
            let label = if is_current {
                format!("✓ {short_label}")
            } else {
                short_label
            };
            current_row.push(InlineKeyboardButton::callback(label, cb));
            if current_row.len() == 2 {
                rows.push(std::mem::take(&mut current_row));
            }
        }
    }
    if !current_row.is_empty() {
        rows.push(current_row);
    }

    let kb = if rows.is_empty() {
        None
    } else {
        Some(InlineKeyboardMarkup::new(rows))
    };

    send_html_reply(bot, msg.chat.id, Some(msg.id), &html, kb).await
}

async fn handle_setbudget(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    args: &str,
) -> ResponseResult<()> {
    if !ensure_has_key(bot, msg, state, user).await? {
        return Ok(());
    }
    let trimmed = args.trim().to_lowercase();
    if trimmed.is_empty() {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "Usage: <code>/setbudget &lt;daily_tokens|off&gt;</code> (e.g. <code>/setbudget 100000</code>)",
            None,
        )
        .await?;
        return Ok(());
    }
    let budget: i64 = if trimmed == "off" || trimmed == "0" || trimmed == "unlimited" {
        0
    } else if let Ok(n) = trimmed.parse::<i64>() {
        n.max(0)
    } else {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "Please provide a positive integer token cap or <code>off</code>.",
            None,
        )
        .await?;
        return Ok(());
    };

    if let Err(err) = state.db.set_user_budget(user.telegram_user_id, budget).await {
        tracing::error!(error = %err, "Failed to set user budget");
        send_html_reply(bot, msg.chat.id, Some(msg.id), "❌ Failed to save budget.", None).await?;
    } else if budget == 0 {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "✅ Personal daily token budget removed (<b>unlimited</b>).",
            None,
        )
        .await?;
    } else {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            &format!(
                "✅ Personal daily token budget set to <b>{}</b> tokens per 24h.",
                format_int(budget)
            ),
            None,
        )
        .await?;
    }
    Ok(())
}

async fn handle_style(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    args: &str,
) -> ResponseResult<()> {
    if !ensure_has_key(bot, msg, state, user).await? {
        return Ok(());
    }

    let trimmed = args.trim();
    if trimmed.is_empty() {
        let current = Persona::from_db(&chat.persona, chat.custom_persona_prompt.as_deref());
        let html = format!(
            "🎭 <b>Current Persona:</b> {}\n\n\
             <b>Available styles</b>\n\
             • <code>cicero</code> — Roman orator (default)\n\
             • <code>plato</code> — Socratic dialogue &amp; allegories\n\
             • <code>aurelius</code> — Marcus Aurelius, Stoic calm\n\
             • <code>aristotle</code> — Analytical Golden Mean\n\
             • <code>machiavelli</code> — Pragmatic realpolitik\n\
             • <code>neutral</code> — Plain concise assistant\n\
             • <code>custom &lt;description&gt;</code> — e.g. <code>/style custom Grumpy Roman judge</code>\n\n\
             <i>Tip: override a single command with </i><code>--style plato</code>.",
            escape_html(current.display_name())
        );
        send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
        return Ok(());
    }

    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("").to_lowercase();
    let rest = parts.next().unwrap_or("").trim();

    if head == "custom" {
        if rest.is_empty() {
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "Usage: <code>/style custom &lt;persona description&gt;</code>",
                None,
            )
            .await?;
            return Ok(());
        }
        let bounded: String = rest.chars().take(400).collect();
        if let Err(err) = state
            .db
            .set_chat_persona(chat.telegram_chat_id, "custom", Some(&bounded))
            .await
        {
            tracing::error!(error = %err, "Failed to update custom persona");
            send_html_reply(bot, msg.chat.id, Some(msg.id), "❌ Failed to update style.", None)
                .await?;
        } else {
            let html = format!(
                "🎭 <b>Custom persona set for this chat</b>\n<blockquote>{}</blockquote>",
                escape_html(&bounded)
            );
            send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
        }
        return Ok(());
    }

    if let Some(p) = Persona::parse_builtin(&head) {
        if let Err(err) = state
            .db
            .set_chat_persona(chat.telegram_chat_id, p.key_name(), None)
            .await
        {
            tracing::error!(error = %err, "Failed to update persona");
            send_html_reply(bot, msg.chat.id, Some(msg.id), "❌ Failed to update style.", None)
                .await?;
        } else {
            let html = format!(
                "🎭 Persona updated to <b>{}</b>.",
                escape_html(p.display_name())
            );
            send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
        }
    } else {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "Unknown style. Choose: <code>cicero</code>, <code>plato</code>, <code>aurelius</code>, <code>aristotle</code>, <code>machiavelli</code>, <code>neutral</code>, or <code>custom &lt;description&gt;</code>.",
            None,
        )
        .await?;
    }
    Ok(())
}

async fn handle_tone(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    args: &str,
) -> ResponseResult<()> {
    if !ensure_has_key(bot, msg, state, user).await? {
        return Ok(());
    }

    let trimmed = args.trim();
    if trimmed.is_empty() {
        let html = format!(
            "🎚 <b>Current tone:</b> <code>{}</code>\nUsage: <code>/tone &lt;subtle|balanced|theatrical&gt;</code>",
            escape_html(&chat.tone)
        );
        send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
        return Ok(());
    }

    if let Some(t) = Tone::parse(trimmed) {
        if let Err(err) = state
            .db
            .set_chat_tone(chat.telegram_chat_id, t.as_str())
            .await
        {
            tracing::error!(error = %err, "Failed to update tone");
            send_html_reply(bot, msg.chat.id, Some(msg.id), "❌ Failed to update tone.", None)
                .await?;
        } else {
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &format!("🎚 Tone intensity set to <code>{}</code>.", escape_html(t.as_str())),
                None,
            )
            .await?;
        }
    } else {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "Invalid tone. Choose: <code>subtle</code>, <code>balanced</code>, or <code>theatrical</code>.",
            None,
        )
        .await?;
    }
    Ok(())
}

async fn handle_watch(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    args: &str,
) -> ResponseResult<()> {
    if msg.chat.is_private() {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "<code>/watch</code> is only available in group chats.",
            None,
        )
        .await?;
        return Ok(());
    }
    if !ensure_has_key(bot, msg, state, user).await? {
        return Ok(());
    }

    let parts: Vec<&str> = args.split_whitespace().collect();
    let sub = parts.first().copied().unwrap_or("status").to_lowercase();

    match sub.as_str() {
        "on" => {
            let mins: i64 = parts
                .get(1)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(60)
                .clamp(5, 720);
            let expires = Utc::now() + Duration::minutes(mins);
            if let Err(err) = state
                .db
                .set_chat_watch(
                    chat.telegram_chat_id,
                    true,
                    Some(user.telegram_user_id),
                    Some(expires),
                )
                .await
            {
                tracing::error!(error = %err, "Failed to enable watch mode");
                send_html_reply(
                    bot,
                    msg.chat.id,
                    Some(msg.id),
                    "❌ Failed to enable watch mode.",
                    None,
                )
                .await?;
            } else {
                let html = format!(
                    "👁 <b>Tension watch enabled for {mins} minutes</b> <i>(zero-token local heuristic)</i>.\n\
                     If a heated exchange is detected, Cicerone will offer an opt-in button.\n\
                     Turn off anytime with <code>/watch off</code>."
                );
                send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
            }
        }
        "off" => {
            let _ = state
                .db
                .set_chat_watch(chat.telegram_chat_id, false, None, None)
                .await;
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "👁 Tension watch <b>disabled</b>. Cicerone will stay silent unless summoned.",
                None,
            )
            .await?;
        }
        _ => {
            let status = if chat.watch_enabled != 0 {
                match &chat.watch_expires_at {
                    Some(exp) => format!("<b>ON</b> (expires <code>{}</code>)", escape_html(exp)),
                    None => "<b>ON</b>".to_string(),
                }
            } else {
                "<b>OFF</b> (default)".to_string()
            };
            let html = format!(
                "👁 <b>Tension watch status:</b> {status}\n\
                 Usage: <code>/watch on [minutes]</code> · <code>/watch off</code>"
            );
            send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
        }
    }
    Ok(())
}

async fn handle_context(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    args: &str,
) -> ResponseResult<()> {
    if !ensure_has_key(bot, msg, state, user).await? {
        return Ok(());
    }

    let arg = args.trim().to_lowercase();
    if arg.is_empty() || arg == "status" {
        let html = format!(
            "🔐 <b>Group Context Mode:</b> <code>{}</code>\n\n\
             <b>Available modes</b>\n\
             • <code>auto</code> — Automatically include recent group messages (and ask permission if even deeper history is needed)\n\
             • <code>ask</code> — Start minimal and ask your permission with inline buttons whenever group messages look relevant (also lets DM ask to read groups you belong to!)\n\
             • <code>off</code> — Never include or request group context on <code>/ask</code> &amp; <code>/chat</code>\n\n\
             Usage: <code>/context ask</code> · <code>/context auto</code> · <code>/context off</code>",
            escape_html(&chat.context_mode)
        );
        send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
        return Ok(());
    }

    let mode = match arg.as_str() {
        "auto" | "on" | "default" => "auto",
        "ask" | "prompt" | "permission" | "consent" => "ask",
        "off" | "none" | "disable" => "off",
        _ => {
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "Invalid context mode. Choose: <code>auto</code>, <code>ask</code>, or <code>off</code>.",
                None,
            )
            .await?;
            return Ok(());
        }
    };

    if let Err(err) = state
        .db
        .set_chat_context_mode(chat.telegram_chat_id, mode)
        .await
    {
        tracing::error!(error = %err, "Failed to update context mode");
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "❌ Failed to update context mode.",
            None,
        )
        .await?;
        return Ok(());
    }

    let desc = match mode {
        "ask" => {
            if msg.chat.is_private() {
                "Cicerone will ask your permission via inline buttons before reading messages from any group you participate in."
            } else {
                "Cicerone will start minimal on <code>/ask</code> and <code>/chat</code>, and ask your permission with inline buttons whenever group messages look relevant."
            }
        }
        "off" => "Cicerone will not attach or request group context on <code>/ask</code> and <code>/chat</code>.",
        _ => "Cicerone will include recent group messages automatically (and still ask permission if deeper history is needed).",
    };

    send_html_reply(
        bot,
        msg.chat.id,
        Some(msg.id),
        &format!("🔐 Group context mode set to <code>{mode}</code>.\n{desc}"),
        None,
    )
    .await
}

async fn handle_chat_command(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    args: &str,
) -> ResponseResult<()> {
    let trimmed = args.trim();
    let lower = trimmed.to_lowercase();

    if lower == "off" || lower == "stop" {
        return handle_stop(bot, msg, state, chat).await;
    }

    if lower == "status" {
        let status = if chat.chat_active != 0 {
            "<b>ON</b> — Cicerone is actively conversing here. Run <code>/stop</code> to end."
        } else {
            "<b>OFF</b> — Use <code>/ask &lt;question&gt;</code> for one-shot answers or <code>/chat</code> to start conversing."
        };
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            &format!("💬 <b>Continuous Chat:</b> {status}"),
            None,
        )
        .await?;
        return Ok(());
    }

    if !ensure_has_key(bot, msg, state, user).await? {
        return Ok(());
    }

    if let Err(err) = state
        .db
        .set_chat_active(chat.telegram_chat_id, true, Some(user.telegram_user_id))
        .await
    {
        tracing::error!(error = %err, "Failed to activate continuous chat mode");
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "❌ Failed to start continuous chat mode.",
            None,
        )
        .await?;
        return Ok(());
    }

    let initial_message = if lower == "on" {
        ""
    } else if let Some(rest) = trimmed.strip_prefix("on ") {
        rest.trim()
    } else {
        trimmed
    };

    let stop_kb = InlineKeyboardMarkup::new(vec![vec![InlineKeyboardButton::callback(
        "🛑 Stop Chat",
        "chat:stop",
    )]]);

    let scope_note = if msg.chat.is_private() {
        "I'll keep replying to your messages with conversational memory until you run <code>/stop</code>."
    } else {
        "I'll keep replying to messages from key-holding group members until someone runs <code>/stop</code>."
    };

    send_html_reply(
        bot,
        msg.chat.id,
        Some(msg.id),
        &format!("💬 <b>Continuous chat started.</b>\n{scope_note}"),
        Some(stop_kb),
    )
    .await?;

    if !initial_message.is_empty() {
        let _ = state
            .db
            .push_buffered_message(
                chat.telegram_chat_id,
                msg.id.0 as i64,
                user.telegram_user_id,
                &user.display_name,
                user.username.as_deref(),
                msg.reply_to_message().map(|r| r.id.0 as i64),
                initial_message,
                if msg.chat.is_private() {
                    40
                } else {
                    chat.max_buffer_messages
                },
                state.config.buffer_max_age_hours,
            )
            .await;

        let mut updated_chat = chat.clone();
        updated_chat.chat_active = 1;
        handle_continuous_chat_turn(bot, msg, state, user, &updated_chat, initial_message).await?;
    }

    Ok(())
}

async fn handle_stop(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    chat: &ChatRecord,
) -> ResponseResult<()> {
    let was_active = chat.chat_active != 0;
    if let Err(err) = state
        .db
        .set_chat_active(chat.telegram_chat_id, false, None)
        .await
    {
        tracing::error!(error = %err, "Failed to stop continuous chat mode");
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "❌ Failed to stop continuous chat mode.",
            None,
        )
        .await?;
        return Ok(());
    }

    let html = if was_active {
        "🛑 <b>Continuous chat stopped.</b>\nBack in quiet mode — use <code>/ask &lt;question&gt;</code> for one-shot answers or <code>/chat</code> anytime."
    } else {
        "Continuous chat is already <b>OFF</b>."
    };
    send_html_reply(bot, msg.chat.id, Some(msg.id), html, None).await
}

async fn handle_forget(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    chat: &ChatRecord,
) -> ResponseResult<()> {
    match state.db.purge_chat_messages(chat.telegram_chat_id).await {
        Ok(n) => {
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                &format!("🧹 Cleared <b>{n}</b> buffered message(s) for this chat."),
                None,
            )
            .await?
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to purge chat messages");
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "❌ Failed to clear buffered messages.",
                None,
            )
            .await?;
        }
    }
    Ok(())
}

async fn handle_ignoreme(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
) -> ResponseResult<()> {
    match state.db.toggle_ignore_me(user.telegram_user_id).await {
        Ok(true) => {
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "🙈 <b>Privacy opt-out ENABLED.</b>\nYour future group messages will not be buffered, and your previously buffered messages have been purged.",
                None,
            )
            .await?
        }
        Ok(false) => {
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "👁 <b>Privacy opt-out DISABLED.</b>\nYour group messages can be included in Cicerone's rolling context buffer again.",
                None,
            )
            .await?
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to toggle ignoreme");
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "❌ Failed to update privacy preference.",
                None,
            )
            .await?;
        }
    }
    Ok(())
}

/// Handles:
/// - `/usage` -> caller's own consumption
/// - `/usage` (replying to another user's message) -> that user's consumption
/// - `/usage @username` or `/usage <telegram_user_id>` -> that user's consumption
/// - `/usage users [24h|7d|30d|all] [global]` -> ranked consumption by user
async fn handle_usage(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    caller: &UserRecord,
    args: &str,
) -> ResponseResult<()> {
    let trimmed = args.trim();
    let current_group = if msg.chat.is_private() {
        None
    } else {
        Some(msg.chat.id.0)
    };

    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    if let Some(first) = tokens.first() {
        let lower = first.to_lowercase();
        if lower == "users" || lower == "leaderboard" || lower == "all" {
            if !ensure_has_key(bot, msg, state, caller).await? {
                return Ok(());
            }
            let mut range = "30d";
            let mut global = msg.chat.is_private();
            for &tok in tokens.iter().skip(1) {
                match tok.to_lowercase().as_str() {
                    "24h" | "1d" | "day" => range = "24h",
                    "7d" | "week" => range = "7d",
                    "30d" | "month" => range = "30d",
                    "all" | "alltime" => range = "all",
                    "global" | "all-chats" => global = true,
                    _ => {}
                }
            }
            let scope_chat = if global { None } else { current_group };
            let rows = state
                .db
                .get_users_usage_leaderboard(scope_chat, range, 20)
                .await
                .unwrap_or_default();

            if rows.is_empty() {
                send_html_reply(
                    bot,
                    msg.chat.id,
                    Some(msg.id),
                    "📊 No token usage recorded for that scope/range yet.",
                    None,
                )
                .await?;
                return Ok(());
            }

            let scope_label = if scope_chat.is_some() {
                "this group"
            } else {
                "all chats"
            };
            let mut html = format!(
                "📊 <b>Token Consumption by User</b> <i>({scope_label}, range: {range})</i>\n\n"
            );
            for (idx, r) in rows.iter().enumerate() {
                let handle = match &r.username {
                    Some(u) if !u.is_empty() => {
                        format!("<b>{}</b> (@{})", escape_html(&r.display_name), escape_html(u))
                    }
                    _ => format!(
                        "<b>{}</b> [<code>{}</code>]",
                        escape_html(&r.display_name),
                        r.telegram_user_id
                    ),
                };
                html.push_str(&format!(
                    "{}. {handle}\n   <code>{}</code> tokens ({} in / {} out) · {} reqs · <code>~${:.4}</code>\n",
                    idx + 1,
                    format_int(r.total_tokens),
                    format_int(r.prompt_tokens),
                    format_int(r.completion_tokens),
                    r.requests,
                    r.estimated_cost_usd
                ));
            }
            if let Some(url) = &state.config.dashboard_public_url {
                html.push_str(&format!(
                    "\n📈 <a href=\"{}\">Open Token Dashboard</a>",
                    crate::format::escape_html_attr(url)
                ));
            }
            send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
            return Ok(());
        }
    }

    let target_user_id: Option<i64> = if !trimmed.is_empty() {
        let query = tokens[0];
        if let Ok(uid) = query.parse::<i64>() {
            Some(uid)
        } else {
            match state.db.find_user_by_username(query).await {
                Ok(Some(u)) => Some(u.telegram_user_id),
                Ok(None) => {
                    if !ensure_has_key(bot, msg, state, caller).await? {
                        return Ok(());
                    }
                    let html = format!(
                        "No user matching <code>{}</code> has been seen by Cicerone yet.\n\
                         <i>Tip: reply to one of their messages with <code>/usage</code>, or run <code>/usage users</code>.</i>",
                        escape_html(query)
                    );
                    send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
                    return Ok(());
                }
                Err(err) => {
                    tracing::error!(error = %err, "Username lookup failed");
                    send_html_reply(
                        bot,
                        msg.chat.id,
                        Some(msg.id),
                        "❌ Failed to look up user.",
                        None,
                    )
                    .await?;
                    return Ok(());
                }
            }
        }
    } else if let Some(replied_user) = msg.reply_to_message().and_then(|r| r.from.as_ref()) {
        if !replied_user.is_bot {
            Some(replied_user.id.0 as i64)
        } else {
            None
        }
    } else {
        None
    };

    let queried_uid = target_user_id.unwrap_or(caller.telegram_user_id);

    if queried_uid != caller.telegram_user_id && !ensure_has_key(bot, msg, state, caller).await? {
        return Ok(());
    }

    match state
        .db
        .get_user_usage_report(queried_uid, current_group)
        .await
    {
        Ok(Some(report)) => {
            let html =
                format_user_usage_report_html(&report, state.config.dashboard_public_url.as_deref());
            send_html_reply(bot, msg.chat.id, Some(msg.id), &html, None).await?;
        }
        Ok(None) => {
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "No usage data found for that user yet.",
                None,
            )
            .await?;
        }
        Err(err) => {
            tracing::error!(error = %err, "Failed to query usage report");
            send_html_reply(
                bot,
                msg.chat.id,
                Some(msg.id),
                "❌ Failed to fetch usage stats.",
                None,
            )
            .await?;
        }
    }

    Ok(())
}

fn format_user_usage_report_html(report: &UserUsageReport, dashboard_url: Option<&str>) -> String {
    let who = match &report.username {
        Some(u) if !u.is_empty() => format!(
            "<b>{}</b> (@{})",
            escape_html(&report.display_name),
            escape_html(u)
        ),
        _ => format!(
            "<b>{}</b> [<code>{}</code>]",
            escape_html(&report.display_name),
            report.telegram_user_id
        ),
    };

    let mut out = format!(
        "📊 <b>Token Usage</b> — {who}\n\n\
         • <b>Last 24h:</b> <code>{}</code> ({} in / {} out) · {} reqs · <code>~${:.4}</code>\n\
         • <b>Last 7d:</b>  <code>{}</code> ({} reqs · <code>~${:.4}</code>)\n\
         • <b>Last 30d:</b> <code>{}</code> ({} reqs · <code>~${:.4}</code>)\n\
         • <b>All-time:</b> <code>{}</code> ({} in / {} out) · {} reqs · <code>~${:.4}</code>\n",
        format_int(report.last_24h.total_tokens),
        format_int(report.last_24h.prompt_tokens),
        format_int(report.last_24h.completion_tokens),
        report.last_24h.requests,
        report.last_24h.estimated_cost_usd,
        format_int(report.last_7d.total_tokens),
        report.last_7d.requests,
        report.last_7d.estimated_cost_usd,
        format_int(report.last_30d.total_tokens),
        report.last_30d.requests,
        report.last_30d.estimated_cost_usd,
        format_int(report.all_time.total_tokens),
        format_int(report.all_time.prompt_tokens),
        format_int(report.all_time.completion_tokens),
        report.all_time.requests,
        report.all_time.estimated_cost_usd,
    );

    if let Some(chat_bucket) = &report.current_chat {
        out.push_str(&format!(
            "• <b>This group:</b> <code>{}</code> ({} reqs · <code>~${:.4}</code>)\n",
            format_int(chat_bucket.total_tokens),
            chat_bucket.requests,
            chat_bucket.estimated_cost_usd
        ));
    }

    if !report.by_model.is_empty() {
        out.push_str("\n<b>By Provider / Model</b>\n");
        for m in &report.by_model {
            let prov = m.sublabel.as_deref().unwrap_or("");
            out.push_str(&format!(
                "  • <code>{}/{}</code>: <code>{}</code> tokens ({} reqs · <code>~${:.4}</code>)\n",
                escape_html(prov),
                escape_html(&m.label),
                format_int(m.total_tokens),
                m.requests,
                m.estimated_cost_usd
            ));
        }
    }

    if !report.by_command.is_empty() {
        out.push_str("\n<b>By Command</b>\n");
        for c in &report.by_command {
            out.push_str(&format!(
                "  • <code>{}</code>: <code>{}</code> tokens ({} reqs)\n",
                escape_html(&c.label),
                format_int(c.total_tokens),
                c.requests
            ));
        }
    }

    if let Some(url) = dashboard_url {
        out.push_str(&format!(
            "\n📈 <a href=\"{}\">Open Token Dashboard</a>",
            crate::format::escape_html_attr(url)
        ));
    }

    out
}

/// Strictly one-shot Q&A (`/ask <question>` or `@mention`).
/// Respects `chat.context_mode` (`auto`, `ask`, `off`) and supports permission-based context expansion.
async fn handle_ask(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    raw_args: &str,
) -> ResponseResult<()> {
    let overrides = parse_inline_overrides(raw_args);
    if overrides.cleaned_text.trim().is_empty() {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "Usage: <code>/ask [--style plato] &lt;your question&gt;</code>",
            None,
        )
        .await?;
        return Ok(());
    }

    let (persona, tone) = resolve_style(chat, overrides.persona, overrides.tone);
    let is_private = msg.chat.is_private();
    let ctx_mode = chat.context_mode.as_str();

    let mut dm_groups: Vec<UserGroupSummary> = Vec::new();
    let mut group_total_buffered: i64 = 0;

    let (base_directive, addendum, prompt_content) = if is_private {
        let reply_snippet = msg
            .reply_to_message()
            .and_then(|r| r.text().or_else(|| r.caption()))
            .map(|t| format!("QUOTED MESSAGE:\n\"{t}\"\n\n"))
            .unwrap_or_default();

        let addendum = if ctx_mode == "ask" {
            dm_groups = state
                .db
                .list_user_known_groups(user.telegram_user_id, state.config.buffer_max_age_hours)
                .await
                .unwrap_or_default();
            dm_cross_group_permission_directive(&dm_groups)
        } else {
            String::new()
        };

        (
            DIRECTIVE_ASK_DM,
            addendum,
            format!("{reply_snippet}{}", overrides.cleaned_text),
        )
    } else {
        let reply_snippet = msg
            .reply_to_message()
            .and_then(|r| r.text().or_else(|| r.caption()))
            .map(|t| format!("\nReplied-to message: \"{t}\"\n"))
            .unwrap_or_default();

        group_total_buffered = state
            .db
            .count_buffered_messages(chat.telegram_chat_id, state.config.buffer_max_age_hours)
            .await
            .unwrap_or(0);

        match ctx_mode {
            "off" => (
                DIRECTIVE_ASK_GROUP,
                String::new(),
                format!(
                    "{reply_snippet}SINGLE QUESTION (from {}):\n{}",
                    user.display_name, overrides.cleaned_text
                ),
            ),
            "ask" => {
                // Start with zero group transcript; let LLM request permission if relevant
                let addendum = if group_total_buffered > 0 {
                    group_context_permission_directive(0, group_total_buffered)
                } else {
                    String::new()
                };
                (
                    DIRECTIVE_ASK_GROUP,
                    addendum,
                    format!(
                        "{reply_snippet}SINGLE QUESTION (from {}):\n{}",
                        user.display_name, overrides.cleaned_text
                    ),
                )
            }
            _ => {
                // `auto`: include last 30 msgs, and offer permission prompt if deeper buffer exists
                let recent = state
                    .db
                    .get_recent_messages(
                        chat.telegram_chat_id,
                        30,
                        state.config.buffer_max_age_hours,
                    )
                    .await
                    .unwrap_or_default();
                let addendum = if group_total_buffered > recent.len() as i64 {
                    group_context_permission_directive(recent.len(), group_total_buffered)
                } else {
                    String::new()
                };
                let transcript = format_transcript(&recent);
                let prompt = format!(
                    "RECENT GROUP TRANSCRIPT:\n{transcript}\n{reply_snippet}\nSINGLE QUESTION (from {}):\n{}",
                    user.display_name, overrides.cleaned_text
                );
                (DIRECTIVE_ASK_GROUP, addendum, prompt)
            }
        }
    };

    let full_directive = format!("{base_directive}{addendum}");
    let req = LlmRequest {
        system_prompt: build_system_prompt(&persona, tone, &full_directive),
        messages: vec![ChatTurn {
            role: Role::User,
            content: prompt_content,
        }],
        temperature: 0.7,
        max_output_tokens: 1500,
        json_mode: false,
    };

    if let Some((_visible, maybe_ctx_req)) = execute_llm_streaming(
        bot,
        msg.chat.id,
        Some(msg.id),
        is_private,
        state,
        user,
        "/ask",
        persona.key_name(),
        req,
        true,
    )
    .await?
    {
        if let Some(ctx_req) = maybe_ctx_req {
            maybe_prompt_for_context(
                bot,
                msg,
                state,
                user,
                chat,
                is_private,
                &dm_groups,
                group_total_buffered,
                "/ask",
                base_directive,
                persona,
                tone,
                &overrides.cleaned_text,
                ctx_req,
            )
            .await?;
        }
    }

    Ok(())
}

/// Multi-turn conversational turn while `/chat` mode is active (until `/stop`).
async fn handle_continuous_chat_turn(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    raw_text: &str,
) -> ResponseResult<()> {
    let overrides = parse_inline_overrides(raw_text);
    let user_text = if overrides.cleaned_text.trim().is_empty() {
        raw_text.trim().to_string()
    } else {
        overrides.cleaned_text
    };

    let (persona, tone) = resolve_style(chat, overrides.persona, overrides.tone);
    let is_private = msg.chat.is_private();
    let ctx_mode = chat.context_mode.as_str();

    let mut dm_groups: Vec<UserGroupSummary> = Vec::new();
    let mut group_total_buffered: i64 = 0;

    let (addendum, turns) = if is_private {
        let recent = state
            .db
            .get_recent_messages(chat.telegram_chat_id, 20, state.config.buffer_max_age_hours)
            .await
            .unwrap_or_default();
        let mut turns: Vec<ChatTurn> = recent
            .into_iter()
            .map(|m| ChatTurn {
                role: if m.telegram_user_id == state.bot_id.0 as i64 {
                    Role::Assistant
                } else {
                    Role::User
                },
                content: m.content,
            })
            .collect();
        if turns
            .last()
            .map(|t| t.role != Role::User || t.content != user_text)
            .unwrap_or(true)
        {
            turns.push(ChatTurn {
                role: Role::User,
                content: user_text.clone(),
            });
        }
        let addendum = if ctx_mode == "ask" {
            dm_groups = state
                .db
                .list_user_known_groups(user.telegram_user_id, state.config.buffer_max_age_hours)
                .await
                .unwrap_or_default();
            dm_cross_group_permission_directive(&dm_groups)
        } else {
            String::new()
        };
        (addendum, turns)
    } else {
        group_total_buffered = state
            .db
            .count_buffered_messages(chat.telegram_chat_id, state.config.buffer_max_age_hours)
            .await
            .unwrap_or(0);

        match ctx_mode {
            "off" => (
                String::new(),
                vec![ChatTurn {
                    role: Role::User,
                    content: format!("LATEST MESSAGE (from {}):\n{user_text}", user.display_name),
                }],
            ),
            "ask" => {
                // Minimal window (last 6 messages) so ongoing chat feels smooth without dumping full group history
                let recent = state
                    .db
                    .get_recent_messages(
                        chat.telegram_chat_id,
                        6,
                        state.config.buffer_max_age_hours,
                    )
                    .await
                    .unwrap_or_default();
                let addendum = if group_total_buffered > recent.len() as i64 {
                    group_context_permission_directive(recent.len(), group_total_buffered)
                } else {
                    String::new()
                };
                let transcript = format_transcript(&recent);
                (
                    addendum,
                    vec![ChatTurn {
                        role: Role::User,
                        content: format!(
                            "RECENT TURNS:\n{transcript}\n\nLATEST MESSAGE (from {}):\n{user_text}",
                            user.display_name
                        ),
                    }],
                )
            }
            _ => {
                let recent = state
                    .db
                    .get_recent_messages(
                        chat.telegram_chat_id,
                        30,
                        state.config.buffer_max_age_hours,
                    )
                    .await
                    .unwrap_or_default();
                let addendum = if group_total_buffered > recent.len() as i64 {
                    group_context_permission_directive(recent.len(), group_total_buffered)
                } else {
                    String::new()
                };
                let transcript = format_transcript(&recent);
                (
                    addendum,
                    vec![ChatTurn {
                        role: Role::User,
                        content: format!(
                            "RECENT CONVERSATION TRANSCRIPT:\n{transcript}\n\nLATEST MESSAGE (from {}):\n{user_text}",
                            user.display_name
                        ),
                    }],
                )
            }
        }
    };

    let full_directive = format!("{DIRECTIVE_CHAT_CONTINUOUS}{addendum}");
    let req = LlmRequest {
        system_prompt: build_system_prompt(&persona, tone, &full_directive),
        messages: turns,
        temperature: 0.7,
        max_output_tokens: 1500,
        json_mode: false,
    };

    if let Some((visible, maybe_ctx_req)) = execute_llm_streaming(
        bot,
        msg.chat.id,
        Some(msg.id),
        is_private,
        state,
        user,
        "/chat",
        persona.key_name(),
        req,
        true,
    )
    .await?
    {
        if !visible.is_empty() {
            let _ = state
                .db
                .push_buffered_message(
                    chat.telegram_chat_id,
                    0,
                    state.bot_id.0 as i64,
                    "Cicerone",
                    Some(&state.bot_username),
                    Some(msg.id.0 as i64),
                    &visible,
                    if is_private {
                        40
                    } else {
                        chat.max_buffer_messages
                    },
                    state.config.buffer_max_age_hours,
                )
                .await;
        }
        if let Some(ctx_req) = maybe_ctx_req {
            maybe_prompt_for_context(
                bot,
                msg,
                state,
                user,
                chat,
                is_private,
                &dm_groups,
                group_total_buffered,
                "/chat",
                DIRECTIVE_CHAT_CONTINUOUS,
                persona,
                tone,
                &user_text,
                ctx_req,
            )
            .await?;
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn maybe_prompt_for_context(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    is_private: bool,
    dm_groups: &[UserGroupSummary],
    group_total_buffered: i64,
    command: &str,
    base_directive: &str,
    persona: Persona,
    tone: Tone,
    user_question: &str,
    ctx_req: crate::prompts::ContextPermissionRequest,
) -> ResponseResult<()> {
    let resolved: Option<(i64, String, i64)> = if is_private {
        // Strictly allow only groups returned by `list_user_known_groups`
        ctx_req.target_chat_id.and_then(|target| {
            dm_groups
                .iter()
                .find(|g| g.telegram_chat_id == target)
                .map(|g| (g.telegram_chat_id, g.title.clone(), g.buffered_count))
        })
    } else if group_total_buffered > 0 {
        let title = chat
            .title
            .clone()
            .unwrap_or_else(|| "this group".to_string());
        Some((chat.telegram_chat_id, title, group_total_buffered))
    } else {
        None
    };

    let Some((source_chat_id, source_chat_title, available_count)) = resolved else {
        return Ok(());
    };

    let pending = PendingContextRequest {
        owner_uid: user.telegram_user_id,
        reply_chat_id: chat.telegram_chat_id,
        reply_to_msg_id: Some(msg.id),
        source_chat_id,
        source_chat_title,
        requested_count: ctx_req.requested_count.min(available_count).max(1),
        available_count,
        command: command.to_string(),
        directive: base_directive.to_string(),
        persona,
        tone,
        user_question: user_question.to_string(),
        reason: ctx_req.reason,
        created_at: Instant::now(),
    };

    send_context_permission_prompt(bot, state, pending).await
}

#[allow(clippy::too_many_arguments)]
pub async fn handle_group_analysis(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    command_name: &str,
    directive: &str,
    raw_args: &str,
) -> ResponseResult<()> {
    let overrides = parse_inline_overrides(raw_args);
    let (persona, tone) = resolve_style(chat, overrides.persona, overrides.tone);

    let mut limit: i64 = 50;
    let mut focus = overrides.cleaned_text.trim().to_string();
    if let Some(first) = focus.split_whitespace().next() {
        if let Ok(n) = first.parse::<i64>() {
            limit = n.clamp(5, state.config.buffer_max_messages);
            focus = focus[first.len()..].trim().to_string();
        }
    }

    let recent = state
        .db
        .get_recent_messages(chat.telegram_chat_id, limit, state.config.buffer_max_age_hours)
        .await
        .unwrap_or_default();

    let reply_excerpt = msg
        .reply_to_message()
        .and_then(|r| r.text().or_else(|| r.caption()))
        .map(|t| {
            let author = msg
                .reply_to_message()
                .and_then(|r| r.from.as_ref())
                .map(format_user_display)
                .unwrap_or_else(|| "Unknown".to_string());
            format!("\nHIGHLIGHTED MESSAGE (from {author}):\n\"{t}\"\n")
        })
        .unwrap_or_default();

    if recent.is_empty() && focus.is_empty() && reply_excerpt.is_empty() {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "No recent messages are buffered yet for this chat. Make sure <b>Group Privacy Mode</b> is turned OFF in <code>@BotFather</code>, or provide a topic directly.",
            None,
        )
        .await?;
        return Ok(());
    }

    let transcript = format_transcript(&recent);
    let focus_block = if focus.is_empty() {
        String::new()
    } else {
        format!("\nSPECIFIC FOCUS / TOPIC:\n{focus}\n")
    };

    let user_prompt = format!(
        "RECENT GROUP TRANSCRIPT ({} messages):\n{transcript}{reply_excerpt}{focus_block}\nPlease fulfill the {command_name} request now.",
        recent.len()
    );

    let req = LlmRequest {
        system_prompt: build_system_prompt(&persona, tone, directive),
        messages: vec![ChatTurn {
            role: Role::User,
            content: user_prompt,
        }],
        temperature: 0.65,
        max_output_tokens: 1800,
        json_mode: false,
    };

    let _ = execute_llm_streaming(
        bot,
        msg.chat.id,
        Some(msg.id),
        msg.chat.is_private(),
        state,
        user,
        command_name,
        persona.key_name(),
        req,
        false,
    )
    .await?;

    Ok(())
}

async fn handle_steelman(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    raw_args: &str,
) -> ResponseResult<()> {
    let overrides = parse_inline_overrides(raw_args);
    let (persona, tone) = resolve_style(chat, overrides.persona, overrides.tone);

    let recent = state
        .db
        .get_recent_messages(chat.telegram_chat_id, 50, state.config.buffer_max_age_hours)
        .await
        .unwrap_or_default();

    let replied_block = msg.reply_to_message().and_then(|r| {
        let text = r.text().or_else(|| r.caption())?;
        let author = r
            .from
            .as_ref()
            .map(format_user_display)
            .unwrap_or_else(|| "Unknown".to_string());
        Some(format!("TARGET MESSAGE (from {author}):\n\"{text}\""))
    });

    let target = overrides.cleaned_text.trim();
    if replied_block.is_none() && target.is_empty() {
        send_html_reply(
            bot,
            msg.chat.id,
            Some(msg.id),
            "Usage: reply to someone's message with <code>/steelman</code>, or run <code>/steelman @username</code>.",
            None,
        )
        .await?;
        return Ok(());
    }

    let transcript = format_transcript(&recent);
    let target_desc = match (replied_block, target.is_empty()) {
        (Some(rb), true) => rb,
        (Some(rb), false) => format!("{rb}\nAdditional focus: {target}"),
        (None, false) => format!("TARGET PARTICIPANT / POSITION: {target}"),
        (None, true) => unreachable!(),
    };

    let req = LlmRequest {
        system_prompt: build_system_prompt(&persona, tone, DIRECTIVE_STEELMAN),
        messages: vec![ChatTurn {
            role: Role::User,
            content: format!("RECENT GROUP TRANSCRIPT:\n{transcript}\n\n{target_desc}"),
        }],
        temperature: 0.6,
        max_output_tokens: 1200,
        json_mode: false,
    };

    let _ = execute_llm_streaming(
        bot,
        msg.chat.id,
        Some(msg.id),
        msg.chat.is_private(),
        state,
        user,
        "/steelman",
        persona.key_name(),
        req,
        false,
    )
    .await?;

    Ok(())
}

pub async fn handle_poll(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    raw_args: &str,
) -> ResponseResult<()> {
    let overrides = parse_inline_overrides(raw_args);
    let (persona, tone) = resolve_style(chat, overrides.persona, overrides.tone);
    execute_poll_action(
        bot,
        msg.chat.id,
        Some(msg.id),
        state,
        user,
        chat,
        &persona,
        tone,
        &overrides.cleaned_text,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_poll_action(
    bot: &Bot,
    chat_id: ChatId,
    reply_to: Option<MessageId>,
    state: &Arc<AppState>,
    user: &UserRecord,
    chat: &ChatRecord,
    persona: &Persona,
    tone: Tone,
    topic: &str,
) -> ResponseResult<()> {
    let recent = state
        .db
        .get_recent_messages(chat.telegram_chat_id, 50, state.config.buffer_max_age_hours)
        .await
        .unwrap_or_default();

    if recent.is_empty() && topic.trim().is_empty() {
        send_html_reply(
            bot,
            chat_id,
            reply_to,
            "No recent discussion buffered yet. Provide a topic like <code>/poll Where should we eat?</code>.",
            None,
        )
        .await?;
        return Ok(());
    }

    let transcript = format_transcript(&recent);
    let topic_hint = if topic.trim().is_empty() {
        String::new()
    } else {
        format!("\nTOPIC REQUESTED:\n{}\n", topic.trim())
    };

    let req = LlmRequest {
        system_prompt: build_system_prompt(persona, tone, DIRECTIVE_POLL),
        messages: vec![ChatTurn {
            role: Role::User,
            content: format!("RECENT GROUP TRANSCRIPT:\n{transcript}{topic_hint}"),
        }],
        temperature: 0.4,
        max_output_tokens: 600,
        json_mode: true,
    };

    if let Some(raw_json) = execute_llm_for_user(
        bot,
        chat_id,
        reply_to,
        state,
        user,
        "/poll",
        persona.key_name(),
        req,
    )
    .await?
    {
        match PollSpec::parse_from_llm(&raw_json) {
            Ok(spec) => {
                let mut poll_req = bot.send_poll(chat_id, spec.question, spec.options);
                poll_req = poll_req.is_anonymous(false);
                if spec.allows_multiple {
                    poll_req = poll_req.allows_multiple_answers(true);
                }
                if let Err(err) = poll_req.await {
                    tracing::error!(error = %err, "Failed to post Telegram poll");
                    let _ = state
                        .db
                        .record_error_log(&NewErrorLog {
                            level: "error".to_string(),
                            source: "telegram".to_string(),
                            error_code: Some("send_poll_failed".to_string()),
                            telegram_user_id: Some(user.telegram_user_id),
                            telegram_chat_id: Some(chat_id.0),
                            command: Some("/poll".to_string()),
                            provider: None,
                            model: None,
                            message: err.to_string(),
                        })
                        .await;
                    send_html_reply(bot, chat_id, reply_to, "❌ Failed to send Telegram poll.", None)
                        .await?;
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, "Failed to parse poll JSON from LLM");
                let _ = state
                    .db
                    .record_error_log(&NewErrorLog {
                        level: "warn".to_string(),
                        source: "poll".to_string(),
                        error_code: Some("poll_json_invalid".to_string()),
                        telegram_user_id: Some(user.telegram_user_id),
                        telegram_chat_id: Some(chat_id.0),
                        command: Some("/poll".to_string()),
                        provider: Some(user.active_provider.clone()),
                        model: Some(user.active_model.clone()),
                        message: err.to_string(),
                    })
                    .await;
                let html = format!(
                    "❌ Couldn't construct a valid poll from the model output:\n<blockquote>{}</blockquote>",
                    escape_html(&err.to_string())
                );
                send_html_reply(bot, chat_id, reply_to, &html, None).await?;
            }
        }
    }

    Ok(())
}

/// Live-streaming LLM executor: posts an initial placeholder message and throttles
/// `editMessageText` updates as SSE tokens arrive, followed by a clean final HTML render
/// (and follow-up chunks if the response exceeds Telegram's 4096-char single-message cap).
#[allow(clippy::too_many_arguments)]
pub async fn execute_llm_streaming(
    bot: &Bot,
    chat_id: ChatId,
    reply_to: Option<MessageId>,
    is_private: bool,
    state: &Arc<AppState>,
    user: &UserRecord,
    command: &str,
    persona_name: &str,
    req: LlmRequest,
    allow_context_marker: bool,
) -> ResponseResult<Option<(String, Option<ContextPermissionRequest>)>> {
    let Some((provider, model, decrypted_key)) =
        resolve_user_active_key(bot, chat_id, reply_to, state, user).await?
    else {
        return Ok(None);
    };

    if let Err(wait_secs) = state
        .rate_limiter
        .check_and_record(user.telegram_user_id, chat_id.0)
        .await
    {
        send_html_reply(
            bot,
            chat_id,
            reply_to,
            &format!("⏳ Rate limit reached. Please wait <b>{wait_secs}s</b> before trying again."),
            None,
        )
        .await?;
        return Ok(None);
    }

    let effective_budget = if user.daily_token_budget > 0 {
        user.daily_token_budget
    } else {
        state.config.default_daily_token_budget
    };
    if effective_budget > 0 {
        let used_24h = state
            .db
            .get_user_daily_tokens(user.telegram_user_id)
            .await
            .unwrap_or(0);
        if used_24h >= effective_budget {
            send_html_reply(
                bot,
                chat_id,
                reply_to,
                &format!(
                    "🛑 <b>Daily token budget reached</b> (<code>{}</code> / <code>{}</code> tokens in the last 24h).\nAdjust with <code>/setbudget</code>.",
                    format_int(used_24h),
                    format_int(effective_budget)
                ),
                None,
            )
            .await?;
            return Ok(None);
        }
    }

    // Send initial placeholder message so we can edit it live as tokens arrive
    let mut placeholder_req = bot
        .send_message(chat_id, "🏛 <i>Cicerone is thinking…</i>")
        .parse_mode(ParseMode::Html);
    if let Some(rid) = reply_to {
        placeholder_req = placeholder_req.reply_parameters(ReplyParameters::new(rid));
    }
    let placeholder = placeholder_req.await?;
    let placeholder_id = placeholder.id;

    let (delta_tx, mut delta_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    let edit_bot = bot.clone();
    let editor_handle = tokio::spawn(async move {
        let mut accumulated = String::new();
        let mut last_sent_len = 0usize;
        let mut min_interval = if is_private {
            StdDuration::from_millis(900)
        } else {
            StdDuration::from_millis(1600)
        };
        let mut last_edit = Instant::now() - min_interval;
        let mut dirty = false;

        loop {
            let sleep_dur = min_interval.saturating_sub(last_edit.elapsed());
            tokio::select! {
                maybe_delta = delta_rx.recv() => {
                    match maybe_delta {
                        Some(delta) => {
                            accumulated.push_str(&delta);
                            dirty = true;
                            let new_chars = accumulated.len().saturating_sub(last_sent_len);
                            if last_edit.elapsed() >= min_interval && new_chars >= 24 {
                                if let Err(backoff) = push_live_preview(&edit_bot, chat_id, placeholder_id, &accumulated).await {
                                    if backoff {
                                        min_interval = (min_interval + StdDuration::from_millis(750)).min(StdDuration::from_secs(5));
                                    }
                                }
                                last_sent_len = accumulated.len();
                                last_edit = Instant::now();
                                dirty = false;
                            }
                        }
                        None => break,
                    }
                }
                _ = tokio::time::sleep(sleep_dur), if dirty => {
                    let new_chars = accumulated.len().saturating_sub(last_sent_len);
                    if new_chars >= 12 {
                        if let Err(backoff) = push_live_preview(&edit_bot, chat_id, placeholder_id, &accumulated).await {
                            if backoff {
                                min_interval = (min_interval + StdDuration::from_millis(750)).min(StdDuration::from_secs(5));
                            }
                        }
                        last_sent_len = accumulated.len();
                    }
                    last_edit = Instant::now();
                    dirty = false;
                }
            }
        }
    });

    let started = Instant::now();
    let result = state
        .llm
        .complete_stream(
            provider,
            &decrypted_key.api_key,
            &model,
            decrypted_key.custom_base_url.as_deref(),
            &req,
            delta_tx,
        )
        .await;
    let latency_ms = started.elapsed().as_millis() as i64;

    // Ensure the live editor has stopped before applying the final polished edit
    let _ = editor_handle.await;

    match result {
        Ok(resp) => {
            let cost = pricing::estimate_cost_usd(
                provider.as_str(),
                &model,
                resp.prompt_tokens,
                resp.completion_tokens,
            );
            if let Err(err) = state
                .db
                .record_usage(&NewUsageRecord {
                    telegram_user_id: user.telegram_user_id,
                    telegram_chat_id: chat_id.0,
                    command: command.to_string(),
                    provider: provider.as_str().to_string(),
                    model: model.clone(),
                    persona: persona_name.to_string(),
                    prompt_tokens: resp.prompt_tokens as i64,
                    completion_tokens: resp.completion_tokens as i64,
                    total_tokens: resp.total_tokens as i64,
                    estimated_cost_usd: cost,
                    latency_ms,
                    status: "ok".to_string(),
                    error_code: None,
                })
                .await
            {
                tracing::error!(error = %err, "Failed to record token usage");
            }

            let (visible, ctx_req) = if allow_context_marker {
                extract_context_request(&resp.text)
            } else {
                (resp.text.clone(), None)
            };

            if visible.is_empty() {
                let _ = bot.delete_message(chat_id, placeholder_id).await;
            } else {
                finalize_streamed_message(bot, chat_id, placeholder_id, &visible).await?;
            }

            Ok(Some((visible, ctx_req)))
        }
        Err(err) => {
            let code = err.error_code();
            let _ = state
                .db
                .record_usage(&NewUsageRecord {
                    telegram_user_id: user.telegram_user_id,
                    telegram_chat_id: chat_id.0,
                    command: command.to_string(),
                    provider: provider.as_str().to_string(),
                    model: model.clone(),
                    persona: persona_name.to_string(),
                    prompt_tokens: 0,
                    completion_tokens: 0,
                    total_tokens: 0,
                    estimated_cost_usd: 0.0,
                    latency_ms,
                    status: "error".to_string(),
                    error_code: Some(code.to_string()),
                })
                .await;
            let _ = state
                .db
                .record_error_log(&NewErrorLog {
                    level: "error".to_string(),
                    source: "llm".to_string(),
                    error_code: Some(code.to_string()),
                    telegram_user_id: Some(user.telegram_user_id),
                    telegram_chat_id: Some(chat_id.0),
                    command: Some(command.to_string()),
                    provider: Some(provider.as_str().to_string()),
                    model: Some(model.clone()),
                    message: err.to_string(),
                })
                .await;
            tracing::warn!(
                user_id = user.telegram_user_id,
                provider = provider.as_str(),
                model = %model,
                error_code = code,
                error = %err,
                "LLM streaming call failed"
            );
            let html = format!(
                "❌ <b>Provider error</b>\n<blockquote>{}</blockquote>",
                escape_html(&err.to_string())
            );
            if bot
                .edit_message_text(chat_id, placeholder_id, &html)
                .parse_mode(ParseMode::Html)
                .await
                .is_err()
            {
                let _ = bot
                    .edit_message_text(chat_id, placeholder_id, format!("❌ {err}"))
                    .await;
            }
            Ok(None)
        }
    }
}

/// Sends an intermediate throttled preview frame during streaming.
/// Returns `Err(true)` if Telegram asked to slow down (429 / RetryAfter).
async fn push_live_preview(
    bot: &Bot,
    chat_id: ChatId,
    msg_id: MessageId,
    accumulated: &str,
) -> Result<(), bool> {
    let clean = strip_partial_context_marker(accumulated).trim();
    if clean.is_empty() {
        return Ok(());
    }
    let preview_md: String = if clean.chars().count() > 3300 {
        let slice: String = clean.chars().take(3300).collect();
        format!("{slice}…")
    } else {
        clean.to_string()
    };

    let preview_html = format!("{} ▍", markdown_to_telegram_html(&preview_md));
    let res = if preview_html.chars().count() <= 4000 {
        bot.edit_message_text(chat_id, msg_id, &preview_html)
            .parse_mode(ParseMode::Html)
            .await
    } else {
        bot.edit_message_text(chat_id, msg_id, format!("{preview_md} ▍"))
            .await
    };

    match res {
        Ok(_) => Ok(()),
        Err(err) => {
            let s = err.to_string();
            if s.contains("message is not modified") {
                return Ok(());
            }
            if s.contains("Too Many Requests") || s.contains("RetryAfter") {
                return Err(true);
            }
            // Retry intermediate frame as plain text if partial Markdown produced invalid HTML
            let _ = bot
                .edit_message_text(chat_id, msg_id, format!("{preview_md} ▍"))
                .await;
            Err(false)
        }
    }
}

/// Finalizes the streamed placeholder message with full HTML formatting and sends any
/// >3400-char overflow chunks cleanly as follow-up messages.
async fn finalize_streamed_message(
    bot: &Bot,
    chat_id: ChatId,
    placeholder_id: MessageId,
    markdown: &str,
) -> ResponseResult<()> {
    let chunks = render_markdown_chunks(markdown, 3400);
    for (idx, (html_chunk, plain_fallback)) in chunks.into_iter().enumerate() {
        if idx == 0 {
            if let Err(err) = bot
                .edit_message_text(chat_id, placeholder_id, &html_chunk)
                .parse_mode(ParseMode::Html)
                .await
            {
                let err_str = err.to_string();
                if !err_str.contains("message is not modified") {
                    tracing::warn!(error = %err, "Final HTML edit failed; retrying as plain text");
                    let _ = bot
                        .edit_message_text(chat_id, placeholder_id, &plain_fallback)
                        .await;
                }
            }
        } else if let Err(err) = bot
            .send_message(chat_id, &html_chunk)
            .parse_mode(ParseMode::Html)
            .await
        {
            tracing::warn!(error = %err, chunk_idx = idx, "Overflow HTML chunk rejected; falling back to plain text");
            bot.send_message(chat_id, &plain_fallback).await?;
        }
    }
    Ok(())
}

/// Core gated non-streaming LLM executor (used for JSON-structured `/poll`).
#[allow(clippy::too_many_arguments)]
pub async fn execute_llm_for_user(
    bot: &Bot,
    chat_id: ChatId,
    reply_to: Option<MessageId>,
    state: &Arc<AppState>,
    user: &UserRecord,
    command: &str,
    persona_name: &str,
    req: LlmRequest,
) -> ResponseResult<Option<String>> {
    let Some((provider, model, decrypted_key)) =
        resolve_user_active_key(bot, chat_id, reply_to, state, user).await?
    else {
        return Ok(None);
    };

    if let Err(wait_secs) = state
        .rate_limiter
        .check_and_record(user.telegram_user_id, chat_id.0)
        .await
    {
        send_html_reply(
            bot,
            chat_id,
            reply_to,
            &format!("⏳ Rate limit reached. Please wait <b>{wait_secs}s</b> before trying again."),
            None,
        )
        .await?;
        return Ok(None);
    }

    let effective_budget = if user.daily_token_budget > 0 {
        user.daily_token_budget
    } else {
        state.config.default_daily_token_budget
    };
    if effective_budget > 0 {
        let used_24h = state
            .db
            .get_user_daily_tokens(user.telegram_user_id)
            .await
            .unwrap_or(0);
        if used_24h >= effective_budget {
            send_html_reply(
                bot,
                chat_id,
                reply_to,
                &format!(
                    "🛑 <b>Daily token budget reached</b> (<code>{}</code> / <code>{}</code> tokens in the last 24h).\nAdjust with <code>/setbudget</code>.",
                    format_int(used_24h),
                    format_int(effective_budget)
                ),
                None,
            )
            .await?;
            return Ok(None);
        }
    }

    let _ = bot.send_chat_action(chat_id, ChatAction::Typing).await;

    let started = Instant::now();
    let result = state
        .llm
        .complete(
            provider,
            &decrypted_key.api_key,
            &model,
            decrypted_key.custom_base_url.as_deref(),
            &req,
        )
        .await;
    let latency_ms = started.elapsed().as_millis() as i64;

    match result {
        Ok(resp) => {
            let cost = pricing::estimate_cost_usd(
                provider.as_str(),
                &model,
                resp.prompt_tokens,
                resp.completion_tokens,
            );
            if let Err(err) = state
                .db
                .record_usage(&NewUsageRecord {
                    telegram_user_id: user.telegram_user_id,
                    telegram_chat_id: chat_id.0,
                    command: command.to_string(),
                    provider: provider.as_str().to_string(),
                    model: model.clone(),
                    persona: persona_name.to_string(),
                    prompt_tokens: resp.prompt_tokens as i64,
                    completion_tokens: resp.completion_tokens as i64,
                    total_tokens: resp.total_tokens as i64,
                    estimated_cost_usd: cost,
                    latency_ms,
                    status: "ok".to_string(),
                    error_code: None,
                })
                .await
            {
                tracing::error!(error = %err, "Failed to record token usage");
            }
            Ok(Some(resp.text))
        }
        Err(err) => {
            let code = err.error_code();
            let _ = state
                .db
                .record_usage(&NewUsageRecord {
                    telegram_user_id: user.telegram_user_id,
                    telegram_chat_id: chat_id.0,
                    command: command.to_string(),
                    provider: provider.as_str().to_string(),
                    model: model.clone(),
                    persona: persona_name.to_string(),
                    prompt_tokens: 0,
                    completion_tokens: 0,
                    total_tokens: 0,
                    estimated_cost_usd: 0.0,
                    latency_ms,
                    status: "error".to_string(),
                    error_code: Some(code.to_string()),
                })
                .await;
            let _ = state
                .db
                .record_error_log(&NewErrorLog {
                    level: "error".to_string(),
                    source: "llm".to_string(),
                    error_code: Some(code.to_string()),
                    telegram_user_id: Some(user.telegram_user_id),
                    telegram_chat_id: Some(chat_id.0),
                    command: Some(command.to_string()),
                    provider: Some(provider.as_str().to_string()),
                    model: Some(model.clone()),
                    message: err.to_string(),
                })
                .await;
            tracing::warn!(
                user_id = user.telegram_user_id,
                provider = provider.as_str(),
                model = %model,
                error_code = code,
                error = %err,
                "LLM call failed"
            );
            let html = format!("❌ <b>Provider error</b>\n<blockquote>{}</blockquote>", escape_html(&err.to_string()));
            send_html_reply(bot, chat_id, reply_to, &html, None).await?;
            Ok(None)
        }
    }
}

pub async fn ensure_has_key(
    bot: &Bot,
    msg: &Message,
    state: &Arc<AppState>,
    user: &UserRecord,
) -> ResponseResult<bool> {
    if state
        .db
        .has_any_api_key(user.telegram_user_id)
        .await
        .unwrap_or(false)
    {
        return Ok(true);
    }
    send_key_required_prompt(bot, msg.chat.id, Some(msg.id), state).await?;
    Ok(false)
}

async fn resolve_user_active_key(
    bot: &Bot,
    chat_id: ChatId,
    reply_to: Option<MessageId>,
    state: &Arc<AppState>,
    user: &UserRecord,
) -> ResponseResult<Option<(Provider, String, DecryptedApiKey)>> {
    if let Ok(Some(key)) = state
        .db
        .get_decrypted_api_key(user.telegram_user_id, &user.active_provider)
        .await
    {
        let provider = Provider::parse(&key.provider).unwrap_or(Provider::Gemini);
        return Ok(Some((provider, user.active_model.clone(), key)));
    }

    if let Ok(keys) = state.db.list_user_api_keys(user.telegram_user_id).await {
        if let Some(first) = keys.first() {
            if let Ok(Some(key)) = state
                .db
                .get_decrypted_api_key(user.telegram_user_id, &first.provider)
                .await
            {
                let provider = Provider::parse(&key.provider).unwrap_or(Provider::Gemini);
                let model = provider.default_model().to_string();
                let _ = state
                    .db
                    .set_user_provider_model(user.telegram_user_id, provider.as_str(), &model)
                    .await;
                return Ok(Some((provider, model, key)));
            }
        }
    }

    send_key_required_prompt(bot, chat_id, reply_to, state).await?;
    Ok(None)
}

pub async fn send_key_required_prompt(
    bot: &Bot,
    chat_id: ChatId,
    reply_to: Option<MessageId>,
    state: &Arc<AppState>,
) -> ResponseResult<()> {
    let html = "🔑 <b>API Key Required</b>\n\
                Only users who have registered a personal API key can invoke Cicerone.\n\n\
                Open a private DM and run:\n\
                <code>/setkey gemini &lt;YOUR_GEMINI_API_KEY&gt;</code>\n\
                <i>(OpenAI, Anthropic, OpenRouter &amp; custom endpoints are also supported.)</i>";

    let kb = if !state.bot_username.is_empty() {
        let url = format!("https://t.me/{}?start=setup", state.bot_username);
        url.parse().ok().map(|parsed| {
            InlineKeyboardMarkup::new(vec![vec![InlineKeyboardButton::url(
                "🔐 Set API Key in Private DM",
                parsed,
            )]])
        })
    } else {
        None
    };

    send_html_reply(bot, chat_id, reply_to, html, kb).await
}

pub fn resolve_style(
    chat: &ChatRecord,
    override_persona: Option<Persona>,
    override_tone: Option<Tone>,
) -> (Persona, Tone) {
    let persona = override_persona
        .unwrap_or_else(|| Persona::from_db(&chat.persona, chat.custom_persona_prompt.as_deref()));
    let tone = override_tone.unwrap_or_else(|| Tone::from_db(&chat.tone));
    (persona, tone)
}

pub fn format_user_display(u: &teloxide::types::User) -> String {
    match &u.last_name {
        Some(last) if !last.is_empty() => format!("{} {}", u.first_name, last),
        _ => u.first_name.clone(),
    }
}

fn chat_type_str(msg: &Message) -> &'static str {
    if msg.chat.is_private() {
        "private"
    } else if msg.chat.is_supergroup() {
        "supergroup"
    } else if msg.chat.is_group() {
        "group"
    } else {
        "other"
    }
}

/// Sends a Telegram HTML message (splitting cleanly if needed) with automatic plain-text fallback.
pub async fn send_html_reply(
    bot: &Bot,
    chat_id: ChatId,
    reply_to: Option<MessageId>,
    html: &str,
    keyboard: Option<InlineKeyboardMarkup>,
) -> ResponseResult<()> {
    let mut req = bot.send_message(chat_id, html).parse_mode(ParseMode::Html);
    if let Some(rid) = reply_to {
        req = req.reply_parameters(ReplyParameters::new(rid));
    }
    if let Some(ref kb) = keyboard {
        req = req.reply_markup(kb.clone());
    }

    if let Err(err) = req.await {
        tracing::warn!(error = %err, "Telegram HTML send failed; retrying as plain text");
        let mut fallback = bot.send_message(chat_id, html);
        if let Some(rid) = reply_to {
            fallback = fallback.reply_parameters(ReplyParameters::new(rid));
        }
        if let Some(kb) = keyboard {
            fallback = fallback.reply_markup(kb);
        }
        fallback.await?;
    }
    Ok(())
}

/// Converts LLM Markdown to Telegram HTML in fence-aware chunks, falling back to plain text per chunk if needed.
pub async fn send_markdown_reply(
    bot: &Bot,
    chat_id: ChatId,
    reply_to: Option<MessageId>,
    markdown: &str,
) -> ResponseResult<()> {
    let chunks = render_markdown_chunks(markdown, 3400);
    for (idx, (html_chunk, plain_fallback)) in chunks.into_iter().enumerate() {
        let rid = if idx == 0 { reply_to } else { None };
        let mut req = bot
            .send_message(chat_id, &html_chunk)
            .parse_mode(ParseMode::Html);
        if let Some(r) = rid {
            req = req.reply_parameters(ReplyParameters::new(r));
        }
        if let Err(err) = req.await {
            tracing::warn!(error = %err, chunk_idx = idx, "Telegram HTML chunk rejected; falling back to plain text");
            let mut fb = bot.send_message(chat_id, &plain_fallback);
            if let Some(r) = rid {
                fb = fb.reply_parameters(ReplyParameters::new(r));
            }
            fb.await?;
        }
    }
    Ok(())
}

pub fn format_int(n: i64) -> String {
    let s = n.to_string();
    let neg = s.starts_with('-');
    let digits = if neg { &s[1..] } else { &s[..] };
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    if neg {
        out.push('-');
    }
    out.chars().rev().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_integers_with_commas() {
        assert_eq!(format_int(0), "0");
        assert_eq!(format_int(999), "999");
        assert_eq!(format_int(1234567), "1,234,567");
    }

    #[test]
    fn encodes_and_decodes_model_callbacks_within_telegram_limit() {
        let encoded = encode_model_callback(123456789, Provider::Gemini, "gemini-2.5-flash")
            .expect("should fit in 64 bytes");
        assert!(encoded.len() <= 64);
        assert_eq!(
            decode_model_callback(&encoded),
            Some((123456789, Provider::Gemini, "gemini-2.5-flash".to_string()))
        );

        let oversized = "x".repeat(70);
        assert!(encode_model_callback(123456789, Provider::OpenRouter, &oversized).is_none());
    }
}
