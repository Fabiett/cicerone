-- Cicerone initial SQLite schema

CREATE TABLE IF NOT EXISTS users (
    telegram_user_id INTEGER PRIMARY KEY,
    username TEXT,
    display_name TEXT NOT NULL,
    active_provider TEXT NOT NULL DEFAULT 'gemini',
    active_model TEXT NOT NULL DEFAULT 'gemini-2.5-flash',
    persona TEXT NOT NULL DEFAULT 'cicero',
    custom_persona_prompt TEXT,
    tone TEXT NOT NULL DEFAULT 'balanced',
    ignore_me INTEGER NOT NULL DEFAULT 0,
    daily_token_budget INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_users_username_lower
    ON users (LOWER(username));

CREATE TABLE IF NOT EXISTS api_keys (
    telegram_user_id INTEGER NOT NULL,
    provider TEXT NOT NULL,
    ciphertext BLOB NOT NULL,
    nonce BLOB NOT NULL,
    custom_base_url TEXT,
    key_hint TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY (telegram_user_id, provider),
    FOREIGN KEY (telegram_user_id) REFERENCES users (telegram_user_id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS chats (
    telegram_chat_id INTEGER PRIMARY KEY,
    chat_type TEXT NOT NULL,
    title TEXT,
    persona TEXT NOT NULL DEFAULT 'cicero',
    custom_persona_prompt TEXT,
    tone TEXT NOT NULL DEFAULT 'balanced',
    watch_enabled INTEGER NOT NULL DEFAULT 0,
    watch_enabled_by INTEGER,
    watch_expires_at TEXT,
    last_watch_nudge_at TEXT,
    max_buffer_messages INTEGER NOT NULL DEFAULT 100,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS group_messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    telegram_chat_id INTEGER NOT NULL,
    telegram_message_id INTEGER NOT NULL,
    telegram_user_id INTEGER NOT NULL,
    author_display TEXT NOT NULL,
    author_username TEXT,
    reply_to_message_id INTEGER,
    content TEXT NOT NULL,
    created_at TEXT NOT NULL,
    FOREIGN KEY (telegram_chat_id) REFERENCES chats (telegram_chat_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_group_messages_chat_time
    ON group_messages (telegram_chat_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_group_messages_chat_msg
    ON group_messages (telegram_chat_id, telegram_message_id);

CREATE INDEX IF NOT EXISTS idx_group_messages_user
    ON group_messages (telegram_user_id);

CREATE TABLE IF NOT EXISTS token_usage (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    telegram_user_id INTEGER NOT NULL,
    telegram_chat_id INTEGER NOT NULL,
    command TEXT NOT NULL,
    provider TEXT NOT NULL,
    model TEXT NOT NULL,
    persona TEXT NOT NULL,
    prompt_tokens INTEGER NOT NULL DEFAULT 0,
    completion_tokens INTEGER NOT NULL DEFAULT 0,
    total_tokens INTEGER NOT NULL DEFAULT 0,
    estimated_cost_usd REAL NOT NULL DEFAULT 0.0,
    latency_ms INTEGER NOT NULL DEFAULT 0,
    status TEXT NOT NULL,
    error_code TEXT,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_token_usage_created
    ON token_usage (created_at DESC);

CREATE INDEX IF NOT EXISTS idx_token_usage_user_created
    ON token_usage (telegram_user_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_token_usage_chat_created
    ON token_usage (telegram_chat_id, created_at DESC);

CREATE INDEX IF NOT EXISTS idx_token_usage_provider_model
    ON token_usage (provider, model);
