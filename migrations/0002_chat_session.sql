-- Track continuous `/chat` session state per Telegram chat (OFF by default)

ALTER TABLE chats ADD COLUMN chat_active INTEGER NOT NULL DEFAULT 0;
ALTER TABLE chats ADD COLUMN chat_started_by INTEGER;
