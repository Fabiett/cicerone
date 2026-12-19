-- Bounded persistent error log for Admin Error Log page & /admin errors

CREATE TABLE IF NOT EXISTS error_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    level TEXT NOT NULL DEFAULT 'error',
    source TEXT NOT NULL,
    error_code TEXT,
    telegram_user_id INTEGER,
    telegram_chat_id INTEGER,
    command TEXT,
    provider TEXT,
    model TEXT,
    message TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_error_logs_created
    ON error_logs (created_at DESC);
