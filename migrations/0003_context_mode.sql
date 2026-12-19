-- Per-chat context permission mode: 'auto' (default), 'ask' (ask permission before pulling group messages), or 'off'

ALTER TABLE chats ADD COLUMN context_mode TEXT NOT NULL DEFAULT 'auto';
