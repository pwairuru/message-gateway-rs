-- 001_initial_schema: mirrors alembic 001 (tables + seed rows).
-- Uses BIGSERIAL (== BigInteger + Identity). Seeds the default tenant and the
-- Dummy/Telerivet/RapidPro bridges like the Python migration.

CREATE TABLE m_tenants (
    id BIGSERIAL PRIMARY KEY,
    tenant_id VARCHAR(32) NOT NULL,
    tenant_app_key VARCHAR(100) NOT NULL,
    description VARCHAR(500)
);

CREATE TABLE m_sms_bridge (
    id BIGSERIAL PRIMARY KEY,
    tenant_id BIGINT NOT NULL REFERENCES m_tenants(id),
    tenant_phone_no VARCHAR(255) NOT NULL,
    provider_name VARCHAR(100) NOT NULL,
    country_code VARCHAR(5) NOT NULL,
    provider_key VARCHAR(100) NOT NULL,
    description VARCHAR(500) NOT NULL,
    created_on TIMESTAMPTZ,
    last_modified_on TIMESTAMPTZ
);

CREATE TABLE m_outbound_messages (
    id BIGSERIAL PRIMARY KEY,
    tenant_id BIGINT NOT NULL,
    external_id VARCHAR(100),
    internal_id BIGINT,
    submitted_on_date TIMESTAMPTZ DEFAULT now(),
    delivered_on_date TIMESTAMPTZ DEFAULT now(),
    delivery_status INTEGER NOT NULL,
    delivery_error_message VARCHAR(500),
    source_address VARCHAR(100),
    mobile_number VARCHAR(255) NOT NULL,
    message VARCHAR(4096),
    email TEXT,
    sms_bridge_id BIGINT NOT NULL REFERENCES m_sms_bridge(id),
    response VARCHAR(200),
    type VARCHAR(30) NOT NULL DEFAULT 'DEFAULT_TYPE'
);

CREATE TABLE m_sms_bridge_configuration (
    id BIGSERIAL PRIMARY KEY,
    sms_bridge_id BIGINT NOT NULL REFERENCES m_sms_bridge(id),
    config_name VARCHAR(100) NOT NULL,
    config_value VARCHAR(100) NOT NULL
);

INSERT INTO m_tenants (tenant_id, tenant_app_key, description)
VALUES ('default', '123456543234abdkdkdkd', 'TEST TENANT');

INSERT INTO m_sms_bridge (tenant_id, tenant_phone_no, provider_key,
    country_code, provider_name, description)
VALUES (1, '+1234567890', 'Dummy', '+91',
    'Dummy SMS Provider - Testing', 'Dummy, just for testing');

INSERT INTO m_sms_bridge (tenant_id, tenant_phone_no, provider_key,
    country_code, provider_name, description)
VALUES ((SELECT id FROM m_tenants WHERE tenant_id = 'default'),
    '555-1212', 'telerivet', '+91', 'Telerivet', 'Telerivet Messenger');

INSERT INTO m_sms_bridge (tenant_id, tenant_phone_no, provider_key,
    country_code, provider_name, description)
VALUES ((SELECT id FROM m_tenants WHERE tenant_id = 'default'),
    '555-1212', 'RapidPro', '+91', 'RapidPro', 'RapidPro Messenger');

INSERT INTO m_sms_bridge_configuration (sms_bridge_id, config_name, config_value)
VALUES ((SELECT id FROM m_sms_bridge WHERE provider_key = 'RapidPro'),
    'Provider_Url', 'https://api.rapidpro.io/api/v2');

INSERT INTO m_sms_bridge_configuration (sms_bridge_id, config_name, config_value)
VALUES ((SELECT id FROM m_sms_bridge WHERE provider_key = 'RapidPro'),
    'Provider_Auth_Token', '');

INSERT INTO m_sms_bridge_configuration (sms_bridge_id, config_name, config_value)
VALUES ((SELECT id FROM m_sms_bridge WHERE provider_key = 'telerivet'),
    'Provider_API_Key', '');

INSERT INTO m_sms_bridge_configuration (sms_bridge_id, config_name, config_value)
VALUES ((SELECT id FROM m_sms_bridge WHERE provider_key = 'telerivet'),
    'Provider_Project_Id', '');
