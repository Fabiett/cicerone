use anyhow::{bail, Context, Result};
use std::net::SocketAddr;

#[derive(Debug, Clone)]
pub struct Config {
    pub telegram_bot_token: String,
    pub master_key: [u8; 32],
    pub database_url: String,
    pub dashboard_bind: SocketAddr,
    pub dashboard_public_url: Option<String>,
    pub buffer_max_messages: i64,
    pub buffer_max_age_hours: i64,
    pub rate_limit_user_per_min: u32,
    pub rate_limit_chat_per_min: u32,
    pub default_daily_token_budget: i64,
    pub watch_cooldown_minutes: i64,
    pub log_format: LogFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Json,
    Pretty,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let telegram_bot_token = std::env::var("TELEGRAM_BOT_TOKEN")
            .context("TELEGRAM_BOT_TOKEN environment variable is required")?;
        if telegram_bot_token.trim().is_empty() {
            bail!("TELEGRAM_BOT_TOKEN must not be empty");
        }

        let master_key_hex = std::env::var("CICERONE_MASTER_KEY")
            .context("CICERONE_MASTER_KEY environment variable is required (64 hex chars)")?;
        let master_key = parse_master_key(&master_key_hex)?;

        let database_url = std::env::var("DATABASE_URL")
            .unwrap_or_else(|_| "sqlite:///data/cicerone.db?mode=rwc".to_string());

        let dashboard_bind_str =
            std::env::var("DASHBOARD_BIND").unwrap_or_else(|_| "0.0.0.0:8080".to_string());
        let dashboard_bind: SocketAddr = dashboard_bind_str
            .parse()
            .with_context(|| format!("Invalid DASHBOARD_BIND address: {dashboard_bind_str}"))?;

        let dashboard_public_url = std::env::var("DASHBOARD_PUBLIC_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let buffer_max_messages = env_parse("BUFFER_MAX_MESSAGES", 100i64)?.clamp(10, 500);
        let buffer_max_age_hours = env_parse("BUFFER_MAX_AGE_HOURS", 24i64)?.clamp(1, 168);
        let rate_limit_user_per_min = env_parse("RATE_LIMIT_USER_PER_MIN", 10u32)?.max(1);
        let rate_limit_chat_per_min = env_parse("RATE_LIMIT_CHAT_PER_MIN", 20u32)?.max(1);
        let default_daily_token_budget = env_parse("DEFAULT_DAILY_TOKEN_BUDGET", 0i64)?.max(0);
        let watch_cooldown_minutes = env_parse("WATCH_COOLDOWN_MINUTES", 15i64)?.max(1);

        let log_format = match std::env::var("LOG_FORMAT")
            .unwrap_or_else(|_| "json".to_string())
            .to_lowercase()
            .as_str()
        {
            "pretty" => LogFormat::Pretty,
            _ => LogFormat::Json,
        };

        Ok(Self {
            telegram_bot_token,
            master_key,
            database_url,
            dashboard_bind,
            dashboard_public_url,
            buffer_max_messages,
            buffer_max_age_hours,
            rate_limit_user_per_min,
            rate_limit_chat_per_min,
            default_daily_token_budget,
            watch_cooldown_minutes,
            log_format,
        })
    }
}

pub fn parse_master_key(hex_str: &str) -> Result<[u8; 32]> {
    let trimmed = hex_str.trim();
    let bytes = hex::decode(trimmed)
        .context("CICERONE_MASTER_KEY must be valid hexadecimal (64 hex chars = 32 bytes)")?;
    if bytes.len() != 32 {
        bail!(
            "CICERONE_MASTER_KEY must decode to exactly 32 bytes, got {}",
            bytes.len()
        );
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes);
    Ok(key)
}

fn env_parse<T: std::str::FromStr>(name: &str, default: T) -> Result<T>
where
    <T as std::str::FromStr>::Err: std::fmt::Display,
{
    match std::env::var(name) {
        Ok(val) if !val.trim().is_empty() => val
            .trim()
            .parse::<T>()
            .map_err(|e| anyhow::anyhow!("Invalid value for {name}: {e}")),
        _ => Ok(default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_master_key() {
        let hex_key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let key = parse_master_key(hex_key).unwrap();
        assert_eq!(key[0], 0x01);
        assert_eq!(key[31], 0xef);
    }

    #[test]
    fn rejects_short_master_key() {
        assert!(parse_master_key("deadbeef").is_err());
    }
}
