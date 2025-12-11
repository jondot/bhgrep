mod browsers;
mod error;
mod output;
mod scoring;
mod search;
mod tui;

use anyhow::{Context, Result};
use arboard::Clipboard;
use browsers::Browser;
use clap::{Parser, ValueEnum};
use output::{format_results, OutputFormat};
use search::{search_with_strategy, FUZZY_MATCHING, REGEX_MATCHING};
use std::process;
use std::sync::Arc;
use std::time::Instant;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum SearchMode {
    /// Load all history to memory, then fuzzy search (faster queries, slower startup)
    Fuzzy,
    /// Query database directly on each search (faster startup, slower queries)
    Db,
    /// Load all history to memory, then regex search (case-insensitive)
    Regex,
}

#[derive(Parser)]
#[command(name = "bhgrep")]
#[command(about = "Fuzzy search over browser history")]
struct Args {
    /// Search query (enables non-interactive mode)
    #[arg(short, long)]
    query: Option<String>,

    /// Limit number of results
    #[arg(short, long, default_value = "10")]
    limit: usize,

    /// Output format
    #[arg(long, default_value = "plain", value_enum)]
    format: OutputFormat,

    /// Open first result in browser
    #[arg(long)]
    open: bool,

    /// Copy first result URL to clipboard
    #[arg(long)]
    copy: bool,

    /// Filter by specific browser
    #[arg(long, value_enum)]
    browser: Option<Browser>,

    /// Search mode: fuzzy (load to memory), db (query directly), or regex (regex search)
    #[arg(long, default_value = "fuzzy", value_enum)]
    mode: SearchMode,

    /// Cache freshness in seconds (how old cached DB can be before re-copying)
    #[arg(long, default_value = "600")]
    cache_freshness: u64,
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .init();

    if let Err(e) = run().await {
        tracing::debug!("Error: {}", e);
        process::exit(1);
    }
}

fn copy_to_clipboard(url: &str) -> Result<()> {
    let mut clipboard = Clipboard::new().context("Failed to initialize clipboard")?;
    clipboard
        .set_text(url)
        .context("Failed to copy to clipboard")?;
    println!("Copied to clipboard: {url}");
    Ok(())
}

async fn load_history_for_mode(
    browsers: Option<&[Browser]>,
    cache_freshness: u64,
    mode_name: &str,
) -> Result<Option<(Vec<browsers::HistoryEntry>, Vec<Browser>)>> {
    tracing::debug!("Loading browser history ({} mode)...", mode_name);
    let load_start = Instant::now();
    let (entries, loaded_browsers) = browsers::load_history(browsers, cache_freshness)
        .await
        .context("Failed to load browser history")?;
    let load_time = load_start.elapsed();
    tracing::debug!(
        "Loaded {} history entries from {} browser(s) in {:.2}s",
        entries.len(),
        loaded_browsers.len(),
        load_time.as_secs_f64()
    );

    if entries.is_empty() {
        tracing::debug!("No browser history found. Make sure at least one browser is installed and has history.");
        return Ok(None);
    }
    Ok(Some((entries, loaded_browsers)))
}

async fn run() -> Result<()> {
    let args = Args::parse();

    let browsers: Option<Vec<Browser>> = args.browser.map(|b| vec![b]);

    let history_data = match args.mode {
        SearchMode::Fuzzy => {
            load_history_for_mode(browsers.as_deref(), args.cache_freshness, "fuzzy").await?
        }
        SearchMode::Regex => {
            load_history_for_mode(browsers.as_deref(), args.cache_freshness, "regex").await?
        }
        SearchMode::Db => {
            tracing::debug!("DB mode: No preloading, will query databases directly");
            None
        }
    };

    if let Some(query) = args.query {
        let results = match args.mode {
            SearchMode::Fuzzy => {
                let (entries, _) = history_data.as_ref().unwrap();
                search_with_strategy(
                    Box::new(FUZZY_MATCHING),
                    &query,
                    Arc::new(entries.clone()),
                    args.limit,
                )
                .await
            }
            SearchMode::Regex => {
                let (entries, _) = history_data.as_ref().unwrap();
                search_with_strategy(
                    Box::new(REGEX_MATCHING),
                    &query,
                    Arc::new(entries.clone()),
                    args.limit,
                )
                .await
            }
            SearchMode::Db => browsers::search_databases(
                &query,
                browsers.as_deref(),
                args.limit,
                args.cache_freshness,
            )
            .await
            .context("Failed to search databases")?,
        };

        if results.is_empty() {
            tracing::debug!("No results found for query: {}", query);
            if args.open || args.copy {
                process::exit(1);
            }
            return Ok(());
        }

        if args.open {
            let url = &results[0].0.url;
            webbrowser::open(url).context("Failed to open browser")?;
            return Ok(());
        }

        if args.copy {
            let url = &results[0].0.url;
            copy_to_clipboard(url)?;
            return Ok(());
        }

        let output = format_results(&results, &args.format);
        print!("{output}");
    } else {
        match tui::run_tui(history_data.as_ref(), args.mode, args.cache_freshness).await? {
            tui::AppAction::Open(url) => {
                webbrowser::open(&url).context("Failed to open browser")?;
            }
            tui::AppAction::CopyOnly(_)
            | tui::AppAction::UpdateSearch
            | tui::AppAction::Quit
            | tui::AppAction::Continue => {}
        }
    }

    Ok(())
}
