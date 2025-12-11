use crate::browsers::open_sqlite_db_with_lock_handling;
use crate::browsers::{Browser, BrowserProvider, HistoryEntry};
use crate::error::DatabaseError;
use async_trait::async_trait;
use sqlx::{Row, SqlitePool};
use std::path::PathBuf;

// Path templates (same schema as Chrome)
const PATH_TEMPLATES: &[&str] = &[
    "Library/Application Support/Microsoft Edge/Default/History",
    ".config/microsoft-edge/Default/History",
];

const WINDOWS_PATH: &str = "Microsoft/Edge/User Data/Default/History";

pub fn get_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(home) = dirs::home_dir() {
        for template in PATH_TEMPLATES {
            paths.push(home.join(template));
        }
    }
    if cfg!(target_os = "windows") {
        if let Some(local_app_data) = dirs::data_local_dir() {
            paths.push(local_app_data.join(WINDOWS_PATH));
        }
    }
    paths
}

// History loading (same schema as Chrome)
pub async fn load_history(cache_freshness_secs: u64) -> Result<Vec<HistoryEntry>, DatabaseError> {
    let paths = get_paths();
    let mut all_entries = Vec::new();

    let mut tasks = Vec::new();
    for path in &paths {
        if path.exists() {
            tracing::debug!("  Found history at: {:?}", path);
            tasks.push(load_from_path(path.clone(), cache_freshness_secs));
        }
    }

    if tasks.is_empty() {
        tracing::debug!("  No history databases found");
        return Ok(all_entries);
    }

    let results = futures::future::join_all(tasks).await;
    for result in results {
        match result {
            Ok(entries) => all_entries.extend(entries),
            Err(e) => {
                tracing::debug!("  Warning: Failed to load history: {}", e);
            }
        }
    }

    Ok(all_entries)
}

async fn load_from_path(
    path: PathBuf,
    cache_freshness_secs: u64,
) -> Result<Vec<HistoryEntry>, DatabaseError> {
    // Always copy database to cache to avoid locking issues
    let (pool, _guard) =
        open_sqlite_db_with_lock_handling(&path, &Browser::Edge, cache_freshness_secs).await?;
    execute_query(&pool).await
}

async fn execute_query(pool: &SqlitePool) -> Result<Vec<HistoryEntry>, DatabaseError> {
    let rows = sqlx::query(
        "SELECT url, title, visit_count, last_visit_time 
         FROM urls 
         WHERE title IS NOT NULL AND url IS NOT NULL
         ORDER BY last_visit_time DESC",
    )
    .fetch_all(pool)
    .await?;

    let mut entries = Vec::new();
    for row in rows {
        entries.push(crate::browsers::row_to_entry(&row, Browser::Edge, |r| {
            crate::browsers::webkit_timestamp_to_datetime(r.get::<i64, _>(3))
        }));
    }

    Ok(entries)
}

// Search database with LIKE pattern matching
pub async fn search_db(
    query: &str,
    cache_freshness_secs: u64,
) -> Result<Vec<HistoryEntry>, DatabaseError> {
    let paths = get_paths();
    let mut all_entries = Vec::new();
    let like_pattern = format!("%{query}%");

    for path in paths {
        if path.exists() {
            // Always copy database to cache to avoid locking issues
            let (pool, _guard) =
                open_sqlite_db_with_lock_handling(&path, &Browser::Edge, cache_freshness_secs)
                    .await?;

            let rows = sqlx::query(
                "SELECT url, title, visit_count, last_visit_time 
                 FROM urls 
                 WHERE (title IS NOT NULL AND url IS NOT NULL)
                   AND (title LIKE ? OR url LIKE ?)
                 ORDER BY last_visit_time DESC
                 LIMIT 1000",
            )
            .bind(&like_pattern)
            .bind(&like_pattern)
            .fetch_all(&pool)
            .await?;

            for row in rows {
                all_entries.push(crate::browsers::row_to_entry(&row, Browser::Edge, |r| {
                    crate::browsers::webkit_timestamp_to_datetime(r.get::<i64, _>(3))
                }));
            }
        }
    }

    Ok(all_entries)
}

// Edge provider implementation
pub struct EdgeProvider;

#[async_trait]
impl BrowserProvider for EdgeProvider {
    fn browser(&self) -> Browser {
        Browser::Edge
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
