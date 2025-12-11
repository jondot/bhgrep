use crate::browsers::open_sqlite_db_with_lock_handling;
use crate::browsers::{Browser, BrowserProvider, HistoryEntry};
use crate::error::DatabaseError;
use async_trait::async_trait;
use sqlx::{Row, SqlitePool};
use std::path::PathBuf;

// Path template
const PATH_TEMPLATE: &str = "Library/Safari/History.db";

pub fn get_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = dirs::home_dir() {
        let path = home.join(PATH_TEMPLATE);
        if path.exists() {
            paths.push(path);
        }
    }
    paths
}

// Permission error message
const PERMISSION_MESSAGE: &str = "Note: Safari database access requires Full Disk Access permission in macOS System Settings > Privacy & Security";

fn check_permission_error(e: &DatabaseError) -> bool {
    let error_msg = e.to_string().to_lowercase();
    error_msg.contains("operation not permitted") || error_msg.contains("permission denied")
}

fn handle_db_error(e: DatabaseError) -> DatabaseError {
    if check_permission_error(&e) {
        tracing::debug!("  {}", PERMISSION_MESSAGE);
    }
    e
}

// History loading
pub async fn load_history(cache_freshness_secs: u64) -> Result<Vec<HistoryEntry>, DatabaseError> {
    if let Some(home) = dirs::home_dir() {
        let path = home.join(PATH_TEMPLATE);
        if path.exists() {
            tracing::debug!("  Found history at: {:?}", path);
            return load_from_path(path, cache_freshness_secs).await;
        }
    }
    tracing::debug!("  No history database found");
    Ok(Vec::new())
}

async fn load_from_path(
    path: PathBuf,
    cache_freshness_secs: u64,
) -> Result<Vec<HistoryEntry>, DatabaseError> {
    // Always copy database to cache to avoid locking issues
    // Note: macOS may require Full Disk Access permission for Safari database
    let (pool, _guard) =
        open_sqlite_db_with_lock_handling(&path, &Browser::Safari, cache_freshness_secs)
            .await
            .map_err(handle_db_error)?;
    execute_query(&pool).await
}

async fn execute_query(pool: &SqlitePool) -> Result<Vec<HistoryEntry>, DatabaseError> {
    let rows = sqlx::query(
        "SELECT DISTINCT h.url, MAX(v.title) as title, COUNT(v.id) as visit_count, MAX(v.visit_time) as last_visit
         FROM history_items h
         LEFT JOIN history_visits v ON h.id = v.history_item
         WHERE h.url IS NOT NULL
         GROUP BY h.id
         HAVING MAX(v.title) IS NOT NULL
         ORDER BY last_visit DESC"
    )
    .fetch_all(pool)
    .await?;

    let mut entries = Vec::new();
    for row in rows {
        entries.push(crate::browsers::row_to_entry(&row, Browser::Safari, |r| {
            r.get::<Option<f64>, _>(3).map_or_else(
                chrono::Utc::now,
                crate::browsers::safari_timestamp_to_datetime,
            )
        }));
    }

    Ok(entries)
}

// Search database with LIKE pattern matching
pub async fn search_db(
    query: &str,
    cache_freshness_secs: u64,
) -> Result<Vec<HistoryEntry>, DatabaseError> {
    if let Some(home) = dirs::home_dir() {
        let path = home.join(PATH_TEMPLATE);
        if path.exists() {
            let like_pattern = format!("%{query}%");
            // Always copy database to avoid locking issues
            // Note: macOS may require Full Disk Access permission for Safari database
            let (pool, _guard) =
                open_sqlite_db_with_lock_handling(&path, &Browser::Safari, cache_freshness_secs)
                    .await
                    .map_err(handle_db_error)?;

            let rows = sqlx::query(
                "SELECT DISTINCT h.url, MAX(v.title) as title, COUNT(v.id) as visit_count, MAX(v.visit_time) as last_visit
                 FROM history_items h
                 LEFT JOIN history_visits v ON h.id = v.history_item
                 WHERE h.url IS NOT NULL
                   AND (v.title LIKE ? OR h.url LIKE ?)
                 GROUP BY h.id
                 HAVING MAX(v.title) IS NOT NULL
                 ORDER BY last_visit DESC
                 LIMIT 1000",
            )
            .bind(&like_pattern)
            .bind(&like_pattern)
            .fetch_all(&pool)
            .await?;

            let mut entries = Vec::new();
            for row in rows {
                entries.push(crate::browsers::row_to_entry(&row, Browser::Safari, |r| {
                    r.get::<Option<f64>, _>(3).map_or_else(
                        chrono::Utc::now,
                        crate::browsers::safari_timestamp_to_datetime,
                    )
                }));
            }
            return Ok(entries);
        }
    }
    Ok(Vec::new())
}

// Safari provider implementation
pub struct SafariProvider;

#[async_trait]
impl BrowserProvider for SafariProvider {
    fn browser(&self) -> Browser {
        Browser::Safari
    }

    fn get_paths(&self) -> Vec<PathBuf> {
        get_paths()
    }

    async fn load_history(
        &self,
        cache_freshness_secs: u64,
    ) -> Result<Vec<HistoryEntry>, DatabaseError> {
        load_history(cache_freshness_secs).await
    }

    async fn search_db(
        &self,
        query: &str,
        cache_freshness_secs: u64,
    ) -> Result<Vec<HistoryEntry>, DatabaseError> {
        search_db(query, cache_freshness_secs).await
    }
}
