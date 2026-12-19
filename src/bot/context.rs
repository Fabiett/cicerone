use crate::bot::handlers::{execute_llm_for_user, send_html_reply, send_markdown_reply};
use crate::bot::AppState;
use crate::db::UserRecord;
use crate::format::escape_html;
use crate::llm::{ChatTurn, LlmRequest, Role};
use crate::personas::{build_system_prompt, Persona, Tone};
use crate::prompts::format_transcript;
use rand::RngCore;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use teloxide::payloads::EditMessageTextSetters;
use teloxide::prelude::*;
use teloxide::types::{InlineKeyboardButton, InlineKeyboardMarkup, MessageId, ParseMode, UserId};
use tokio::sync::Mutex;

#[derive(Debug, Clone)]
pub struct PendingContextRequest {
    pub owner_uid: i64,
    pub reply_chat_id: i64,
    pub reply_to_msg_id: Option<MessageId>,
    pub source_chat_id: i64,
    pub source_chat_title: String,
    pub requested_count: i64,
    pub available_count: i64,
    pub command: String,
    pub directive: String,
    pub persona: Persona,
    pub tone: Tone,
    pub user_question: String,
    pub reason: String,
    pub created_at: Instant,
}

#[derive(Clone, Default)]
pub struct ContextConsentCache {
    pending: Arc<Mutex<HashMap<String, PendingContextRequest>>>,
}

impl ContextConsentCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn store(&self, req: PendingContextRequest) -> String {
        let mut bytes = [0u8; 4];
        rand::thread_rng().fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        let now = Instant::now();

        let mut map = self.pending.lock().await;
        if map.len() > 128 {
            map.retain(|_, v| now.duration_since(v.created_at) < Duration::from_secs(900));
        }
        if map.len() >= 500 {
            map.clear();
        }
        map.insert(token.clone(), req);
        token
    }

    pub async fn peek(&self, token: &str) -> Option<PendingContextRequest> {
        let map = self.pending.lock().await;
        map.get(token).cloned()
    }

    pub async fn take(&self, token: &str) -> Option<PendingContextRequest> {
        let mut map = self.pending.lock().await;
        map.remove(token)
    }
}

pub async fn send_context_permission_prompt(
    bot: &Bot,
    state: &Arc<AppState>,
    req: PendingContextRequest,
) -> ResponseResult<()> {
    let chat_id = ChatId(req.reply_chat_id);
    let reply_to = req.reply_to_msg_id;
    let count = req.requested_count.min(req.available_count).max(1);
    let available = req.available_count;
    let source_title = req.source_chat_title.clone();
    let reason = req.reason.clone();

    let token = state.context_cache.store(req).await;

    let mut row1 = vec![InlineKeyboardButton::callback(
        format!("✅ Allow ({count} msgs)"),
        format!("ctx:ok:{token}"),
    )];
    if available > count {
        row1.push(InlineKeyboardButton::callback(
            format!("📜 Allow All ({available})"),
            format!("ctx:all:{token}"),
        ));
    }
    let row2 = vec![InlineKeyboardButton::callback(
        "✖ No Thanks",
        format!("ctx:no:{token}"),
    )];

    let kb = InlineKeyboardMarkup::new(vec![row1, row2]);
    let html = format!(
        "🔐 <b>More Group Context Requested</b>\n\
         Cicerone would like permission to read up to <b>{count}</b> recent message(s) from <b>{}</b>.\n\
         <blockquote>{}</blockquote>\n\
         <i>Only the user who asked can approve (uses your personal API key).</i>",
        escape_html(&source_title),
        escape_html(&reason)
    );

    send_html_reply(bot, chat_id, reply_to, &html, Some(kb)).await
}

pub async fn handle_context_callback(
    bot: &Bot,
    q: CallbackQuery,
    state: &Arc<AppState>,
    chat_id: ChatId,
    msg_id: MessageId,
    data: &str,
) -> ResponseResult<()> {
    let mut parts = data.splitn(3, ':');
    let _prefix = parts.next();
    let action = parts.next().unwrap_or("");
    let token = parts.next().unwrap_or("");

    let user_id = q.from.id.0 as i64;

    let Some(preview) = state.context_cache.peek(token).await else {
        let _ = bot
            .answer_callback_query(q.id)
            .text("This context request has expired.")
            .show_alert(true)
            .await;
        let _ = bot.edit_message_reply_markup(chat_id, msg_id).await;
        return Ok(());
    };

    if user_id != preview.owner_uid {
        let _ = bot
            .answer_callback_query(q.id)
            .text("Only the user who asked can approve or deny this context request.")
            .show_alert(true)
            .await;
        return Ok(());
    }

    let Some(pending) = state.context_cache.take(token).await else {
        let _ = bot.answer_callback_query(q.id).await;
        return Ok(());
    };

    if action == "no" {
        let _ = bot.answer_callback_query(q.id).text("Denied").await;
        let _ = bot
            .edit_message_text(
                chat_id,
                msg_id,
                "🔒 <i>Context request declined — no additional group messages were read.</i>",
            )
            .parse_mode(ParseMode::Html)
            .await;
        return Ok(());
    }

    // For cross-group DM requests, verify current group membership via Telegram API
    if pending.source_chat_id != pending.reply_chat_id {
        let is_member = bot
            .get_chat_member(ChatId(pending.source_chat_id), UserId(user_id as u64))
            .await
            .map(|m| m.is_present())
            .unwrap_or(false);
        if !is_member {
            let _ = bot
                .answer_callback_query(q.id)
                .text("Membership verification failed for that group.")
                .show_alert(true)
                .await;
            let _ = bot
                .edit_message_text(
                    chat_id,
                    msg_id,
                    "⛔ <b>Access denied</b> — could not verify your membership in that group.",
                )
                .parse_mode(ParseMode::Html)
                .await;
            return Ok(());
        }
    }

    let limit = if action == "all" {
        pending
            .available_count
            .min(state.config.buffer_max_messages)
            .max(1)
    } else {
        pending
            .requested_count
            .min(state.config.buffer_max_messages)
            .max(1)
    };

    let _ = bot
        .answer_callback_query(q.id)
        .text(format!("Reading up to {limit} group messages…"))
        .await;

    let _ = bot
        .edit_message_text(
            chat_id,
            msg_id,
            format!(
                "🔓 <b>Permission granted</b> — reading up to <b>{limit}</b> message(s) from <b>{}</b>…",
                escape_html(&pending.source_chat_title)
            ),
        )
        .parse_mode(ParseMode::Html)
        .await;

    let Ok(Some(user)) = state.db.get_user(user_id).await else {
        return Ok(());
    };

    fulfill_with_approved_context(bot, state, &user, &pending, limit).await
}

async fn fulfill_with_approved_context(
    bot: &Bot,
    state: &Arc<AppState>,
    user: &UserRecord,
    pending: &PendingContextRequest,
    limit: i64,
) -> ResponseResult<()> {
    let messages = state
        .db
        .get_recent_messages(
            pending.source_chat_id,
            limit,
            state.config.buffer_max_age_hours,
        )
        .await
        .unwrap_or_default();

    let chat_id = ChatId(pending.reply_chat_id);
    if messages.is_empty() {
        send_html_reply(
            bot,
            chat_id,
            pending.reply_to_msg_id,
            "No buffered messages are currently available in that group.",
            None,
        )
        .await?;
        return Ok(());
    }

    let transcript = format_transcript(&messages);
    let user_prompt = format!(
        "APPROVED GROUP TRANSCRIPT from \"{}\" ({} messages):\n{transcript}\n\nUSER QUESTION (from {}):\n{}",
        pending.source_chat_title,
        messages.len(),
        user.display_name,
        pending.user_question
    );

    let req = LlmRequest {
        system_prompt: build_system_prompt(&pending.persona, pending.tone, &pending.directive),
        messages: vec![ChatTurn {
            role: Role::User,
            content: user_prompt,
        }],
        temperature: 0.65,
        max_output_tokens: 1800,
        json_mode: false,
    };

    if let Some(reply_body) = execute_llm_for_user(
        bot,
        chat_id,
        pending.reply_to_msg_id,
        state,
        user,
        &pending.command,
        pending.persona.key_name(),
        req,
    )
    .await?
    {
        send_markdown_reply(bot, chat_id, pending.reply_to_msg_id, &reply_body).await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn consent_cache_stores_peeks_and_consumes_once() {
        let cache = ContextConsentCache::new();
        let req = PendingContextRequest {
            owner_uid: 7,
            reply_chat_id: -100,
            reply_to_msg_id: None,
            source_chat_id: -100,
            source_chat_title: "Forum".into(),
            requested_count: 40,
            available_count: 85,
            command: "/ask".into(),
            directive: "Answer".into(),
            persona: Persona::Cicero,
            tone: Tone::Balanced,
            user_question: "Who won?".into(),
            reason: "Need earlier messages".into(),
            created_at: Instant::now(),
        };
        let tok = cache.store(req).await;
        assert_eq!(cache.peek(&tok).await.unwrap().owner_uid, 7);
        assert!(cache.take(&tok).await.is_some());
        assert!(cache.take(&tok).await.is_none());
    }
}
