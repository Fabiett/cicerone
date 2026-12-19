use crate::crypto::{mask_key_hint, KeyCipher, SecretApiKey};
use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde::Serialize;
use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
    FromRow, Row, SqlitePool,
};
use std::str::FromStr;

#[derive(Clone)]
pub struct Db {
    pool: SqlitePool,
    cipher: KeyCipher,
}

#[derive(Debug, Clone, FromRow)]
pub struct UserRecord {
    pub telegram_user_id: i64,
    pub username: Option<String>,
    pub display_name: String,
    pub active_provider: String,
    pub active_model: String,
    pub persona: String,
    pub custom_persona_prompt: Option<String>,
    pub tone: String,
    pub ignore_me: i64,
    pub daily_token_budget: i64,
}

#[derive(Debug, Clone)]
pub struct DecryptedApiKey {
    pub provider: String,
    pub api_key: SecretApiKey,
    pub custom_base_url: Option<String>,
    pub key_hint: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct ApiKeySummary {
    pub provider: String,
    pub key_hint: String,
    pub custom_base_url: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct ChatRecord {
    pub telegram_chat_id: i64,
    pub chat_type: String,
    pub title: Option<String>,
    pub persona: String,
    pub custom_persona_prompt: Option<String>,
    pub tone: String,
    pub watch_enabled: i64,
    pub watch_enabled_by: Option<i64>,
    pub watch_expires_at: Option<String>,
    pub last_watch_nudge_at: Option<String>,
    pub max_buffer_messages: i64,
    pub chat_active: i64,
    pub chat_started_by: Option<i64>,
    pub context_mode: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct UserGroupSummary {
    pub telegram_chat_id: i64,
    pub title: String,
    pub buffered_count: i64,
}

#[derive(Debug, Clone)]
pub struct AdminSystemStats {
    pub total_users: i64,
    pub users_with_keys: i64,
    pub total_chats: i64,
    pub group_chats: i64,
    pub active_chat_sessions: i64,
    pub active_watch_chats: i64,
    pub buffered_messages: i64,
    pub requests_24h: i64,
    pub errors_24h: i64,
    pub tokens_24h: i64,
    pub cost_24h_usd: f64,
    pub tokens_all_time: i64,
    pub cost_all_time_usd: f64,
}

#[derive(Debug, Clone)]
pub struct AdminUserRow {
    pub telegram_user_id: i64,
    pub display_name: String,
    pub username: Option<String>,
    pub key_count: i64,
    pub active_provider: String,
    pub active_model: String,
    pub total_tokens: i64,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone)]
pub struct AdminChatRow {
    pub telegram_chat_id: i64,
    pub chat_type: String,
    pub title: Option<String>,
    pub persona: String,
    pub context_mode: String,
    pub chat_active: i64,
    pub watch_enabled: i64,
    pub buffered_count: i64,
}

#[derive(Debug, Clone)]
pub struct NewErrorLog {
    pub level: String,
    pub source: String,
    pub error_code: Option<String>,
    pub telegram_user_id: Option<i64>,
    pub telegram_chat_id: Option<i64>,
    pub command: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorLogRow {
    pub id: i64,
    pub created_at: String,
    pub level: String,
    pub source: String,
    pub error_code: Option<String>,
    pub telegram_user_id: Option<i64>,
    pub user_display: Option<String>,
    pub user_username: Option<String>,
    pub telegram_chat_id: Option<i64>,
    pub chat_title: Option<String>,
    pub command: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, FromRow)]
pub struct BufferedMessage {
    pub id: i64,
    pub telegram_chat_id: i64,
    pub telegram_message_id: i64,
    pub telegram_user_id: i64,
    pub author_display: String,
    pub author_username: Option<String>,
    pub reply_to_message_id: Option<i64>,
    pub content: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewUsageRecord {
    pub telegram_user_id: i64,
    pub telegram_chat_id: i64,
    pub command: String,
    pub provider: String,
    pub model: String,
    pub persona: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub estimated_cost_usd: f64,
    pub latency_ms: i64,
    pub status: String,
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UsageBucket {
    pub requests: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct UserUsageReport {
    pub telegram_user_id: i64,
    pub display_name: String,
    pub username: Option<String>,
    pub last_24h: UsageBucket,
    pub last_7d: UsageBucket,
    pub last_30d: UsageBucket,
    pub all_time: UsageBucket,
    pub current_chat: Option<UsageBucket>,
    pub by_model: Vec<BreakdownRow>,
    pub by_command: Vec<BreakdownRow>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UserLeaderboardRow {
    pub telegram_user_id: i64,
    pub display_name: String,
    pub username: Option<String>,
    pub requests: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DashboardOverview {
    pub total_requests: i64,
    pub error_requests: i64,
    pub error_rate_pct: f64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub estimated_cost_usd: f64,
    pub active_users: i64,
    pub active_chats: i64,
    pub avg_latency_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TimeSeriesPoint {
    pub bucket: String,
    pub requests: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BreakdownRow {
    pub key: String,
    pub label: String,
    pub sublabel: Option<String>,
    pub requests: i64,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecentCallRow {
    pub id: i64,
    pub created_at: String,
    pub telegram_user_id: i64,
    pub user_display: String,
    pub user_username: Option<String>,
    pub telegram_chat_id: i64,
    pub chat_title: Option<String>,
    pub command: String,
    pub provider: String,
    pub model: String,
    pub persona: String,
    pub prompt_tokens: i64,
    pub completion_tokens: i64,
    pub total_tokens: i64,
    pub estimated_cost_usd: f64,
    pub latency_ms: i64,
    pub status: String,
    pub error_code: Option<String>,
}

impl Db {
    pub async fn connect(database_url: &str, cipher: KeyCipher) -> Result<Self> {
        let options = SqliteConnectOptions::from_str(database_url)
            .with_context(|| format!("Invalid SQLite DATABASE_URL: {database_url}"))?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .foreign_keys(true)
            .busy_timeout(std::time::Duration::from_secs(5));

        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await
            .context("Failed to connect to SQLite database")?;

        sqlx::migrate!("./migrations")
            .run(&pool)
            .await
            .context("Failed to run SQLite migrations")?;

        Ok(Self { pool, cipher })
    }

    pub async fn health_check(&self) -> Result<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    pub async fn upsert_user(
        &self,
        telegram_user_id: i64,
        username: Option<&str>,
        display_name: &str,
    ) -> Result<UserRecord> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO users (telegram_user_id, username, display_name, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?4)
            ON CONFLICT(telegram_user_id) DO UPDATE SET
                username = COALESCE(excluded.username, users.username),
                display_name = excluded.display_name,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(telegram_user_id)
        .bind(username)
        .bind(display_name)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        self.get_user(telegram_user_id)
            .await?
            .context("User missing immediately after upsert")
    }

    pub async fn get_user(&self, telegram_user_id: i64) -> Result<Option<UserRecord>> {
        let row = sqlx::query_as::<_, UserRecord>(
            r#"
            SELECT telegram_user_id, username, display_name, active_provider, active_model,
                   persona, custom_persona_prompt, tone, ignore_me, daily_token_budget
            FROM users
            WHERE telegram_user_id = ?1
            "#,
        )
        .bind(telegram_user_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn find_user_by_username(&self, username: &str) -> Result<Option<UserRecord>> {
        let clean = username.trim().trim_start_matches('@').to_lowercase();
        if clean.is_empty() {
            return Ok(None);
        }
        let row = sqlx::query_as::<_, UserRecord>(
            r#"
            SELECT telegram_user_id, username, display_name, active_provider, active_model,
                   persona, custom_persona_prompt, tone, ignore_me, daily_token_budget
            FROM users
            WHERE LOWER(username) = ?1
            LIMIT 1
            "#,
        )
        .bind(clean)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn set_api_key(
        &self,
        telegram_user_id: i64,
        provider: &str,
        raw_api_key: &str,
        custom_base_url: Option<&str>,
        default_model: &str,
    ) -> Result<String> {
        let provider_lc = provider.to_lowercase();
        let (ciphertext, nonce) = self
            .cipher
            .encrypt(telegram_user_id, &provider_lc, raw_api_key)?;
        let hint = mask_key_hint(raw_api_key);
        let now = Utc::now().to_rfc3339();

        sqlx::query(
            r#"
            INSERT INTO api_keys (telegram_user_id, provider, ciphertext, nonce, custom_base_url, key_hint, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(telegram_user_id, provider) DO UPDATE SET
                ciphertext = excluded.ciphertext,
                nonce = excluded.nonce,
                custom_base_url = excluded.custom_base_url,
                key_hint = excluded.key_hint,
                updated_at = excluded.updated_at
            "#,
        )
        .bind(telegram_user_id)
        .bind(&provider_lc)
        .bind(&ciphertext)
        .bind(&nonce)
        .bind(custom_base_url)
        .bind(&hint)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        // Automatically switch active provider/model to the newly configured provider
        sqlx::query(
            r#"
            UPDATE users
            SET active_provider = ?2, active_model = ?3, updated_at = ?4
            WHERE telegram_user_id = ?1
            "#,
        )
        .bind(telegram_user_id)
        .bind(&provider_lc)
        .bind(default_model)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        Ok(hint)
    }

    pub async fn delete_api_key(
        &self,
        telegram_user_id: i64,
        provider: Option<&str>,
    ) -> Result<u64> {
        let res = match provider {
            Some(p) => {
                sqlx::query(
                    "DELETE FROM api_keys WHERE telegram_user_id = ?1 AND provider = ?2",
                )
                .bind(telegram_user_id)
                .bind(p.to_lowercase())
                .execute(&self.pool)
                .await?
            }
            None => {
                sqlx::query("DELETE FROM api_keys WHERE telegram_user_id = ?1")
                    .bind(telegram_user_id)
                    .execute(&self.pool)
                    .await?
            }
        };
        Ok(res.rows_affected())
    }

    pub async fn has_any_api_key(&self, telegram_user_id: i64) -> Result<bool> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM api_keys WHERE telegram_user_id = ?1",
        )
        .bind(telegram_user_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(count > 0)
    }

    pub async fn list_user_api_keys(&self, telegram_user_id: i64) -> Result<Vec<ApiKeySummary>> {
        let rows = sqlx::query_as::<_, ApiKeySummary>(
            r#"
            SELECT provider, key_hint, custom_base_url, updated_at
            FROM api_keys
            WHERE telegram_user_id = ?1
            ORDER BY provider ASC
            "#,
        )
        .bind(telegram_user_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn get_decrypted_api_key(
        &self,
        telegram_user_id: i64,
        provider: &str,
    ) -> Result<Option<DecryptedApiKey>> {
        let provider_lc = provider.to_lowercase();
        let row = sqlx::query(
            r#"
            SELECT ciphertext, nonce, custom_base_url, key_hint
            FROM api_keys
            WHERE telegram_user_id = ?1 AND provider = ?2
            "#,
        )
        .bind(telegram_user_id)
        .bind(&provider_lc)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };

        let ciphertext: Vec<u8> = row.get("ciphertext");
        let nonce: Vec<u8> = row.get("nonce");
        let custom_base_url: Option<String> = row.get("custom_base_url");
        let key_hint: String = row.get("key_hint");

        let api_key = self
            .cipher
            .decrypt(telegram_user_id, &provider_lc, &ciphertext, &nonce)?;

        Ok(Some(DecryptedApiKey {
            provider: provider_lc,
            api_key,
            custom_base_url,
            key_hint,
        }))
    }

    pub async fn set_user_provider_model(
        &self,
        telegram_user_id: i64,
        provider: &str,
        model: &str,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE users
            SET active_provider = ?2, active_model = ?3, updated_at = ?4
            WHERE telegram_user_id = ?1
            "#,
        )
        .bind(telegram_user_id)
        .bind(provider.to_lowercase())
        .bind(model)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_user_budget(&self, telegram_user_id: i64, daily_budget: i64) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE users SET daily_token_budget = ?2, updated_at = ?3 WHERE telegram_user_id = ?1",
        )
        .bind(telegram_user_id)
        .bind(daily_budget.max(0))
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn toggle_ignore_me(&self, telegram_user_id: i64) -> Result<bool> {
        let current: i64 =
            sqlx::query_scalar("SELECT ignore_me FROM users WHERE telegram_user_id = ?1")
                .bind(telegram_user_id)
                .fetch_optional(&self.pool)
                .await?
                .unwrap_or(0);
        let next = if current == 0 { 1 } else { 0 };
        let now = Utc::now().to_rfc3339();

        sqlx::query("UPDATE users SET ignore_me = ?2, updated_at = ?3 WHERE telegram_user_id = ?1")
            .bind(telegram_user_id)
            .bind(next)
            .bind(&now)
            .execute(&self.pool)
            .await?;

        if next == 1 {
            self.purge_user_messages(telegram_user_id).await?;
        }

        Ok(next == 1)
    }

    pub async fn is_user_ignored(&self, telegram_user_id: i64) -> Result<bool> {
        let val: Option<i64> =
            sqlx::query_scalar("SELECT ignore_me FROM users WHERE telegram_user_id = ?1")
                .bind(telegram_user_id)
                .fetch_optional(&self.pool)
                .await?;
        Ok(val.unwrap_or(0) != 0)
    }

    pub async fn upsert_chat(
        &self,
        telegram_chat_id: i64,
        chat_type: &str,
        title: Option<&str>,
        default_max_buffer: i64,
    ) -> Result<ChatRecord> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO chats (telegram_chat_id, chat_type, title, max_buffer_messages, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5)
            ON CONFLICT(telegram_chat_id) DO UPDATE SET
                chat_type = excluded.chat_type,
                title = COALESCE(excluded.title, chats.title),
                updated_at = excluded.updated_at
            "#,
        )
        .bind(telegram_chat_id)
        .bind(chat_type)
        .bind(title)
        .bind(default_max_buffer)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        self.get_chat(telegram_chat_id)
            .await?
            .context("Chat missing immediately after upsert")
    }

    pub async fn get_chat(&self, telegram_chat_id: i64) -> Result<Option<ChatRecord>> {
        let row = sqlx::query_as::<_, ChatRecord>(
            r#"
            SELECT telegram_chat_id, chat_type, title, persona, custom_persona_prompt, tone,
                   watch_enabled, watch_enabled_by, watch_expires_at, last_watch_nudge_at,
                   max_buffer_messages, chat_active, chat_started_by, context_mode
            FROM chats
            WHERE telegram_chat_id = ?1
            "#,
        )
        .bind(telegram_chat_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    pub async fn set_chat_context_mode(
        &self,
        telegram_chat_id: i64,
        mode: &str,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE chats SET context_mode = ?2, updated_at = ?3 WHERE telegram_chat_id = ?1")
            .bind(telegram_chat_id)
            .bind(mode)
            .bind(&now)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn count_buffered_messages(
        &self,
        telegram_chat_id: i64,
        max_age_hours: i64,
    ) -> Result<i64> {
        let cutoff = (Utc::now() - Duration::hours(max_age_hours)).to_rfc3339();
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM group_messages WHERE telegram_chat_id = ?1 AND created_at >= ?2",
        )
        .bind(telegram_chat_id)
        .bind(&cutoff)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }

    /// Lists group chats where this user has buffered activity (titles + counts only, never message text).
    pub async fn list_user_known_groups(
        &self,
        telegram_user_id: i64,
        max_age_hours: i64,
    ) -> Result<Vec<UserGroupSummary>> {
        let cutoff = (Utc::now() - Duration::hours(max_age_hours)).to_rfc3339();
        let rows = sqlx::query_as::<_, UserGroupSummary>(
            r#"
            SELECT
                c.telegram_chat_id AS telegram_chat_id,
                COALESCE(c.title, CAST(c.telegram_chat_id AS TEXT)) AS title,
                COUNT(all_m.id) AS buffered_count
            FROM chats c
            INNER JOIN group_messages all_m
                ON all_m.telegram_chat_id = c.telegram_chat_id
               AND all_m.created_at >= ?2
            WHERE c.chat_type IN ('group', 'supergroup')
              AND EXISTS (
                  SELECT 1 FROM group_messages um
                  WHERE um.telegram_chat_id = c.telegram_chat_id
                    AND um.telegram_user_id = ?1
              )
            GROUP BY c.telegram_chat_id
            HAVING buffered_count > 0
            ORDER BY MAX(all_m.created_at) DESC
            LIMIT 10
            "#,
        )
        .bind(telegram_user_id)
        .bind(&cutoff)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn set_chat_active(
        &self,
        telegram_chat_id: i64,
        active: bool,
        started_by: Option<i64>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE chats
            SET chat_active = ?2,
                chat_started_by = ?3,
                updated_at = ?4
            WHERE telegram_chat_id = ?1
            "#,
        )
        .bind(telegram_chat_id)
        .bind(if active { 1i64 } else { 0i64 })
        .bind(started_by)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_chat_persona(
        &self,
        telegram_chat_id: i64,
        persona: &str,
        custom_prompt: Option<&str>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            UPDATE chats
            SET persona = ?2, custom_persona_prompt = ?3, updated_at = ?4
            WHERE telegram_chat_id = ?1
            "#,
        )
        .bind(telegram_chat_id)
        .bind(persona)
        .bind(custom_prompt)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn set_chat_tone(&self, telegram_chat_id: i64, tone: &str) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query("UPDATE chats SET tone = ?2, updated_at = ?3 WHERE telegram_chat_id = ?1")
            .bind(telegram_chat_id)
            .bind(tone)
            .bind(&now)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_chat_watch(
        &self,
        telegram_chat_id: i64,
        enabled: bool,
        enabled_by: Option<i64>,
        expires_at: Option<DateTime<Utc>>,
    ) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let exp_str = expires_at.map(|d| d.to_rfc3339());
        sqlx::query(
            r#"
            UPDATE chats
            SET watch_enabled = ?2,
                watch_enabled_by = ?3,
                watch_expires_at = ?4,
                updated_at = ?5
            WHERE telegram_chat_id = ?1
            "#,
        )
        .bind(telegram_chat_id)
        .bind(if enabled { 1i64 } else { 0i64 })
        .bind(enabled_by)
        .bind(exp_str)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn record_watch_nudge(&self, telegram_chat_id: i64) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            "UPDATE chats SET last_watch_nudge_at = ?2, updated_at = ?2 WHERE telegram_chat_id = ?1",
        )
        .bind(telegram_chat_id)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn push_buffered_message(
        &self,
        telegram_chat_id: i64,
        telegram_message_id: i64,
        telegram_user_id: i64,
        author_display: &str,
        author_username: Option<&str>,
        reply_to_message_id: Option<i64>,
        content: &str,
        max_messages: i64,
        max_age_hours: i64,
    ) -> Result<()> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let cutoff = (now - Duration::hours(max_age_hours)).to_rfc3339();

        sqlx::query(
            r#"
            INSERT INTO group_messages (
                telegram_chat_id, telegram_message_id, telegram_user_id,
                author_display, author_username, reply_to_message_id, content, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#,
        )
        .bind(telegram_chat_id)
        .bind(telegram_message_id)
        .bind(telegram_user_id)
        .bind(author_display)
        .bind(author_username)
        .bind(reply_to_message_id)
        .bind(content)
        .bind(&now_str)
        .execute(&self.pool)
        .await?;

        // Prune messages older than max_age_hours
        sqlx::query(
            "DELETE FROM group_messages WHERE telegram_chat_id = ?1 AND created_at < ?2",
        )
        .bind(telegram_chat_id)
        .bind(&cutoff)
        .execute(&self.pool)
        .await?;

        // Prune excess messages beyond rolling max_messages cap
        sqlx::query(
            r#"
            DELETE FROM group_messages
            WHERE telegram_chat_id = ?1
              AND id NOT IN (
                  SELECT id FROM group_messages
                  WHERE telegram_chat_id = ?1
                  ORDER BY id DESC
                  LIMIT ?2
              )
            "#,
        )
        .bind(telegram_chat_id)
        .bind(max_messages)
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn get_recent_messages(
        &self,
        telegram_chat_id: i64,
        limit: i64,
        max_age_hours: i64,
    ) -> Result<Vec<BufferedMessage>> {
        let cutoff = (Utc::now() - Duration::hours(max_age_hours)).to_rfc3339();
        let mut rows = sqlx::query_as::<_, BufferedMessage>(
            r#"
            SELECT id, telegram_chat_id, telegram_message_id, telegram_user_id,
                   author_display, author_username, reply_to_message_id, content, created_at
            FROM group_messages
            WHERE telegram_chat_id = ?1 AND created_at >= ?2
            ORDER BY id DESC
            LIMIT ?3
            "#,
        )
        .bind(telegram_chat_id)
        .bind(&cutoff)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.reverse();
        Ok(rows)
    }

    pub async fn get_recent_messages_since(
        &self,
        telegram_chat_id: i64,
        since: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<BufferedMessage>> {
        let since_str = since.to_rfc3339();
        let mut rows = sqlx::query_as::<_, BufferedMessage>(
            r#"
            SELECT id, telegram_chat_id, telegram_message_id, telegram_user_id,
                   author_display, author_username, reply_to_message_id, content, created_at
            FROM group_messages
            WHERE telegram_chat_id = ?1 AND created_at >= ?2
            ORDER BY id DESC
            LIMIT ?3
            "#,
        )
        .bind(telegram_chat_id)
        .bind(&since_str)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        rows.reverse();
        Ok(rows)
    }

    pub async fn purge_chat_messages(&self, telegram_chat_id: i64) -> Result<u64> {
        let res = sqlx::query("DELETE FROM group_messages WHERE telegram_chat_id = ?1")
            .bind(telegram_chat_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub async fn purge_user_messages(&self, telegram_user_id: i64) -> Result<u64> {
        let res = sqlx::query("DELETE FROM group_messages WHERE telegram_user_id = ?1")
            .bind(telegram_user_id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub async fn prune_expired_messages(&self, max_age_hours: i64) -> Result<u64> {
        let cutoff = (Utc::now() - Duration::hours(max_age_hours)).to_rfc3339();
        let res = sqlx::query("DELETE FROM group_messages WHERE created_at < ?1")
            .bind(&cutoff)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub async fn get_admin_system_stats(&self, max_age_hours: i64) -> Result<AdminSystemStats> {
        let msg_cutoff = (Utc::now() - Duration::hours(max_age_hours)).to_rfc3339();
        let usage_cutoff = (Utc::now() - Duration::hours(24)).to_rfc3339();

        let total_users: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM users")
            .fetch_one(&self.pool)
            .await?;
        let users_with_keys: i64 =
            sqlx::query_scalar("SELECT COUNT(DISTINCT telegram_user_id) FROM api_keys")
                .fetch_one(&self.pool)
                .await?;
        let total_chats: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM chats")
            .fetch_one(&self.pool)
            .await?;
        let group_chats: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM chats WHERE chat_type IN ('group', 'supergroup')",
        )
        .fetch_one(&self.pool)
        .await?;
        let active_chat_sessions: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM chats WHERE chat_active != 0")
                .fetch_one(&self.pool)
                .await?;
        let active_watch_chats: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM chats WHERE watch_enabled != 0")
                .fetch_one(&self.pool)
                .await?;
        let buffered_messages: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM group_messages WHERE created_at >= ?1")
                .bind(&msg_cutoff)
                .fetch_one(&self.pool)
                .await?;

        let u24 = sqlx::query(
            r#"
            SELECT
                COUNT(*) AS requests,
                COALESCE(SUM(CASE WHEN status != 'ok' THEN 1 ELSE 0 END), 0) AS errors,
                COALESCE(SUM(total_tokens), 0) AS tokens,
                COALESCE(SUM(estimated_cost_usd), 0.0) AS cost
            FROM token_usage
            WHERE created_at >= ?1
            "#,
        )
        .bind(&usage_cutoff)
        .fetch_one(&self.pool)
        .await?;

        let uall = sqlx::query(
            r#"
            SELECT
                COALESCE(SUM(total_tokens), 0) AS tokens,
                COALESCE(SUM(estimated_cost_usd), 0.0) AS cost
            FROM token_usage
            WHERE status = 'ok'
            "#,
        )
        .fetch_one(&self.pool)
        .await?;

        Ok(AdminSystemStats {
            total_users,
            users_with_keys,
            total_chats,
            group_chats,
            active_chat_sessions,
            active_watch_chats,
            buffered_messages,
            requests_24h: u24.get("requests"),
            errors_24h: u24.get("errors"),
            tokens_24h: u24.get("tokens"),
            cost_24h_usd: u24.get("cost"),
            tokens_all_time: uall.get("tokens"),
            cost_all_time_usd: uall.get("cost"),
        })
    }

    pub async fn list_admin_users(&self, limit: i64) -> Result<Vec<AdminUserRow>> {
        let rows = sqlx::query(
            r#"
            SELECT
                u.telegram_user_id,
                u.display_name,
                u.username,
                (SELECT COUNT(*) FROM api_keys k WHERE k.telegram_user_id = u.telegram_user_id) AS key_count,
                u.active_provider,
                u.active_model,
                COALESCE((SELECT SUM(t.total_tokens) FROM token_usage t WHERE t.telegram_user_id = u.telegram_user_id AND t.status = 'ok'), 0) AS total_tokens,
                COALESCE((SELECT SUM(t.estimated_cost_usd) FROM token_usage t WHERE t.telegram_user_id = u.telegram_user_id AND t.status = 'ok'), 0.0) AS estimated_cost_usd
            FROM users u
            ORDER BY total_tokens DESC, key_count DESC, u.updated_at DESC
            LIMIT ?1
            "#,
        )
        .bind(limit.clamp(1, 50))
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| AdminUserRow {
                telegram_user_id: r.get("telegram_user_id"),
                display_name: r.get("display_name"),
                username: r.get("username"),
                key_count: r.get("key_count"),
                active_provider: r.get("active_provider"),
                active_model: r.get("active_model"),
                total_tokens: r.get("total_tokens"),
                estimated_cost_usd: r.get("estimated_cost_usd"),
            })
            .collect())
    }

    pub async fn list_admin_chats(
        &self,
        max_age_hours: i64,
        limit: i64,
    ) -> Result<Vec<AdminChatRow>> {
        let cutoff = (Utc::now() - Duration::hours(max_age_hours)).to_rfc3339();
        let rows = sqlx::query(
            r#"
            SELECT
                c.telegram_chat_id,
                c.chat_type,
                c.title,
                c.persona,
                c.context_mode,
                c.chat_active,
                c.watch_enabled,
                (SELECT COUNT(*) FROM group_messages gm WHERE gm.telegram_chat_id = c.telegram_chat_id AND gm.created_at >= ?1) AS buffered_count
            FROM chats c
            ORDER BY c.chat_active DESC, c.watch_enabled DESC, buffered_count DESC, c.updated_at DESC
            LIMIT ?2
            "#,
        )
        .bind(&cutoff)
        .bind(limit.clamp(1, 50))
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| AdminChatRow {
                telegram_chat_id: r.get("telegram_chat_id"),
                chat_type: r.get("chat_type"),
                title: r.get("title"),
                persona: r.get("persona"),
                context_mode: r.get("context_mode"),
                chat_active: r.get("chat_active"),
                watch_enabled: r.get("watch_enabled"),
                buffered_count: r.get("buffered_count"),
            })
            .collect())
    }

    pub async fn stop_all_chat_sessions(&self) -> Result<u64> {
        let now = Utc::now().to_rfc3339();
        let res = sqlx::query(
            "UPDATE chats SET chat_active = 0, chat_started_by = NULL, updated_at = ?1 WHERE chat_active != 0",
        )
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    pub async fn disable_all_watch_modes(&self) -> Result<u64> {
        let now = Utc::now().to_rfc3339();
        let res = sqlx::query(
            "UPDATE chats SET watch_enabled = 0, watch_enabled_by = NULL, watch_expires_at = NULL, updated_at = ?1 WHERE watch_enabled != 0",
        )
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    pub async fn list_group_chat_ids(&self) -> Result<Vec<i64>> {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT telegram_chat_id FROM chats WHERE chat_type IN ('group', 'supergroup')",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(ids)
    }

    pub async fn record_error_log(&self, entry: &NewErrorLog) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        let bounded_msg: String = entry.message.chars().take(1500).collect();

        sqlx::query(
            r#"
            INSERT INTO error_logs (
                level, source, error_code, telegram_user_id, telegram_chat_id,
                command, provider, model, message, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            "#,
        )
        .bind(&entry.level)
        .bind(&entry.source)
        .bind(&entry.error_code)
        .bind(entry.telegram_user_id)
        .bind(entry.telegram_chat_id)
        .bind(&entry.command)
        .bind(&entry.provider)
        .bind(&entry.model)
        .bind(&bounded_msg)
        .bind(&now)
        .execute(&self.pool)
        .await?;

        // Keep table bounded to the 500 most recent error logs
        sqlx::query(
            r#"
            DELETE FROM error_logs
            WHERE id NOT IN (
                SELECT id FROM error_logs ORDER BY id DESC LIMIT 500
            )
            "#,
        )
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    pub async fn list_error_logs(&self, limit: i64, offset: i64) -> Result<Vec<ErrorLogRow>> {
        let rows = sqlx::query(
            r#"
            SELECT
                e.id,
                e.created_at,
                e.level,
                e.source,
                e.error_code,
                e.telegram_user_id,
                u.display_name AS user_display,
                u.username AS user_username,
                e.telegram_chat_id,
                c.title AS chat_title,
                e.command,
                e.provider,
                e.model,
                e.message
            FROM error_logs e
            LEFT JOIN users u ON u.telegram_user_id = e.telegram_user_id
            LEFT JOIN chats c ON c.telegram_chat_id = e.telegram_chat_id
            ORDER BY e.id DESC
            LIMIT ?1 OFFSET ?2
            "#,
        )
        .bind(limit.clamp(1, 200))
        .bind(offset.max(0))
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| ErrorLogRow {
                id: r.get("id"),
                created_at: r.get("created_at"),
                level: r.get("level"),
                source: r.get("source"),
                error_code: r.get("error_code"),
                telegram_user_id: r.get("telegram_user_id"),
                user_display: r.get("user_display"),
                user_username: r.get("user_username"),
                telegram_chat_id: r.get("telegram_chat_id"),
                chat_title: r.get("chat_title"),
                command: r.get("command"),
                provider: r.get("provider"),
                model: r.get("model"),
                message: r.get("message"),
            })
            .collect())
    }

    pub async fn clear_error_logs(&self) -> Result<u64> {
        let res = sqlx::query("DELETE FROM error_logs")
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    pub async fn record_usage(&self, rec: &NewUsageRecord) -> Result<()> {
        let now = Utc::now().to_rfc3339();
        sqlx::query(
            r#"
            INSERT INTO token_usage (
                telegram_user_id, telegram_chat_id, command, provider, model, persona,
                prompt_tokens, completion_tokens, total_tokens, estimated_cost_usd,
                latency_ms, status, error_code, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
            "#,
        )
        .bind(rec.telegram_user_id)
        .bind(rec.telegram_chat_id)
        .bind(&rec.command)
        .bind(&rec.provider)
        .bind(&rec.model)
        .bind(&rec.persona)
        .bind(rec.prompt_tokens)
        .bind(rec.completion_tokens)
        .bind(rec.total_tokens)
        .bind(rec.estimated_cost_usd)
        .bind(rec.latency_ms)
        .bind(&rec.status)
        .bind(&rec.error_code)
        .bind(&now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_user_daily_tokens(&self, telegram_user_id: i64) -> Result<i64> {
        let cutoff = (Utc::now() - Duration::hours(24)).to_rfc3339();
        let total: i64 = sqlx::query_scalar(
            r#"
            SELECT COALESCE(SUM(total_tokens), 0)
            FROM token_usage
            WHERE telegram_user_id = ?1 AND created_at >= ?2 AND status = 'ok'
            "#,
        )
        .bind(telegram_user_id)
        .bind(&cutoff)
        .fetch_one(&self.pool)
        .await?;
        Ok(total)
    }

    async fn fetch_user_bucket(
        &self,
        telegram_user_id: i64,
        since: Option<String>,
        chat_id: Option<i64>,
    ) -> Result<UsageBucket> {
        let row = sqlx::query(
            r#"
            SELECT
                COUNT(*) AS requests,
                COALESCE(SUM(prompt_tokens), 0) AS prompt_tokens,
                COALESCE(SUM(completion_tokens), 0) AS completion_tokens,
                COALESCE(SUM(total_tokens), 0) AS total_tokens,
                COALESCE(SUM(estimated_cost_usd), 0.0) AS estimated_cost_usd
            FROM token_usage
            WHERE telegram_user_id = ?1
              AND status = 'ok'
              AND (?2 IS NULL OR created_at >= ?2)
              AND (?3 IS NULL OR telegram_chat_id = ?3)
            "#,
        )
        .bind(telegram_user_id)
        .bind(since)
        .bind(chat_id)
        .fetch_one(&self.pool)
        .await?;

        Ok(UsageBucket {
            requests: row.get("requests"),
            prompt_tokens: row.get("prompt_tokens"),
            completion_tokens: row.get("completion_tokens"),
            total_tokens: row.get("total_tokens"),
            estimated_cost_usd: row.get("estimated_cost_usd"),
        })
    }

    pub async fn get_user_usage_report(
        &self,
        telegram_user_id: i64,
        current_chat_id: Option<i64>,
    ) -> Result<Option<UserUsageReport>> {
        let Some(user) = self.get_user(telegram_user_id).await? else {
            return Ok(None);
        };

        let now = Utc::now();
        let last_24h = self
            .fetch_user_bucket(
                telegram_user_id,
                Some((now - Duration::hours(24)).to_rfc3339()),
                None,
            )
            .await?;
        let last_7d = self
            .fetch_user_bucket(
                telegram_user_id,
                Some((now - Duration::days(7)).to_rfc3339()),
                None,
            )
            .await?;
        let last_30d = self
            .fetch_user_bucket(
                telegram_user_id,
                Some((now - Duration::days(30)).to_rfc3339()),
                None,
            )
            .await?;
        let all_time = self.fetch_user_bucket(telegram_user_id, None, None).await?;
        let current_chat = match current_chat_id {
            Some(cid) => Some(self.fetch_user_bucket(telegram_user_id, None, Some(cid)).await?),
            None => None,
        };

        let model_rows = sqlx::query(
            r#"
            SELECT
                provider || '/' || model AS key,
                model AS label,
                provider AS sublabel,
                COUNT(*) AS requests,
                COALESCE(SUM(prompt_tokens), 0) AS prompt_tokens,
                COALESCE(SUM(completion_tokens), 0) AS completion_tokens,
                COALESCE(SUM(total_tokens), 0) AS total_tokens,
                COALESCE(SUM(estimated_cost_usd), 0.0) AS estimated_cost_usd
            FROM token_usage
            WHERE telegram_user_id = ?1 AND status = 'ok'
            GROUP BY provider, model
            ORDER BY total_tokens DESC
            LIMIT 5
            "#,
        )
        .bind(telegram_user_id)
        .fetch_all(&self.pool)
        .await?;

        let by_model = model_rows
            .into_iter()
            .map(|r| BreakdownRow {
                key: r.get("key"),
                label: r.get("label"),
                sublabel: r.get("sublabel"),
                requests: r.get("requests"),
                prompt_tokens: r.get("prompt_tokens"),
                completion_tokens: r.get("completion_tokens"),
                total_tokens: r.get("total_tokens"),
                estimated_cost_usd: r.get("estimated_cost_usd"),
            })
            .collect();

        let cmd_rows = sqlx::query(
            r#"
            SELECT
                command AS key,
                command AS label,
                COUNT(*) AS requests,
                COALESCE(SUM(prompt_tokens), 0) AS prompt_tokens,
                COALESCE(SUM(completion_tokens), 0) AS completion_tokens,
                COALESCE(SUM(total_tokens), 0) AS total_tokens,
                COALESCE(SUM(estimated_cost_usd), 0.0) AS estimated_cost_usd
            FROM token_usage
            WHERE telegram_user_id = ?1 AND status = 'ok'
            GROUP BY command
            ORDER BY total_tokens DESC
            LIMIT 6
            "#,
        )
        .bind(telegram_user_id)
        .fetch_all(&self.pool)
        .await?;

        let by_command = cmd_rows
            .into_iter()
            .map(|r| BreakdownRow {
                key: r.get("key"),
                label: r.get("label"),
                sublabel: None,
                requests: r.get("requests"),
                prompt_tokens: r.get("prompt_tokens"),
                completion_tokens: r.get("completion_tokens"),
                total_tokens: r.get("total_tokens"),
                estimated_cost_usd: r.get("estimated_cost_usd"),
            })
            .collect();

        Ok(Some(UserUsageReport {
            telegram_user_id,
            display_name: user.display_name,
            username: user.username,
            last_24h,
            last_7d,
            last_30d,
            all_time,
            current_chat,
            by_model,
            by_command,
        }))
    }

    pub async fn get_users_usage_leaderboard(
        &self,
        chat_id: Option<i64>,
        range: &str,
        limit: i64,
    ) -> Result<Vec<UserLeaderboardRow>> {
        let cutoff = range_cutoff(range);
        let rows = sqlx::query(
            r#"
            SELECT
                t.telegram_user_id AS telegram_user_id,
                COALESCE(u.display_name, CAST(t.telegram_user_id AS TEXT)) AS display_name,
                u.username AS username,
                COUNT(*) AS requests,
                COALESCE(SUM(t.prompt_tokens), 0) AS prompt_tokens,
                COALESCE(SUM(t.completion_tokens), 0) AS completion_tokens,
                COALESCE(SUM(t.total_tokens), 0) AS total_tokens,
                COALESCE(SUM(t.estimated_cost_usd), 0.0) AS estimated_cost_usd
            FROM token_usage t
            LEFT JOIN users u ON u.telegram_user_id = t.telegram_user_id
            WHERE t.status = 'ok'
              AND (?1 IS NULL OR t.created_at >= ?1)
              AND (?2 IS NULL OR t.telegram_chat_id = ?2)
            GROUP BY t.telegram_user_id
            ORDER BY total_tokens DESC
            LIMIT ?3
            "#,
        )
        .bind(cutoff)
        .bind(chat_id)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| UserLeaderboardRow {
                telegram_user_id: r.get("telegram_user_id"),
                display_name: r.get("display_name"),
                username: r.get("username"),
                requests: r.get("requests"),
                prompt_tokens: r.get("prompt_tokens"),
                completion_tokens: r.get("completion_tokens"),
                total_tokens: r.get("total_tokens"),
                estimated_cost_usd: r.get("estimated_cost_usd"),
            })
            .collect())
    }

    pub async fn dashboard_overview(&self, range: &str) -> Result<DashboardOverview> {
        let cutoff = range_cutoff(range);
        let row = sqlx::query(
            r#"
            SELECT
                COUNT(*) AS total_requests,
                COALESCE(SUM(CASE WHEN status != 'ok' THEN 1 ELSE 0 END), 0) AS error_requests,
                COALESCE(SUM(prompt_tokens), 0) AS prompt_tokens,
                COALESCE(SUM(completion_tokens), 0) AS completion_tokens,
                COALESCE(SUM(total_tokens), 0) AS total_tokens,
                COALESCE(SUM(estimated_cost_usd), 0.0) AS estimated_cost_usd,
                COUNT(DISTINCT telegram_user_id) AS active_users,
                COUNT(DISTINCT telegram_chat_id) AS active_chats,
                COALESCE(AVG(latency_ms), 0.0) AS avg_latency_ms
            FROM token_usage
            WHERE (?1 IS NULL OR created_at >= ?1)
            "#,
        )
        .bind(cutoff)
        .fetch_one(&self.pool)
        .await?;

        let total_requests: i64 = row.get("total_requests");
        let error_requests: i64 = row.get("error_requests");
        let error_rate_pct = if total_requests > 0 {
            (error_requests as f64 / total_requests as f64) * 100.0
        } else {
            0.0
        };

        Ok(DashboardOverview {
            total_requests,
            error_requests,
            error_rate_pct,
            prompt_tokens: row.get("prompt_tokens"),
            completion_tokens: row.get("completion_tokens"),
            total_tokens: row.get("total_tokens"),
            estimated_cost_usd: row.get("estimated_cost_usd"),
            active_users: row.get("active_users"),
            active_chats: row.get("active_chats"),
            avg_latency_ms: row.get("avg_latency_ms"),
        })
    }

    pub async fn dashboard_timeseries(&self, range: &str) -> Result<Vec<TimeSeriesPoint>> {
        let cutoff = range_cutoff(range);
        // Hourly buckets for 24h, daily buckets for 7d/30d/all
        let bucket_expr = if range == "24h" {
            "substr(created_at, 1, 13) || ':00'"
        } else {
            "substr(created_at, 1, 10)"
        };

        let sql = format!(
            r#"
            SELECT
                {bucket_expr} AS bucket,
                COUNT(*) AS requests,
                COALESCE(SUM(prompt_tokens), 0) AS prompt_tokens,
                COALESCE(SUM(completion_tokens), 0) AS completion_tokens,
                COALESCE(SUM(total_tokens), 0) AS total_tokens,
                COALESCE(SUM(estimated_cost_usd), 0.0) AS estimated_cost_usd
            FROM token_usage
            WHERE (?1 IS NULL OR created_at >= ?1)
            GROUP BY bucket
            ORDER BY bucket ASC
            "#
        );

        let rows = sqlx::query(&sql).bind(cutoff).fetch_all(&self.pool).await?;

        Ok(rows
            .into_iter()
            .map(|r| TimeSeriesPoint {
                bucket: r.get("bucket"),
                requests: r.get("requests"),
                prompt_tokens: r.get("prompt_tokens"),
                completion_tokens: r.get("completion_tokens"),
                total_tokens: r.get("total_tokens"),
                estimated_cost_usd: r.get("estimated_cost_usd"),
            })
            .collect())
    }

    pub async fn dashboard_breakdown(&self, by: &str, range: &str) -> Result<Vec<BreakdownRow>> {
        let cutoff = range_cutoff(range);
        let sql = match by {
            "user" => {
                r#"
                SELECT
                    CAST(t.telegram_user_id AS TEXT) AS key,
                    COALESCE(u.display_name, CAST(t.telegram_user_id AS TEXT)) AS label,
                    u.username AS sublabel,
                    COUNT(*) AS requests,
                    COALESCE(SUM(t.prompt_tokens), 0) AS prompt_tokens,
                    COALESCE(SUM(t.completion_tokens), 0) AS completion_tokens,
                    COALESCE(SUM(t.total_tokens), 0) AS total_tokens,
                    COALESCE(SUM(t.estimated_cost_usd), 0.0) AS estimated_cost_usd
                FROM token_usage t
                LEFT JOIN users u ON u.telegram_user_id = t.telegram_user_id
                WHERE (?1 IS NULL OR t.created_at >= ?1)
                GROUP BY t.telegram_user_id
                ORDER BY total_tokens DESC
                LIMIT 50
                "#
            }
            "model" => {
                r#"
                SELECT
                    t.provider || '/' || t.model AS key,
                    t.model AS label,
                    t.provider AS sublabel,
                    COUNT(*) AS requests,
                    COALESCE(SUM(t.prompt_tokens), 0) AS prompt_tokens,
                    COALESCE(SUM(t.completion_tokens), 0) AS completion_tokens,
                    COALESCE(SUM(t.total_tokens), 0) AS total_tokens,
                    COALESCE(SUM(t.estimated_cost_usd), 0.0) AS estimated_cost_usd
                FROM token_usage t
                WHERE (?1 IS NULL OR t.created_at >= ?1)
                GROUP BY t.provider, t.model
                ORDER BY total_tokens DESC
                LIMIT 50
                "#
            }
            "chat" => {
                r#"
                SELECT
                    CAST(t.telegram_chat_id AS TEXT) AS key,
                    COALESCE(
                        c.title,
                        CASE
                            WHEN t.telegram_chat_id = 0 THEN 'Inline Mode'
                            WHEN c.chat_type = 'private' THEN 'Private DM'
                            ELSE CAST(t.telegram_chat_id AS TEXT)
                        END
                    ) AS label,
                    COALESCE(
                        c.chat_type,
                        CASE WHEN t.telegram_chat_id = 0 THEN 'inline' ELSE NULL END
                    ) AS sublabel,
                    COUNT(*) AS requests,
                    COALESCE(SUM(t.prompt_tokens), 0) AS prompt_tokens,
                    COALESCE(SUM(t.completion_tokens), 0) AS completion_tokens,
                    COALESCE(SUM(t.total_tokens), 0) AS total_tokens,
                    COALESCE(SUM(t.estimated_cost_usd), 0.0) AS estimated_cost_usd
                FROM token_usage t
                LEFT JOIN chats c ON c.telegram_chat_id = t.telegram_chat_id
                WHERE (?1 IS NULL OR t.created_at >= ?1)
                GROUP BY t.telegram_chat_id
                ORDER BY total_tokens DESC
                LIMIT 50
                "#
            }
            _ => {
                // default: command
                r#"
                SELECT
                    t.command AS key,
                    t.command AS label,
                    NULL AS sublabel,
                    COUNT(*) AS requests,
                    COALESCE(SUM(t.prompt_tokens), 0) AS prompt_tokens,
                    COALESCE(SUM(t.completion_tokens), 0) AS completion_tokens,
                    COALESCE(SUM(t.total_tokens), 0) AS total_tokens,
                    COALESCE(SUM(t.estimated_cost_usd), 0.0) AS estimated_cost_usd
                FROM token_usage t
                WHERE (?1 IS NULL OR t.created_at >= ?1)
                GROUP BY t.command
                ORDER BY total_tokens DESC
                LIMIT 50
                "#
            }
        };

        let rows = sqlx::query(sql).bind(cutoff).fetch_all(&self.pool).await?;
        Ok(rows
            .into_iter()
            .map(|r| BreakdownRow {
                key: r.get("key"),
                label: r.get("label"),
                sublabel: r.get("sublabel"),
                requests: r.get("requests"),
                prompt_tokens: r.get("prompt_tokens"),
                completion_tokens: r.get("completion_tokens"),
                total_tokens: r.get("total_tokens"),
                estimated_cost_usd: r.get("estimated_cost_usd"),
            })
            .collect())
    }

    pub async fn dashboard_recent(
        &self,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<RecentCallRow>> {
        let rows = sqlx::query(
            r#"
            SELECT
                t.id,
                t.created_at,
                t.telegram_user_id,
                COALESCE(u.display_name, CAST(t.telegram_user_id AS TEXT)) AS user_display,
                u.username AS user_username,
                t.telegram_chat_id,
                c.title AS chat_title,
                t.command,
                t.provider,
                t.model,
                t.persona,
                t.prompt_tokens,
                t.completion_tokens,
                t.total_tokens,
                t.estimated_cost_usd,
                t.latency_ms,
                t.status,
                t.error_code
            FROM token_usage t
            LEFT JOIN users u ON u.telegram_user_id = t.telegram_user_id
            LEFT JOIN chats c ON c.telegram_chat_id = t.telegram_chat_id
            ORDER BY t.id DESC
            LIMIT ?1 OFFSET ?2
            "#,
        )
        .bind(limit.clamp(1, 200))
        .bind(offset.max(0))
        .fetch_all(&self.pool)
        .await?;

        Ok(rows
            .into_iter()
            .map(|r| RecentCallRow {
                id: r.get("id"),
                created_at: r.get("created_at"),
                telegram_user_id: r.get("telegram_user_id"),
                user_display: r.get("user_display"),
                user_username: r.get("user_username"),
                telegram_chat_id: r.get("telegram_chat_id"),
                chat_title: r.get("chat_title"),
                command: r.get("command"),
                provider: r.get("provider"),
                model: r.get("model"),
                persona: r.get("persona"),
                prompt_tokens: r.get("prompt_tokens"),
                completion_tokens: r.get("completion_tokens"),
                total_tokens: r.get("total_tokens"),
                estimated_cost_usd: r.get("estimated_cost_usd"),
                latency_ms: r.get("latency_ms"),
                status: r.get("status"),
                error_code: r.get("error_code"),
            })
            .collect())
    }
}

pub fn range_cutoff(range: &str) -> Option<String> {
    let now = Utc::now();
    match range {
        "24h" => Some((now - Duration::hours(24)).to_rfc3339()),
        "7d" => Some((now - Duration::days(7)).to_rfc3339()),
        "30d" => Some((now - Duration::days(30)).to_rfc3339()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn test_db() -> Db {
        Db::connect("sqlite::memory:", KeyCipher::new([7u8; 32]))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn api_key_lifecycle_and_strict_gate() {
        let db = test_db().await;
        db.upsert_user(42, Some("marcus"), "Marcus").await.unwrap();
        assert!(!db.has_any_api_key(42).await.unwrap());

        let sample_key = concat!("AIza", "SyTestSecretKey9999");
        let hint = db
            .set_api_key(42, "gemini", sample_key, None, "gemini-2.5-flash")
            .await
            .unwrap();
        assert_eq!(hint, "AIza...9999");
        assert!(db.has_any_api_key(42).await.unwrap());

        let key = db.get_decrypted_api_key(42, "gemini").await.unwrap().unwrap();
        assert_eq!(key.api_key.expose(), sample_key);

        let deleted = db.delete_api_key(42, Some("gemini")).await.unwrap();
        assert_eq!(deleted, 1);
        assert!(!db.has_any_api_key(42).await.unwrap());
    }

    #[tokio::test]
    async fn buffer_rolling_cap_and_ignore_me_purge() {
        let db = test_db().await;
        db.upsert_user(1, Some("alice"), "Alice").await.unwrap();
        db.upsert_user(2, Some("bob"), "Bob").await.unwrap();
        db.upsert_chat(-100, "supergroup", Some("Senate"), 100)
            .await
            .unwrap();

        for i in 1..=5 {
            db.push_buffered_message(-100, i, 1, "Alice", Some("alice"), None, &format!("m{i}"), 3, 24)
                .await
                .unwrap();
        }
        let msgs = db.get_recent_messages(-100, 10, 24).await.unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0].content, "m3");
        assert_eq!(msgs[2].content, "m5");

        // /ignoreme purges user 1's messages
        let ignored = db.toggle_ignore_me(1).await.unwrap();
        assert!(ignored);
        let msgs_after = db.get_recent_messages(-100, 10, 24).await.unwrap();
        assert!(msgs_after.is_empty());
    }

    #[tokio::test]
    async fn usage_reports_and_leaderboard_by_user() {
        let db = test_db().await;
        db.upsert_user(10, Some("Cicero"), "Tullius").await.unwrap();
        db.upsert_user(20, Some("Plato"), "Plato").await.unwrap();
        db.upsert_chat(-500, "group", Some("Forum"), 100)
            .await
            .unwrap();

        db.record_usage(&NewUsageRecord {
            telegram_user_id: 10,
            telegram_chat_id: -500,
            command: "/mediate".into(),
            provider: "gemini".into(),
            model: "gemini-2.5-flash".into(),
            persona: "cicero".into(),
            prompt_tokens: 500,
            completion_tokens: 200,
            total_tokens: 700,
            estimated_cost_usd: 0.0005,
            latency_ms: 820,
            status: "ok".into(),
            error_code: None,
        })
        .await
        .unwrap();

        db.record_usage(&NewUsageRecord {
            telegram_user_id: 20,
            telegram_chat_id: -500,
            command: "/ask".into(),
            provider: "gemini".into(),
            model: "gemini-2.5-pro".into(),
            persona: "plato".into(),
            prompt_tokens: 1000,
            completion_tokens: 500,
            total_tokens: 1500,
            estimated_cost_usd: 0.006,
            latency_ms: 1400,
            status: "ok".into(),
            error_code: None,
        })
        .await
        .unwrap();

        // Case-insensitive username lookup
        let found = db.find_user_by_username("@cicero").await.unwrap().unwrap();
        assert_eq!(found.telegram_user_id, 10);

        let report = db
            .get_user_usage_report(10, Some(-500))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(report.all_time.total_tokens, 700);
        assert_eq!(report.current_chat.unwrap().total_tokens, 700);
        assert_eq!(report.by_command[0].label, "/mediate");

        let board = db
            .get_users_usage_leaderboard(Some(-500), "all", 10)
            .await
            .unwrap();
        assert_eq!(board.len(), 2);
        assert_eq!(board[0].telegram_user_id, 20);
        assert_eq!(board[1].telegram_user_id, 10);

        let overview = db.dashboard_overview("24h").await.unwrap();
        assert_eq!(overview.total_tokens, 2200);
        assert_eq!(overview.active_users, 2);
    }

    #[tokio::test]
    async fn toggles_continuous_chat_session_state() {
        let db = test_db().await;
        let chat = db
            .upsert_chat(-200, "supergroup", Some("Academy"), 100)
            .await
            .unwrap();
        assert_eq!(chat.chat_active, 0);
        assert_eq!(chat.chat_started_by, None);

        db.set_chat_active(-200, true, Some(77)).await.unwrap();
        let active = db.get_chat(-200).await.unwrap().unwrap();
        assert_eq!(active.chat_active, 1);
        assert_eq!(active.chat_started_by, Some(77));

        db.set_chat_active(-200, false, None).await.unwrap();
        let inactive = db.get_chat(-200).await.unwrap().unwrap();
        assert_eq!(inactive.chat_active, 0);
        assert_eq!(inactive.chat_started_by, None);

        assert_eq!(inactive.context_mode, "auto");
        db.set_chat_context_mode(-200, "ask").await.unwrap();
        let updated = db.get_chat(-200).await.unwrap().unwrap();
        assert_eq!(updated.context_mode, "ask");
    }

    #[tokio::test]
    async fn lists_user_known_groups_for_dm_context_permission() {
        let db = test_db().await;
        db.upsert_user(55, Some("marcus"), "Marcus").await.unwrap();
        db.upsert_chat(-301, "supergroup", Some("Roman Senate"), 100)
            .await
            .unwrap();
        db.upsert_chat(-302, "supergroup", Some("Secret Club"), 100)
            .await
            .unwrap();

        db.push_buffered_message(-301, 1, 55, "Marcus", Some("marcus"), None, "hello", 100, 24)
            .await
            .unwrap();
        db.push_buffered_message(-302, 1, 99, "Other", None, None, "secret", 100, 24)
            .await
            .unwrap();

        let groups = db.list_user_known_groups(55, 24).await.unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].telegram_chat_id, -301);
        assert_eq!(groups[0].title, "Roman Senate");
        assert_eq!(groups[0].buffered_count, 1);

        let stats = db.get_admin_system_stats(24).await.unwrap();
        assert_eq!(stats.total_users, 1);
        assert_eq!(stats.group_chats, 2);
        assert_eq!(stats.buffered_messages, 2);

        db.set_chat_active(-301, true, Some(55)).await.unwrap();
        db.set_chat_watch(-301, true, Some(55), None).await.unwrap();
        assert_eq!(db.stop_all_chat_sessions().await.unwrap(), 1);
        assert_eq!(db.disable_all_watch_modes().await.unwrap(), 1);

        db.record_error_log(&NewErrorLog {
            level: "error".into(),
            source: "llm".into(),
            error_code: Some("network_error".into()),
            telegram_user_id: Some(55),
            telegram_chat_id: Some(-301),
            command: Some("/ask".into()),
            provider: Some("gemini".into()),
            model: Some("gemini-2.5-flash".into()),
            message: "connection reset by peer".into(),
        })
        .await
        .unwrap();

        let errs = db.list_error_logs(10, 0).await.unwrap();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].error_code.as_deref(), Some("network_error"));
        assert_eq!(errs[0].user_display.as_deref(), Some("Marcus"));
        assert_eq!(db.clear_error_logs().await.unwrap(), 1);
        assert!(db.list_error_logs(10, 0).await.unwrap().is_empty());
    }
}
