-- 002_add_retry_columns: mirrors alembic 002.

ALTER TABLE m_outbound_messages ADD COLUMN retry_status VARCHAR(20);
ALTER TABLE m_outbound_messages ADD COLUMN retry_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE m_outbound_messages ADD COLUMN last_retry_at TIMESTAMPTZ;
