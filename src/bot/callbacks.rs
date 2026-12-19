use crate::bot::admin::handle_admin_callback;
use crate::bot::context::handle_context_callback;
use crate::bot::handlers::{
    decode_model_callback, execute_llm_for_user, execute_poll_action, format_user_display,
    resolve_style, send_html_reply, send_key_required_prompt, send_markdown_reply,
};
use crate::bot::inline::{decode_inline_id, fulfill_inline_generation};
use crate::bot::AppState;
use crate::format::escape_html;
use crate::llm::{ChatTurn, LlmRequest, Role};
use crate::personas::build_system_prompt;
use crate::prompts::{format_transcript, DIRECTIVE_FALLACY, DIRECTIVE_MEDIATE};
use std::sync::Arc;
use teloxide::payloads::EditMessageTextSetters;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, ParseMode};

pub async fn handle_callback(
    bot: Bot,
    q: CallbackQuery,
    state: Arc<AppState>,
) -> ResponseResult<()> {
    let Some(data) = q.data.clone() else {
        let _ = bot.answer_callback_query(q.id).await;
        return Ok(());
    };

    let user_id = q.from.id.0 as i64;
    let display_name = format_user_display(&q.from);

    // Inline message fallback button (`in:{token}:{persona}:{mode}`) when `/setinlinefeedback` isn't enabled
    if let Some(inline_msg_id) = q.inline_message_id.clone() {
        if data.starts_with("in:") {
            let Some((token, persona_key, mode)) = decode_inline_id(&data) else {
                let _ = bot.answer_callback_query(q.id).await;
                return Ok(());
            };
            let Some(pending) = state.inline_cache.get(&token).await else {
                let _ = bot
                    .answer_callback_query(q.id)
                    .text("Inline request expired. Try typing @bot again.")
                    .show_alert(true)
                    .await;
                return Ok(());
            };
            if user_id != pending.owner_uid
                && !state.db.has_any_api_key(user_id).await.unwrap_or(false)
            {
                let _ = bot
                    .answer_callback_query(q.id)
                    .text("Only registered API key holders can trigger generation.")
                    .show_alert(true)
                    .await;
                return Ok(());
            }
            let Ok(user) = state
                .db
                .upsert_user(user_id, q.from.username.as_deref(), &display_name)
                .await
            else {
                let _ = bot.answer_callback_query(q.id).await;
                return Ok(());
            };
            let _ = bot
                .answer_callback_query(q.id)
                .text("Generating answer…")
                .await;
            fulfill_inline_generation(
                &bot,
                &state,
                &user,
                &inline_msg_id,
                &persona_key,
                mode,
                pending.tone,
                &pending.query,
            )
            .await;
            return Ok(());
        }
        let _ = bot.answer_callback_query(q.id).await;
        return Ok(());
    }

    let Some((chat_id, msg_id)) = q.regular_message().map(|m| (m.chat.id, m.id)) else {
        let _ = bot.answer_callback_query(q.id).await;
        return Ok(());
    };

    if data == "watch:dismiss" {
        let _ = bot.answer_callback_query(q.id).text("Dismissed").await;
        let _ = bot.delete_message(chat_id, msg_id).await;
        return Ok(());
    }

    // Context permission approval / denial (`ctx:ok:<tok>`, `ctx:all:<tok>`, `ctx:no:<tok>`)
    if data.starts_with("ctx:") {
        return handle_context_callback(&bot, q, &state, chat_id, msg_id, &data).await;
    }

    // Admin toolbox callbacks (`adm:*`)
    if data.starts_with("adm:") {
        return handle_admin_callback(&bot, q, &state, chat_id, msg_id, &data).await;
    }

    // Continuous /chat inline stop button
    if data == "chat:stop" {
        let _ = state.db.set_chat_active(chat_id.0, false, None).await;
        let _ = bot
            .answer_callback_query(q.id)
            .text("Continuous chat stopped")
            .await;
        let _ = bot.edit_message_reply_markup(chat_id, msg_id).await;
        send_html_reply(
            &bot,
            chat_id,
            None,
            "🛑 <b>Continuous chat stopped.</b>\nUse <code>/ask &lt;question&gt;</code> for one-shot answers or <code>/chat</code> anytime.",
            None,
        )
        .await?;
        return Ok(());
    }

    // Continuous /chat inline start button (from DM hint)
    if data == "chat:start" {
        if !state.db.has_any_api_key(user_id).await.unwrap_or(false) {
            let _ = bot
                .answer_callback_query(q.id)
                .text("Submit your personal API key in DM first (/setkey).")
                .show_alert(true)
                .await;
            send_key_required_prompt(&bot, chat_id, Some(msg_id), &state).await?;
            return Ok(());
        }
        let _ = state.db.set_chat_active(chat_id.0, true, Some(user_id)).await;
        let _ = bot
            .answer_callback_query(q.id)
            .text("Continuous chat started")
            .await;
        let stop_kb = InlineKeyboardMarkup::new(vec![vec![InlineKeyboardButton::callback(
            "🛑 Stop Chat",
            "chat:stop",
        )]]);
        let _ = bot
            .edit_message_text(
                chat_id,
                msg_id,
                "💬 <b>Continuous chat started.</b>\nSend any message and I'll keep conversing with memory until you run <code>/stop</code>.",
            )
            .parse_mode(ParseMode::Html)
            .reply_markup(stop_kb)
            .await;
        return Ok(());
    }

    // Live `/setmodel` inline picker button: `sm:<owner_uid>:<p_code>:<model_id>`
    if let Some((owner_uid, provider, model_id)) = decode_model_callback(&data) {
        if user_id != owner_uid {
            let _ = bot
                .answer_callback_query(q.id)
                .text("Run /setmodel yourself to pick your own model.")
                .show_alert(true)
                .await;
            return Ok(());
        }

        match state
            .db
            .get_decrypted_api_key(user_id, provider.as_str())
            .await
        {
            Ok(Some(_)) => {
                if let Err(err) = state
                    .db
                    .set_user_provider_model(user_id, provider.as_str(), &model_id)
                    .await
                {
                    tracing::error!(error = %err, "Failed to switch model via button");
                    let _ = bot
                        .answer_callback_query(q.id)
                        .text("Failed to update model.")
                        .show_alert(true)
                        .await;
                } else {
                    let _ = bot
                        .answer_callback_query(q.id)
                        .text(format!("Switched to {model_id}"))
                        .await;
                    let confirm = format!(
                        "✅ <b>Active model updated</b>\n\
                         • Provider: <code>{}</code>\n\
                         • Model: <code>{}</code>",
                        escape_html(provider.as_str()),
                        escape_html(&model_id)
                    );
                    let _ = bot
                        .edit_message_text(chat_id, msg_id, confirm)
                        .parse_mode(ParseMode::Html)
                        .await;
                }
            }
            _ => {
                let _ = bot
                    .answer_callback_query(q.id)
                    .text("No stored API key for this provider.")
                    .show_alert(true)
                    .await;
            }
        }
        return Ok(());
    }

    let user = match state
        .db
        .upsert_user(user_id, q.from.username.as_deref(), &display_name)
        .await
    {
        Ok(u) => u,
        Err(_) => {
            let _ = bot.answer_callback_query(q.id).await;
            return Ok(());
        }
    };

    // Strict BYOK gate for watch-nudge actions
    if !state.db.has_any_api_key(user_id).await.unwrap_or(false) {
        let _ = bot
            .answer_callback_query(q.id)
            .text("Submit your personal API key in DM first (/setkey).")
            .show_alert(true)
            .await;
        send_key_required_prompt(&bot, chat_id, Some(msg_id), &state).await?;
        return Ok(());
    }

    let Some(chat) = state.db.get_chat(chat_id.0).await.ok().flatten() else {
        let _ = bot.answer_callback_query(q.id).await;
        return Ok(());
    };

    let _ = bot
        .answer_callback_query(q.id)
        .text("Summoning Cicerone with your API key...")
        .await;
    let _ = bot.edit_message_reply_markup(chat_id, msg_id).await;

    let (persona, tone) = resolve_style(&chat, None, None);

    match data.as_str() {
        "watch:mediate" | "watch:fallacy" => {
            let (cmd_name, directive) = if data == "watch:mediate" {
                ("/mediate", DIRECTIVE_MEDIATE)
            } else {
                ("/fallacy", DIRECTIVE_FALLACY)
            };

            let recent = state
                .db
                .get_recent_messages(chat.telegram_chat_id, 50, state.config.buffer_max_age_hours)
                .await
                .unwrap_or_default();
            let transcript = format_transcript(&recent);
            let req = LlmRequest {
                system_prompt: build_system_prompt(&persona, tone, directive),
                messages: vec![ChatTurn {
                    role: Role::User,
                    content: format!(
                        "RECENT GROUP TRANSCRIPT ({} messages):\n{transcript}\n\nRequested by {}.",
                        recent.len(),
                        user.display_name
                    ),
                }],
                temperature: 0.65,
                max_output_tokens: 1800,
                json_mode: false,
            };

            if let Some(reply) = execute_llm_for_user(
                &bot,
                chat_id,
                Some(msg_id),
                &state,
                &user,
                cmd_name,
                persona.key_name(),
                req,
            )
            .await?
            {
                send_markdown_reply(&bot, chat_id, Some(msg_id), &reply).await?;
            }
        }
        "watch:poll" => {
            execute_poll_action(
                &bot,
                chat_id,
                Some(msg_id),
                &state,
                &user,
                &chat,
                &persona,
                tone,
                "",
            )
            .await?;
        }
        _ => {}
    }

    Ok(())
}
