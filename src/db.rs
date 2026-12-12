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
    sqlx::migrate!("./migrations").run(pool).await?;
    tracing::info!("Database tables initialized");
    Ok(())
}
