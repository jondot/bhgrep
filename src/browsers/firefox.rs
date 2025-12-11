use crate::browsers::open_sqlite_db_with_lock_handling;
use crate::browsers::{Browser, BrowserProvider, HistoryEntry};
use crate::error::DatabaseError;
use async_trait::async_trait;
use sqlx::{Row, SqlitePool};
use std::fs;
use std::path::PathBuf;

pub fn get_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();

    if let Some(home) = dirs::home_dir() {
        let profiles_dir = home.join("Library/Application Support/Firefox/Profiles");
        if profiles_dir.exists() {
            if let Ok(entries) = fs::read_dir(&profiles_dir) {
                for entry in entries.flatten() {
                    let path = entry.path().join("places.sqlite");
                    if path.exists() {
                        paths.push(path);
                    }
                }
            }
        }
        let profiles_dir = home.join(".mozilla/firefox");
        if profiles_dir.exists() {
            if let Ok(entries) = fs::read_dir(&profiles_dir) {
                for entry in entries.flatten() {
                    let path = entry.path().join("places.sqlite");
                    if path.exists() {
                        paths.push(path);
                    }
                }
            }
        }
    }

    if let Some(app_data) = dirs::data_dir() {
        if cfg!(target_os = "windows") {
            let profiles_dir = app_data.join("Mozilla/Firefox/Profiles");
            if profiles_dir.exists() {
                if let Ok(entries) = fs::read_dir(&profiles_dir) {
                    for entry in entries.flatten() {
                        let path = entry.path().join("places.sqlite");
                        if path.exists() {
                            paths.push(path);
                        }
                    }
                }
            }
        }
    }

    paths
}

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
    let (pool, _guard) =
        open_sqlite_db_with_lock_handling(&path, &Browser::Firefox, cache_freshness_secs).await?;
    execute_query(&pool).await
}

async fn execute_query(pool: &SqlitePool) -> Result<Vec<HistoryEntry>, DatabaseError> {
    let rows = sqlx::query(
        "SELECT p.url, p.title, p.visit_count, MAX(v.visit_date) as last_visit
         FROM moz_places p
         LEFT JOIN moz_historyvisits v ON p.id = v.place_id
         WHERE p.title IS NOT NULL AND p.url IS NOT NULL
         GROUP BY p.id
         ORDER BY last_visit DESC",
    )
    .fetch_all(pool)
    .await?;

    let mut entries = Vec::new();
    for row in rows {
        entries.push(crate::browsers::row_to_entry(&row, Browser::Firefox, |r| {
            r.get::<Option<i64>, _>(3).map_or_else(
                chrono::Utc::now,
                crate::browsers::prtime_timestamp_to_datetime,
            )
        }));
    }

    Ok(entries)
}

pub async fn search_db(
    query: &str,
    cache_freshness_secs: u64,
) -> Result<Vec<HistoryEntry>, DatabaseError> {
    let paths = get_paths();
    let mut all_entries = Vec::new();
    let like_pattern = format!("%{query}%");

    for path in paths {
        if path.exists() {
            let (pool, _guard) =
                open_sqlite_db_with_lock_handling(&path, &Browser::Firefox, cache_freshness_secs)
                    .await?;

            let rows = sqlx::query(
                "SELECT p.url, p.title, p.visit_count, MAX(v.visit_date) as last_visit
                 FROM moz_places p
                 LEFT JOIN moz_historyvisits v ON p.id = v.place_id
                 WHERE (p.title IS NOT NULL AND p.url IS NOT NULL)
                   AND (p.title LIKE ? OR p.url LIKE ?)
                 GROUP BY p.id
                 ORDER BY last_visit DESC
                 LIMIT 1000",
            )
            .bind(&like_pattern)
            .bind(&like_pattern)
            .fetch_all(&pool)
            .await?;

            for row in rows {
                all_entries.push(crate::browsers::row_to_entry(&row, Browser::Firefox, |r| {
                    r.get::<Option<i64>, _>(3).map_or_else(
                        chrono::Utc::now,
                        crate::browsers::prtime_timestamp_to_datetime,
                    )
                }));
            }
        }
    }

    Ok(all_entries)
}

// Firefox provider implementation
pub struct FirefoxProvider;

#[async_trait]
impl BrowserProvider for FirefoxProvider {
    fn browser(&self) -> Browser {
        Browser::Firefox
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
