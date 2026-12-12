-- 003_constraints_indexes: mirrors alembic 003 (unique + indexes,
-- config_value widened 100 -> 500).

ALTER TABLE m_tenants ADD CONSTRAINT uq_m_tenants_tenant_id UNIQUE (tenant_id);
CREATE INDEX IF NOT EXISTS ix_m_tenants_tenant_id ON m_tenants (tenant_id);
CREATE INDEX IF NOT EXISTS ix_outbound_tenant_id ON m_outbound_messages (tenant_id);
CREATE INDEX IF NOT EXISTS ix_outbound_internal_id ON m_outbound_messages (internal_id);
CREATE INDEX IF NOT EXISTS ix_outbound_external_id ON m_outbound_messages (external_id);
CREATE INDEX IF NOT EXISTS ix_outbound_retry_status ON m_outbound_messages (retry_status);
CREATE INDEX IF NOT EXISTS ix_outbound_retry_count ON m_outbound_messages (retry_count);

ALTER TABLE m_sms_bridge_configuration ALTER COLUMN config_value TYPE VARCHAR(500);
