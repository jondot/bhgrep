use chrono::{DateTime, Utc};
use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Browser {
    Chrome,
    Firefox,
    Safari,
    Edge,
}

impl Browser {
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Chrome => "Chrome",
            Self::Firefox => "Firefox",
            Self::Safari => "Safari",
            Self::Edge => "Edge",
        }
    }
}

impl std::str::FromStr for Browser {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "chrome" => Ok(Self::Chrome),
            "firefox" => Ok(Self::Firefox),
            "safari" => Ok(Self::Safari),
            "edge" => Ok(Self::Edge),
            _ => Err(format!("Unknown browser: {s}")),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub browser: Browser,
    pub visit_count: u64,
    pub last_visit: DateTime<Utc>,
}

mod chrome;
mod edge;
mod firefox;
mod safari;

// Export provider types
pub use chrome::ChromeProvider;
pub use edge::EdgeProvider;
pub use firefox::FirefoxProvider;
pub use safari::SafariProvider;

// Browser provider trait
#[async_trait]
pub trait BrowserProvider: Send + Sync {
    fn browser(&self) -> Browser;
    fn get_paths(&self) -> Vec<PathBuf>;
    async fn load_history(
        &self,
        cache_freshness_secs: u64,
    ) -> Result<Vec<HistoryEntry>, DatabaseError>;
    async fn search_db(
        &self,
        query: &str,
        cache_freshness_secs: u64,
    ) -> Result<Vec<HistoryEntry>, DatabaseError>;
}

// Provider registry - all available browser providers
fn get_all_providers() -> Vec<&'static dyn BrowserProvider> {
    vec![
        &ChromeProvider,
        &FirefoxProvider,
        &SafariProvider,
        &EdgeProvider,
    ]
}

use crate::error::DatabaseError;
use crate::scoring::score_and_rank_indices;
use async_trait::async_trait;
use chrono::TimeZone;
use futures::future;
use futures::FutureExt;
use sha2::{Digest, Sha256};
use sqlx::sqlite::SqliteConnectOptions;
use sqlx::{Row, SqlitePool};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::SystemTime;

pub const WEBKIT_EPOCH: i64 = -11_644_473_600_000_000;

const SAFARI_EPOCH_YEAR: i32 = 2001;
const SAFARI_EPOCH_MONTH: u32 = 1;
const SAFARI_EPOCH_DAY: u32 = 1;

pub fn webkit_timestamp_to_datetime(timestamp: i64) -> DateTime<Utc> {
    let unix_timestamp = (timestamp / 1_000_000) + WEBKIT_EPOCH;
    Utc.timestamp_opt(unix_timestamp, 0)
        .single()
        .unwrap_or_else(Utc::now)
}

pub fn prtime_timestamp_to_datetime(timestamp: i64) -> DateTime<Utc> {
    let unix_timestamp = timestamp / 1_000_000;
    Utc.timestamp_opt(unix_timestamp, 0)
        .single()
        .unwrap_or_else(Utc::now)
}

// SAFETY: Safari timestamps are always positive and within i64 range
#[allow(clippy::cast_possible_truncation)]
pub fn safari_timestamp_to_datetime(timestamp: f64) -> DateTime<Utc> {
    let safari_epoch = Utc
        .with_ymd_and_hms(
            SAFARI_EPOCH_YEAR,
            SAFARI_EPOCH_MONTH,
            SAFARI_EPOCH_DAY,
            0,
            0,
            0,
        )
        .single()
        .unwrap();
    safari_epoch + chrono::Duration::seconds(timestamp as i64)
}

pub fn row_to_entry<F>(
    row: &sqlx::sqlite::SqliteRow,
    browser: Browser,
    timestamp_converter: F,
) -> HistoryEntry
where
    F: FnOnce(&sqlx::sqlite::SqliteRow) -> DateTime<Utc>,
{
    let url: String = row.get(0);
    let title: String = row.get(1);
    let visit_count: i64 = row.get(2);
    let datetime = timestamp_converter(row);

    HistoryEntry {
        url,
        title,
        browser,
        visit_count: visit_count.max(0) as u64,
        last_visit: datetime,
    }
}

fn get_cache_dir() -> Result<PathBuf, DatabaseError> {
    let home = dirs::home_dir().ok_or_else(|| {
        DatabaseError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Home directory not found",
        ))
    })?;
    Ok(home.join(".bhgrep"))
}

pub fn get_cache_file_path(
    browser: &Browser,
    source_path: &Path,
) -> Result<PathBuf, DatabaseError> {
    let cache_dir = get_cache_dir()?;

    let mut hasher = Sha256::new();
    hasher.update(source_path.to_string_lossy().as_bytes());
    let hash = format!("{:x}", hasher.finalize());
    let short_hash = &hash[..16];

    let filename = format!("{}_{short_hash}.db", browser.as_str().to_lowercase());
    Ok(cache_dir.join(filename))
}

pub fn detect_available_browsers() -> Vec<Browser> {
    get_all_providers()
        .into_iter()
        .filter(|provider| provider.get_paths().iter().any(|path| path.exists()))
        .map(|provider| provider.browser())
        .collect()
}

pub async fn load_history(
    browsers: Option<&[Browser]>,
    cache_freshness_secs: u64,
) -> Result<(Vec<HistoryEntry>, Vec<Browser>), DatabaseError> {
    let browsers_to_load = browsers.map_or_else(
        || {
            let detected = detect_available_browsers();
            tracing::debug!(
                "Detected browsers: {:?}",
                detected.iter().map(Browser::as_str).collect::<Vec<_>>()
            );
            detected
        },
        |browsers| {
            tracing::debug!("Loading history from specified browsers: {:?}", browsers);
            browsers.to_vec()
        },
    );

    // Get providers for browsers to load
    let providers: Vec<_> = get_all_providers()
        .into_iter()
        .filter(|provider| browsers_to_load.contains(&provider.browser()))
        .collect();

    let mut tasks: Vec<_> = Vec::new();
    for provider in providers {
        let browser = provider.browser();
        tracing::debug!("Starting to load {} history...", browser.as_str());
        let cache_freshness = cache_freshness_secs;
        let task = async move {
            let result = provider.load_history(cache_freshness).await;
            (browser, result)
        }
        .boxed();
        tasks.push(task);
    }

    let results = future::join_all(tasks).await;

    let mut all_entries = Vec::new();
    let mut loaded_browsers = Vec::new();
    for (browser, result) in results {
        match result {
            Ok(entries) => {
                tracing::debug!("Loaded {} entries from {}", entries.len(), browser.as_str());
                all_entries.extend(entries);
                loaded_browsers.push(browser);
            }
            Err(e) => {
                tracing::debug!(
                    "Warning: Failed to load {} history: {}",
                    browser.as_str(),
                    e
                );
            }
        }
    }

    Ok((all_entries, loaded_browsers))
}

pub async fn open_sqlite_db_with_lock_handling(
    path: &Path,
    browser: &Browser,
    cache_freshness_secs: u64,
) -> Result<(SqlitePool, Option<CacheFileGuard>), DatabaseError> {
    open_sqlite_db_with_copy(path, browser, cache_freshness_secs).await
}

async fn open_sqlite_db_with_copy(
    path: &Path,
    browser: &Browser,
    cache_freshness_secs: u64,
) -> Result<(SqlitePool, Option<CacheFileGuard>), DatabaseError> {
    let cache_dir = get_cache_dir()?;
    if !cache_dir.exists() {
        tokio::fs::create_dir_all(&cache_dir).await.map_err(|e| {
            DatabaseError::Io(std::io::Error::other(format!(
                "Failed to create cache directory {}: {e}",
                cache_dir.display()
            )))
        })?;
        tracing::debug!("Created cache directory: {:?}", cache_dir);
    }

    let cache_file = get_cache_file_path(browser, path)?;

    let needs_copy = if let Ok(cache_meta) = tokio::fs::metadata(&cache_file).await {
        let cache_mtime = cache_meta.modified().map_err(|e| {
            DatabaseError::Io(std::io::Error::other(format!(
                "Failed to get cache file mtime: {e}"
            )))
        })?;

        let cache_age = SystemTime::now()
            .duration_since(cache_mtime)
            .unwrap_or_default()
            .as_secs();

        if cache_age > cache_freshness_secs {
            tracing::debug!(
                "  Cache for {} is stale ({}s old, max {}s), refreshing...",
                browser.as_str(),
                cache_age,
                cache_freshness_secs
            );
            true
        } else {
            tracing::debug!(
                "  Using cached {} database ({}s old)",
                browser.as_str(),
                cache_age
            );
            false
        }
    } else {
        tracing::debug!("  Cache for {} not found, copying...", browser.as_str());
        true
    };

    if needs_copy {
        tokio::fs::copy(path, &cache_file).await.map_err(|io_err| {
            let error_msg = io_err.to_string().to_lowercase();
            let is_permission_error = error_msg.contains("operation not permitted")
                || error_msg.contains("permission denied")
                || io_err.kind() == std::io::ErrorKind::PermissionDenied;

            if is_permission_error && path.to_string_lossy().contains("Safari") {
                DatabaseError::Io(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("Safari database access requires Full Disk Access permission. Go to System Settings > Privacy & Security > Full Disk Access and enable it for this application. Original error: {io_err}"),
                ))
            } else {
                DatabaseError::Io(std::io::Error::other(
                    format!("Failed to copy database from {} to {}: {io_err}", path.display(), cache_file.display()),
                ))
            }
        })?;

        // Copy WAL and SHM files if they exist (for WAL mode databases)
        let wal_path = path.with_extension("db-wal");
        if wal_path.exists() {
            let _ = tokio::fs::copy(&wal_path, cache_file.with_extension("db-wal")).await;
        }
        let shm_path = path.with_extension("db-shm");
        if shm_path.exists() {
            let _ = tokio::fs::copy(&shm_path, cache_file.with_extension("db-shm")).await;
        }

        tracing::debug!("  Copied {} database to cache", browser.as_str());
    }

    // Open cached database (read-only, no special settings to avoid write attempts)
    let options = SqliteConnectOptions::from_str(cache_file.to_str().unwrap())
        .map_err(|e| DatabaseError::Sqlx(sqlx::Error::Configuration(e.into())))?
        .read_only(true);

    let pool = SqlitePool::connect_with(options).await?;

    let guard = CacheFileGuard::new(cache_file);

    Ok((pool, Some(guard)))
}

// Cache file guard - keeps reference to cache file
// Cache files are persistent and not cleaned up automatically
pub struct CacheFileGuard {
    #[allow(dead_code)]
    path: PathBuf,
}

impl CacheFileGuard {
    pub const fn new(path: PathBuf) -> Self {
        Self { path }
    }
}

impl Drop for CacheFileGuard {
    fn drop(&mut self) {
        // Cache files are persistent - we don't delete them on drop
        // They'll be refreshed based on freshness settings
    }
}

// DB mode: Search databases directly on each query
pub async fn search_databases(
    query: &str,
    browsers: Option<&[Browser]>,
    limit: usize,
    cache_freshness_secs: u64,
) -> Result<Vec<(HistoryEntry, i64)>, DatabaseError> {
    use fuzzy_matcher::skim::SkimMatcherV2;
    use fuzzy_matcher::FuzzyMatcher;
    use std::sync::OnceLock;

    static MATCHER: OnceLock<SkimMatcherV2> = OnceLock::new();
    let matcher = MATCHER.get_or_init(SkimMatcherV2::default);

    let browsers_to_search = browsers
        .map(<[Browser]>::to_vec)
        .unwrap_or_else(detect_available_browsers);

    // Get providers for browsers to search
    let providers: Vec<_> = get_all_providers()
        .into_iter()
        .filter(|provider| browsers_to_search.contains(&provider.browser()))
        .collect();

    // Query all browsers in parallel
    let mut tasks: Vec<_> = Vec::new();
    for provider in providers {
        let query_str = query.to_string();
        let browser = provider.browser();
        let freshness = cache_freshness_secs;
        let task = async move {
            let result = provider.search_db(&query_str, freshness).await;
            (browser, result)
        }
        .boxed();
        tasks.push(task);
    }

    let results = future::join_all(tasks).await;

    // Collect all entries from all browsers
    let mut all_entries = Vec::new();
    for (browser, result) in results {
        match result {
            Ok(entries) => all_entries.extend(entries),
            Err(e) => {
                let error_msg = e.to_string().to_lowercase();
                if !error_msg.contains("operation not permitted")
                    && !error_msg.contains("permission denied")
                    && !error_msg.contains("full disk access")
                {
                    tracing::debug!(
                        "Warning: Failed to search {} database: {}",
                        browser.as_str(),
                        e
                    );
                }
            }
        }
    }

    // If query is empty, return recent entries
    if query.is_empty() {
        all_entries.sort_by(|a, b| b.last_visit.cmp(&a.last_visit));
        return Ok(all_entries
            .into_iter()
            .take(limit)
            .map(|e| (e, 0))
            .collect());
    }

    let entries_with_base_scores: Vec<(usize, i64)> = all_entries
        .iter()
        .enumerate()
        .map(|(idx, entry)| {
            let title_score = matcher.fuzzy_match(&entry.title, query).unwrap_or(0);
            let url_score = matcher.fuzzy_match(&entry.url, query).unwrap_or(0);
            let base_score = title_score.max(url_score);
            (idx, base_score)
        })
        .collect();

    let scored_indices =
        score_and_rank_indices(&all_entries, entries_with_base_scores, limit, None);

    Ok(scored_indices
        .into_iter()
        .map(|(idx, score)| (all_entries[idx].clone(), score))
        .collect())
}
