use anyhow::Result;
use cicerone::bot::context::ContextConsentCache;
use cicerone::bot::inline::InlineCache;
use cicerone::bot::{run_bot, AppState};
use cicerone::config::{Config, LogFormat};
use cicerone::crypto::KeyCipher;
use cicerone::dashboard::{self, DashboardState};
use cicerone::db::Db;
use cicerone::llm::LlmClient;
use cicerone::ratelimit::RateLimiter;
use std::sync::Arc;
use std::time::{Duration, Instant};
use teloxide::prelude::*;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

#[tokio::main]
async fn main() -> Result<()> {
    let _ = dotenvy::dotenv();
    let config = Config::from_env()?;
    init_logging(config.log_format);

    let cipher = KeyCipher::new(config.master_key);
    let db = Db::connect(&config.database_url, cipher).await?;
    let llm = LlmClient::new();
    let rate_limiter = RateLimiter::new(
        config.rate_limit_user_per_min,
        config.rate_limit_chat_per_min,
    );

    let bot = Bot::new(&config.telegram_bot_token);
    let me = bot.get_me().await?;
    let bot_username = me.username().to_string();
    let bot_id = me.id;
    tracing::info!(bot_username = %bot_username, bot_id = bot_id.0, "Authenticated with Telegram");

    let started_at = Instant::now();
    let dashboard_state = Arc::new(DashboardState {
        db: db.clone(),
        started_at,
    });
    let dashboard_bind = config.dashboard_bind;
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(None);

    let app_state = Arc::new(AppState {
        config: config.clone(),
        db: db.clone(),
        llm,
        rate_limiter,
        inline_cache: InlineCache::new(),
        context_cache: ContextConsentCache::new(),
        shutdown_tx,
        bot_username,
        bot_id,
        started_at,
    });

    // Periodic background pruning of expired group messages
    let prune_db = db.clone();
    let max_age_hours = config.buffer_max_age_hours;
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(3600));
        loop {
            interval.tick().await;
            match prune_db.prune_expired_messages(max_age_hours).await {
                Ok(n) if n > 0 => tracing::info!(pruned = n, "Pruned expired buffered messages"),
                Err(err) => tracing::warn!(error = %err, "Failed periodic message prune"),
                _ => {}
            }
        }
    });

    // Spawn embedded token consumption dashboard server
    tokio::spawn(async move {
        if let Err(err) = dashboard::serve(dashboard_bind, dashboard_state).await {
            tracing::error!(error = %err, "Dashboard server exited with error");
        }
    });

    // Run Telegram long-polling bot (blocks until SIGTERM / SIGINT / admin restart)
    run_bot(bot, app_state, shutdown_rx).await;
    Ok(())
}

fn init_logging(format: LogFormat) {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("cicerone=info,teloxide=warn,tower_http=info"));

    match format {
        LogFormat::Json => {
            tracing_subscriber::registry()
                .with(filter)
                .with(tracing_subscriber::fmt::layer().json().flatten_event(true))
                .init();
        }
        LogFormat::Pretty => {
            tracing_subscriber::registry()
                .with(filter)
                .with(tracing_subscriber::fmt::layer().compact())
                .init();
        }
    }
}
