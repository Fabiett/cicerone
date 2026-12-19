pub mod admin;
pub mod callbacks;
pub mod commands;
pub mod context;
pub mod handlers;
pub mod inline;

use crate::bot::context::ContextConsentCache;
use crate::bot::inline::InlineCache;
use crate::config::Config;
use crate::db::Db;
use crate::llm::LlmClient;
use crate::ratelimit::RateLimiter;
use std::sync::Arc;
use std::time::Instant;
use teloxide::prelude::*;
use teloxide::types::UserId;

pub struct AppState {
    pub config: Config,
    pub db: Db,
    pub llm: LlmClient,
    pub rate_limiter: RateLimiter,
    pub inline_cache: InlineCache,
    pub context_cache: ContextConsentCache,
    pub bot_username: String,
    pub bot_id: UserId,
    pub started_at: Instant,
}

pub async fn run_bot(bot: Bot, state: Arc<AppState>) {
    if let Err(err) = commands::register_bot_commands(&bot).await {
        tracing::warn!(error = %err, "Failed to register Telegram command menu");
    }

    // Notify configured admin ID(s) that Cicerone is online
    admin::notify_admins_online(&bot, &state).await;

    let handler = dptree::entry()
        .branch(Update::filter_message().endpoint(handlers::handle_message))
        .branch(Update::filter_callback_query().endpoint(callbacks::handle_callback))
        .branch(Update::filter_inline_query().endpoint(inline::handle_inline_query))
        .branch(Update::filter_chosen_inline_result().endpoint(inline::handle_chosen_inline_result));

    let mut dispatcher = Dispatcher::builder(bot, handler)
        .dependencies(dptree::deps![state])
        .enable_ctrlc_handler()
        .build();

    tracing::info!("Starting Telegram long-polling dispatcher");
    dispatcher.dispatch().await;
}
