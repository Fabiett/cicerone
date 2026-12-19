use crate::bot::handlers::{format_int, format_user_display};
use crate::bot::AppState;
use crate::db::{DecryptedApiKey, NewErrorLog, NewUsageRecord, UserRecord};
use crate::format::{escape_html, markdown_to_telegram_html};
use crate::llm::{pricing, ChatTurn, LlmRequest, Provider, Role};
use crate::personas::{build_system_prompt, parse_inline_overrides, Persona, Tone};
use crate::prompts::{DIRECTIVE_INLINE_ASK, DIRECTIVE_INLINE_DEBATE};
use rand::RngCore;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use teloxide::payloads::{AnswerInlineQuerySetters, EditMessageTextInlineSetters};
use teloxide::prelude::*;
use teloxide::types::{
    ChosenInlineResult, InlineKeyboardButton, InlineKeyboardMarkup, InlineQuery,
    InlineQueryResult, InlineQueryResultArticle, InlineQueryResultsButton,
    InlineQueryResultsButtonKind, InputMessageContent, InputMessageContentText, ParseMode,
};
use tokio::sync::{Mutex, Notify};

#[derive(Debug, Clone)]
pub struct PendingInlineQuery {
    pub owner_uid: i64,
    pub query: String,
    pub tone: Tone,
    pub created_at: Instant,
}

#[derive(Debug, Clone)]
pub struct InlineReplyContext {
    pub chat_id: i64,
    pub replied_author: Option<String>,
    pub replied_text: Option<String>,
    pub recorded_at: Instant,
}

#[derive(Clone)]
pub struct InlineCache {
    pending: Arc<Mutex<HashMap<String, PendingInlineQuery>>>,
    claimed: Arc<Mutex<HashMap<String, Instant>>>,
    latest_query: Arc<Mutex<HashMap<i64, String>>>,
    reply_ctx: Arc<Mutex<HashMap<i64, InlineReplyContext>>>,
    reply_notify: Arc<Notify>,
}

impl Default for InlineCache {
    fn default() -> Self {
        Self::new()
    }
}

impl InlineCache {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(Mutex::new(HashMap::new())),
            claimed: Arc::new(Mutex::new(HashMap::new())),
            latest_query: Arc::new(Mutex::new(HashMap::new())),
            reply_ctx: Arc::new(Mutex::new(HashMap::new())),
            reply_notify: Arc::new(Notify::new()),
        }
    }

    /// Registers the latest inline query ID for a user (used for server-side debounce).
    pub async fn register_query(&self, user_id: i64, query_id: &str) {
        let mut map = self.latest_query.lock().await;
        if map.len() > 1000 {
            map.clear();
        }
        map.insert(user_id, query_id.to_string());
    }

    /// Returns true if `query_id` is still the newest inline query for `user_id`.
    pub async fn is_latest_query(&self, user_id: i64, query_id: &str) -> bool {
        let map = self.latest_query.lock().await;
        map.get(&user_id).map(|s| s == query_id).unwrap_or(false)
    }

    /// Records the `reply_to_message` captured from a group `via_bot` Message update
    /// so `ChosenInlineResult` can immediately see which message the user replied to.
    pub async fn record_reply_context(
        &self,
        user_id: i64,
        chat_id: i64,
        replied_author: Option<String>,
        replied_text: Option<String>,
    ) {
        let mut map = self.reply_ctx.lock().await;
        let now = Instant::now();
        if map.len() > 256 {
            map.retain(|_, v| now.duration_since(v.recorded_at) < Duration::from_secs(30));
        }
        map.insert(
            user_id,
            InlineReplyContext {
                chat_id,
                replied_author,
                replied_text,
                recorded_at: now,
            },
        );
        drop(map);
        self.reply_notify.notify_waiters();
    }

    /// Waits briefly (up to `max_wait`) for a matching `via_bot` group Message carrying
    /// `reply_to_message` from `user_id`, waking up immediately as soon as it arrives.
    pub async fn take_reply_context(
        &self,
        user_id: i64,
        max_wait: Duration,
    ) -> Option<InlineReplyContext> {
        let deadline = Instant::now() + max_wait;
        loop {
            let notified = self.reply_notify.notified();
            {
                let mut map = self.reply_ctx.lock().await;
                if let Some(ctx) = map.get(&user_id) {
                    if ctx.recorded_at.elapsed() < Duration::from_secs(10) {
                        return map.remove(&user_id);
                    }
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                let mut map = self.reply_ctx.lock().await;
                if let Some(ctx) = map.get(&user_id) {
                    if ctx.recorded_at.elapsed() < Duration::from_secs(10) {
                        return map.remove(&user_id);
                    }
                }
                return None;
            }
        }
    }

    /// Stores a short-lived pending inline query and returns an 8-char hex token.
    pub async fn store(&self, owner_uid: i64, query: String, tone: Tone) -> String {
        let mut bytes = [0u8; 4];
        rand::thread_rng().fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        let now = Instant::now();

        let mut map = self.pending.lock().await;
        // Evict stale entries (> 15 min) or keep map bounded
        if map.len() > 256 {
            map.retain(|_, v| now.duration_since(v.created_at) < Duration::from_secs(900));
        }
        if map.len() >= 1000 {
            map.clear();
        }
        map.insert(
            token.clone(),
            PendingInlineQuery {
                owner_uid,
                query,
                tone,
                created_at: now,
            },
        );
        token
    }

    pub async fn get(&self, token: &str) -> Option<PendingInlineQuery> {
        let map = self.pending.lock().await;
        map.get(token).cloned()
    }

    /// Atomically claims an `inline_message_id` so ChosenInlineResult and button fallback
    /// never execute duplicate LLM calls for the same inline message.
    pub async fn claim_inline_message(&self, inline_message_id: &str) -> bool {
        let now = Instant::now();
        let mut map = self.claimed.lock().await;
        if map.len() > 256 {
            map.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(900));
        }
        if map.contains_key(inline_message_id) {
            return false;
        }
        map.insert(inline_message_id.to_string(), now);
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InlineModeKind {
    Ask,
    Debate,
}

impl InlineModeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Debate => "debate",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "ask" => Some(Self::Ask),
            "debate" => Some(Self::Debate),
            _ => None,
        }
    }
}

/// Encodes `{token}:{persona_key}:{mode}` (<= 32 bytes).
pub fn encode_inline_id(token: &str, persona_key: &str, mode: InlineModeKind) -> String {
    format!("{token}:{persona_key}:{}", mode.as_str())
}

/// Decodes `{token}:{persona_key}:{mode}` (with optional `in:` callback prefix).
pub fn decode_inline_id(raw: &str) -> Option<(String, String, InlineModeKind)> {
    let stripped = raw.strip_prefix("in:").unwrap_or(raw);
    let mut parts = stripped.splitn(3, ':');
    let token = parts.next()?.trim();
    let persona_key = parts.next()?.trim();
    let mode = InlineModeKind::parse(parts.next()?.trim())?;
    if token.is_empty() || persona_key.is_empty() {
        return None;
    }
    Some((token.to_string(), persona_key.to_string(), mode))
}

struct InlinePreset {
    emoji: &'static str,
    title: &'static str,
    persona_key: &'static str,
    mode: InlineModeKind,
    subtitle: &'static str,
}

const PRESETS: &[InlinePreset] = &[
    InlinePreset {
        emoji: "🏛",
        title: "Ask as Cicero",
        persona_key: "cicero",
        mode: InlineModeKind::Ask,
        subtitle: "Roman orator & statesman",
    },
    InlinePreset {
        emoji: "🦉",
        title: "Ask as Plato",
        persona_key: "plato",
        mode: InlineModeKind::Ask,
        subtitle: "Socratic dialectic & allegories",
    },
    InlinePreset {
        emoji: "🛡",
        title: "Ask as Marcus Aurelius",
        persona_key: "aurelius",
        mode: InlineModeKind::Ask,
        subtitle: "Stoic calm & clarity",
    },
    InlinePreset {
        emoji: "⚖️",
        title: "Ask as Aristotle",
        persona_key: "aristotle",
        mode: InlineModeKind::Ask,
        subtitle: "Analytical Golden Mean",
    },
    InlinePreset {
        emoji: "🦊",
        title: "Ask as Machiavelli",
        persona_key: "machiavelli",
        mode: InlineModeKind::Ask,
        subtitle: "Pragmatic realpolitik",
    },
    InlinePreset {
        emoji: "💬",
        title: "Ask Neutral",
        persona_key: "neutral",
        mode: InlineModeKind::Ask,
        subtitle: "Direct, concise answer",
    },
    InlinePreset {
        emoji: "🎭",
        title: "Dialectical Debate",
        persona_key: "cicero",
        mode: InlineModeKind::Debate,
        subtitle: "Thesis · Antithesis · Synthesis",
    },
];

pub async fn handle_inline_query(
    bot: Bot,
    q: InlineQuery,
    state: Arc<AppState>,
) -> ResponseResult<()> {
    let user_id = q.from.id.0 as i64;
    let display_name = format_user_display(&q.from);
    let _ = state
        .db
        .upsert_user(user_id, q.from.username.as_deref(), &display_name)
        .await;

    // Strict BYOK gate: users without a registered API key get a direct DM setup banner
    if !state.db.has_any_api_key(user_id).await.unwrap_or(false) {
        let button = InlineQueryResultsButton {
            text: "🔐 Register your API key in DM first".to_string(),
            kind: InlineQueryResultsButtonKind::StartParameter("setup".to_string()),
        };
        let _ = bot
            .answer_inline_query(q.id, Vec::<InlineQueryResult>::new())
            .button(button)
            .cache_time(0)
            .is_personal(true)
            .await;
        return Ok(());
    }

    let raw_query = q.query.trim();
    if raw_query.chars().count() < 2 {
        // Return empty list on blank/1-char input so Telegram Web doesn't pop up over the input box
        let _ = bot
            .answer_inline_query(q.id, Vec::<InlineQueryResult>::new())
            .cache_time(0)
            .is_personal(true)
            .await;
        return Ok(());
    }

    // Server-side debounce (1.2s): cancel stale mid-typing queries to stop Telegram Web popup flicker
    state.inline_cache.register_query(user_id, &q.id).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    if !state.inline_cache.is_latest_query(user_id, &q.id).await {
        return Ok(());
    }

    let overrides = parse_inline_overrides(raw_query);
    let clean_query = if overrides.cleaned_text.trim().is_empty() {
        raw_query.to_string()
    } else {
        overrides.cleaned_text
    };
    let tone = overrides.tone.unwrap_or(Tone::Balanced);

    let token = state
        .inline_cache
        .store(user_id, clean_query.clone(), tone)
        .await;

    let preview: String = clean_query.chars().take(90).collect();
    let preferred_key = overrides.persona.as_ref().map(|p| p.key_name());

    let mut ordered_presets: Vec<&InlinePreset> = PRESETS.iter().collect();
    if let Some(pref) = preferred_key {
        ordered_presets.sort_by_key(|p| {
            if p.persona_key == pref && p.mode == InlineModeKind::Ask {
                0
            } else {
                1
            }
        });
    }

    let results: Vec<InlineQueryResult> = ordered_presets
        .into_iter()
        .map(|preset| {
            let result_id = encode_inline_id(&token, preset.persona_key, preset.mode);
            let cb_data = format!("in:{result_id}");
            let placeholder_html = format!(
                "{} <b>{}</b> — <i>composing answer…</i>\n<blockquote>{}</blockquote>",
                preset.emoji,
                escape_html(preset.title),
                escape_html(&clean_query)
            );
            // Attaching an inline keyboard guarantees Telegram provides `inline_message_id`
            // for automatic `ChosenInlineResult` editing AND serves as a fallback trigger
            // if `/setinlinefeedback` is not yet enabled in @BotFather.
            let kb = InlineKeyboardMarkup::new(vec![vec![InlineKeyboardButton::callback(
                "✨ Generate Answer",
                cb_data,
            )]]);

            let article = InlineQueryResultArticle::new(
                result_id,
                format!("{} {}", preset.emoji, preset.title),
                InputMessageContent::Text(
                    InputMessageContentText::new(placeholder_html).parse_mode(ParseMode::Html),
                ),
            )
            .description(format!("{} · {preview}", preset.subtitle))
            .reply_markup(kb);

            InlineQueryResult::Article(article)
        })
        .collect();

    if let Err(err) = bot
        .answer_inline_query(q.id, results)
        .cache_time(0)
        .is_personal(true)
        .await
    {
        tracing::warn!(error = %err, "Failed to answer inline query");
    }

    Ok(())
}

pub async fn handle_chosen_inline_result(
    bot: Bot,
    chosen: ChosenInlineResult,
    state: Arc<AppState>,
) -> ResponseResult<()> {
    let Some(inline_message_id) = chosen.inline_message_id else {
        return Ok(());
    };

    let Some((token, persona_key, mode)) = decode_inline_id(&chosen.result_id) else {
        return Ok(());
    };

    let user_id = chosen.from.id.0 as i64;
    let display_name = format_user_display(&chosen.from);
    let Ok(user) = state
        .db
        .upsert_user(user_id, chosen.from.username.as_deref(), &display_name)
        .await
    else {
        return Ok(());
    };

    let cached = state.inline_cache.get(&token).await;
    let overrides = parse_inline_overrides(chosen.query.trim());
    let query_text = cached
        .as_ref()
        .map(|c| c.query.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if overrides.cleaned_text.trim().is_empty() {
                chosen.query.trim().to_string()
            } else {
                overrides.cleaned_text
            }
        });
    let tone = cached
        .as_ref()
        .map(|c| c.tone)
        .or(overrides.tone)
        .unwrap_or(Tone::Balanced);

    fulfill_inline_generation(
        &bot,
        &state,
        &user,
        &inline_message_id,
        &persona_key,
        mode,
        tone,
        &query_text,
    )
    .await;

    Ok(())
}

/// Shared executor called by `ChosenInlineResult` (automatic when `/setinlinefeedback` is ON)
/// and by inline `CallbackQuery` (manual fallback button click).
#[allow(clippy::too_many_arguments)]
pub async fn fulfill_inline_generation(
    bot: &Bot,
    state: &Arc<AppState>,
    user: &UserRecord,
    inline_message_id: &str,
    persona_key: &str,
    mode: InlineModeKind,
    tone: Tone,
    query_text: &str,
) {
    if !state
        .inline_cache
        .claim_inline_message(inline_message_id)
        .await
    {
        return;
    }

    if query_text.trim().is_empty() {
        edit_inline_html(
            bot,
            inline_message_id,
            "❌ Inline query was empty. Please try again.",
        )
        .await;
        return;
    }

    let Some((provider, model, decrypted_key)) = resolve_inline_key(state, user).await else {
        edit_inline_html(
            bot,
            inline_message_id,
            "🔑 <b>API Key Required</b>\nRegister your personal API key via <code>/setkey</code> in private DM first.",
        )
        .await;
        return;
    };

    // Rate limit check (inline uses chat_id = 0)
    if let Err(wait_secs) = state
        .rate_limiter
        .check_and_record(user.telegram_user_id, 0)
        .await
    {
        edit_inline_html(
            bot,
            inline_message_id,
            &format!("⏳ Rate limit reached. Please wait <b>{wait_secs}s</b> before trying again."),
        )
        .await;
        return;
    }

    // Daily token budget check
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
            edit_inline_html(
                bot,
                inline_message_id,
                &format!(
                    "🛑 <b>Daily token budget reached</b> (<code>{}</code> / <code>{}</code> tokens in 24h).",
                    format_int(used_24h),
                    format_int(effective_budget)
                ),
            )
            .await;
            return;
        }
    }

    let persona = Persona::from_db(persona_key, None);
    let (command_name, directive) = match mode {
        InlineModeKind::Ask => ("/inline", DIRECTIVE_INLINE_ASK),
        InlineModeKind::Debate => ("/inline:debate", DIRECTIVE_INLINE_DEBATE),
    };

    // Wait briefly (up to 400ms; wakes immediately when `via_bot` arrives) to capture `reply_to_message`
    // in groups where Cicerone is a member.
    let reply_ctx = state
        .inline_cache
        .take_reply_context(user.telegram_user_id, Duration::from_millis(400))
        .await;

    let (effective_chat_id, llm_user_content) = match reply_ctx {
        Some(InlineReplyContext {
            chat_id,
            replied_author,
            replied_text: Some(replied),
            ..
        }) if !replied.trim().is_empty() => {
            let author = replied_author.unwrap_or_else(|| "a participant".to_string());
            let clipped: String = replied.trim().chars().take(1200).collect();
            (
                chat_id,
                format!(
                    "MESSAGE BEING REPLIED TO (from {author}):\n\"{clipped}\"\n\nUSER PROMPT:\n{query_text}"
                ),
            )
        }
        Some(InlineReplyContext { chat_id, .. }) => (chat_id, query_text.to_string()),
        None => (0, query_text.to_string()),
    };

    let req = LlmRequest {
        system_prompt: build_system_prompt(&persona, tone, directive),
        messages: vec![ChatTurn {
            role: Role::User,
            content: llm_user_content,
        }],
        temperature: 0.7,
        max_output_tokens: 900,
        json_mode: false,
    };

    let q_short: String = query_text.chars().take(240).collect();
    let header = format!("<blockquote>{}</blockquote>\n\n", escape_html(&q_short));
    let (delta_tx, mut delta_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    let edit_bot = bot.clone();
    let edit_imid = inline_message_id.to_string();
    let edit_header = header.clone();
    let editor_handle = tokio::spawn(async move {
        let mut accumulated = String::new();
        let mut last_sent_len = 0usize;
        let mut min_interval = Duration::from_millis(1500);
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
                            if last_edit.elapsed() >= min_interval && new_chars >= 28 {
                                if let Err(backoff) = push_inline_preview(&edit_bot, &edit_imid, &edit_header, &accumulated).await {
                                    if backoff {
                                        min_interval = (min_interval + Duration::from_millis(750)).min(Duration::from_secs(5));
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
                        if let Err(backoff) = push_inline_preview(&edit_bot, &edit_imid, &edit_header, &accumulated).await {
                            if backoff {
                                min_interval = (min_interval + Duration::from_millis(750)).min(Duration::from_secs(5));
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

    let _ = editor_handle.await;

    match result {
        Ok(resp) => {
            let cost = pricing::estimate_cost_usd(
                provider.as_str(),
                &model,
                resp.prompt_tokens,
                resp.completion_tokens,
            );
            let _ = state
                .db
                .record_usage(&NewUsageRecord {
                    telegram_user_id: user.telegram_user_id,
                    telegram_chat_id: effective_chat_id,
                    command: command_name.to_string(),
                    provider: provider.as_str().to_string(),
                    model: model.clone(),
                    persona: persona.key_name().to_string(),
                    prompt_tokens: resp.prompt_tokens as i64,
                    completion_tokens: resp.completion_tokens as i64,
                    total_tokens: resp.total_tokens as i64,
                    estimated_cost_usd: cost,
                    latency_ms,
                    status: "ok".to_string(),
                    error_code: None,
                })
                .await;

            let body_html = markdown_to_telegram_html(&resp.text);
            let mode_label = match mode {
                InlineModeKind::Ask => persona.display_name().to_string(),
                InlineModeKind::Debate => format!("{} · Debate", persona.display_name()),
            };
            let footer = format!("\n\n<i>— Cicerone · {}</i>", escape_html(&mode_label));

            // Keep combined HTML safely under Telegram's 4096-character single-message limit
            let max_body = 3950usize.saturating_sub(header.chars().count() + footer.chars().count());
            let final_html = if body_html.chars().count() <= max_body {
                format!("{header}{body_html}{footer}")
            } else {
                // Re-render truncated raw markdown so we never slice inside an HTML tag
                let truncated_md: String = resp.text.chars().take(max_body.saturating_sub(120)).collect();
                let safe_body = markdown_to_telegram_html(&format!("{truncated_md}…"));
                format!("{header}{safe_body}{footer}")
            };

            edit_inline_html_with_fallback(bot, inline_message_id, &final_html, &resp.text).await;
        }
        Err(err) => {
            let code = err.error_code();
            let _ = state
                .db
                .record_usage(&NewUsageRecord {
                    telegram_user_id: user.telegram_user_id,
                    telegram_chat_id: effective_chat_id,
                    command: command_name.to_string(),
                    provider: provider.as_str().to_string(),
                    model: model.clone(),
                    persona: persona.key_name().to_string(),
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
                    source: "inline".to_string(),
                    error_code: Some(code.to_string()),
                    telegram_user_id: Some(user.telegram_user_id),
                    telegram_chat_id: Some(effective_chat_id),
                    command: Some(command_name.to_string()),
                    provider: Some(provider.as_str().to_string()),
                    model: Some(model.clone()),
                    message: err.to_string(),
                })
                .await;
            let err_html = format!(
                "❌ <b>Provider error</b>\n<blockquote>{}</blockquote>",
                escape_html(&err.to_string())
            );
            edit_inline_html(bot, inline_message_id, &err_html).await;
        }
    }
}

async fn resolve_inline_key(
    state: &Arc<AppState>,
    user: &UserRecord,
) -> Option<(Provider, String, DecryptedApiKey)> {
    if let Ok(Some(key)) = state
        .db
        .get_decrypted_api_key(user.telegram_user_id, &user.active_provider)
        .await
    {
        let provider = Provider::parse(&key.provider).unwrap_or(Provider::Gemini);
        return Some((provider, user.active_model.clone(), key));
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
                return Some((provider, model, key));
            }
        }
    }
    None
}

async fn push_inline_preview(
    bot: &Bot,
    inline_message_id: &str,
    header: &str,
    accumulated: &str,
) -> Result<(), bool> {
    let trimmed = accumulated.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let preview_md: String = if trimmed.chars().count() > 3000 {
        let slice: String = trimmed.chars().take(3000).collect();
        format!("{slice}…")
    } else {
        trimmed.to_string()
    };

    let body_html = markdown_to_telegram_html(&preview_md);
    let preview_html = format!("{header}{body_html} ▍");
    let res = if preview_html.chars().count() <= 4000 {
        bot.edit_message_text_inline(inline_message_id, &preview_html)
            .parse_mode(ParseMode::Html)
            .await
    } else {
        bot.edit_message_text_inline(inline_message_id, format!("{preview_md} ▍"))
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
            let _ = bot
                .edit_message_text_inline(inline_message_id, format!("{preview_md} ▍"))
                .await;
            Err(false)
        }
    }
}

async fn edit_inline_html(bot: &Bot, inline_message_id: &str, html: &str) {
    edit_inline_html_with_fallback(bot, inline_message_id, html, html).await;
}

async fn edit_inline_html_with_fallback(
    bot: &Bot,
    inline_message_id: &str,
    html: &str,
    plain_fallback: &str,
) {
    if let Err(err) = bot
        .edit_message_text_inline(inline_message_id, html)
        .parse_mode(ParseMode::Html)
        .await
    {
        tracing::warn!(error = %err, "Inline HTML edit failed; retrying as plain text");
        let truncated: String = plain_fallback.chars().take(3950).collect();
        if let Err(fb_err) = bot
            .edit_message_text_inline(inline_message_id, truncated)
            .await
        {
            tracing::warn!(error = %fb_err, "Inline plain fallback edit also failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_decodes_inline_ids() {
        let id = encode_inline_id("a1b2c3d4", "plato", InlineModeKind::Ask);
        assert!(id.len() <= 64);
        assert_eq!(
            decode_inline_id(&id),
            Some(("a1b2c3d4".into(), "plato".into(), InlineModeKind::Ask))
        );
        assert_eq!(
            decode_inline_id(&format!("in:{id}")),
            Some(("a1b2c3d4".into(), "plato".into(), InlineModeKind::Ask))
        );
    }

    #[tokio::test]
    async fn inline_cache_stores_and_deduplicates_claims() {
        let cache = InlineCache::new();
        let tok = cache.store(42, "Why is Rust fast?".into(), Tone::Balanced).await;
        let entry = cache.get(&tok).await.unwrap();
        assert_eq!(entry.owner_uid, 42);
        assert_eq!(entry.query, "Why is Rust fast?");

        assert!(cache.claim_inline_message("imid_123").await);
        assert!(!cache.claim_inline_message("imid_123").await);

        // Debounce tracks only the latest query ID per user
        cache.register_query(42, "q1").await;
        assert!(cache.is_latest_query(42, "q1").await);
        cache.register_query(42, "q2").await;
        assert!(!cache.is_latest_query(42, "q1").await);
        assert!(cache.is_latest_query(42, "q2").await);

        // Reply context capture wakes waiter immediately
        cache
            .record_reply_context(42, -100, Some("Alice".into()), Some("Original claim".into()))
            .await;
        let ctx = cache
            .take_reply_context(42, Duration::from_millis(200))
            .await
            .unwrap();
        assert_eq!(ctx.chat_id, -100);
        assert_eq!(ctx.replied_author.as_deref(), Some("Alice"));
        assert_eq!(ctx.replied_text.as_deref(), Some("Original claim"));
    }
}
