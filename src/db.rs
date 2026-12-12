//! Connection pool + embedded migrations (`sqlx::migrate!`).

use sqlx::postgres::{PgPool, PgPoolOptions};

use crate::config::Config;

pub const DB_POOL_MAX: u32 = 10;

pub type DbPool = PgPool;

pub async fn create_pool(config: &Config) -> anyhow::Result<DbPool> {
    let url = config.sqlx_database_url();
    let pool = PgPoolOptions::new()
        .max_connections(DB_POOL_MAX)
        .connect(&url)
        .await?;
    Ok(pool)
}

pub async fn run_migrations(pool: &DbPool) -> anyhow::Result<()> {
    tracing::info!("Initializing database tables");
    baseline_alembic(pool).await?;
    sqlx::migrate!("./migrations").run(pool).await?;
    tracing::info!("Database tables initialized");
    Ok(())
}

/// Existing installs were migrated by the Python gateway (alembic), so the
/// tables exist but sqlx has no record of them — and a stock migrate run
/// would re-execute 001 and die on `relation "m_tenants" already exists`.
/// If `m_tenants` is present without sqlx rows, record the embedded
/// migrations as applied (same checksums sqlx validates against) and let
/// the normal run become a no-op. Fresh databases and sqlx-managed ones
/// (including Hub 1.0.0) take the untouched default path.
async fn baseline_alembic(pool: &DbPool) -> anyhow::Result<()> {
    // Same shape sqlx itself creates; harmless when it already exists.
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS _sqlx_migrations (
            version BIGINT PRIMARY KEY,
            description TEXT NOT NULL,
            installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
            success BOOLEAN NOT NULL,
            checksum BYTEA NOT NULL,
            execution_time BIGINT NOT NULL
        )",
    )
    .execute(pool)
    .await?;
    let has_tables: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_name = 'm_tenants')",
    )
    .fetch_one(pool)
    .await?;
    if !has_tables {
        return Ok(());
    }
    let migrator = sqlx::migrate!("./migrations");
    for m in migrator.migrations.iter() {
        sqlx::query(
            "INSERT INTO _sqlx_migrations (version, description, success, checksum, execution_time)
             VALUES ($1, $2, TRUE, $3, 0)
             ON CONFLICT (version) DO NOTHING",
        )
        .bind(m.version)
        .bind(m.description.as_ref())
        .bind(m.checksum.as_ref())
        .execute(pool)
        .await?;
    }
    Ok(())
}
