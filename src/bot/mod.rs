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
use tokio::sync::watch;

pub struct AppState {
    pub config: Config,
    pub db: Db,
    pub llm: LlmClient,
    pub rate_limiter: RateLimiter,
    pub inline_cache: InlineCache,
    pub context_cache: ContextConsentCache,
    pub shutdown_tx: watch::Sender<Option<String>>,
    pub bot_username: String,
    pub bot_id: UserId,
    pub started_at: Instant,
}

impl AppState {
    pub fn request_shutdown(&self, reason: impl Into<String>) {
        let _ = self.shutdown_tx.send(Some(reason.into()));
    }
}

pub async fn run_bot(
    bot: Bot,
    state: Arc<AppState>,
    mut shutdown_rx: watch::Receiver<Option<String>>,
) {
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

    let mut dispatcher = Dispatcher::builder(bot.clone(), handler)
        .dependencies(dptree::deps![state.clone()])
        .build();

    let shutdown_token = dispatcher.shutdown_token();

    tracing::info!("Starting Telegram long-polling dispatcher");
    tokio::select! {
        _ = dispatcher.dispatch() => {
            tracing::info!("Telegram dispatcher exited");
        }
        reason = wait_for_shutdown_signal() => {
            tracing::info!(reason, "Shutdown signal received; stopping dispatcher and notifying admins");
            let _ = shutdown_token.shutdown();
            admin::notify_admins_offline(&bot, &state, reason).await;
        }
        reason = wait_for_admin_shutdown(&mut shutdown_rx) => {
            tracing::info!(reason = %reason, "Admin restart/shutdown requested; stopping dispatcher and notifying admins");
            let _ = shutdown_token.shutdown();
            admin::notify_admins_offline(&bot, &state, &reason).await;
        }
    }
}

async fn wait_for_admin_shutdown(rx: &mut watch::Receiver<Option<String>>) -> String {
    loop {
        if let Some(reason) = rx.borrow().clone() {
            return reason;
        }
        if rx.changed().await.is_err() {
            // Sender dropped; pend forever so other select branches drive shutdown
            std::future::pending::<()>().await;
        }
    }
}

async fn wait_for_shutdown_signal() -> &'static str {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm =
            signal(SignalKind::terminate()).expect("Failed to register SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => "SIGINT (Ctrl+C)",
            _ = sigterm.recv() => "SIGTERM (container stop/restart)",
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
        "SIGINT (Ctrl+C)"
    }
}
