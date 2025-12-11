use crate::browsers::HistoryEntry;
use chrono::{DateTime, Utc};
use std::fmt::Write;

const FORMAT_SEPARATOR: &str = "---\n";

#[derive(Debug, Clone, clap::ValueEnum)]
pub enum OutputFormat {
    Plain,
    Json,
    UrlOnly,
}

pub fn format_results(results: &[(HistoryEntry, i64)], output_format: &OutputFormat) -> String {
    match *output_format {
        OutputFormat::Plain => format_plain(results),
        OutputFormat::Json => format_json(results),
        OutputFormat::UrlOnly => format_url_only(results),
    }
}

fn format_plain(results: &[(HistoryEntry, i64)]) -> String {
    let mut output = String::new();

    for (entry, _score) in results {
        output.push_str(&entry.title);
        output.push('\n');
        output.push_str(&entry.url);
        output.push('\n');

        let browser_str = entry.browser.as_str();
        let time_str = format_time_ago(&entry.last_visit);
        writeln!(
            output,
            "[{browser_str}] • {time_str} • {} visits",
            entry.visit_count
        )
        .unwrap();
        output.push_str(FORMAT_SEPARATOR);
    }

    output
}

fn format_json(results: &[(HistoryEntry, i64)]) -> String {
    let json_entries: Vec<serde_json::Value> = results
        .iter()
        .map(|(entry, _score)| {
            serde_json::json!({
                "url": entry.url,
                "title": entry.title,
                "browser": entry.browser.as_str().to_lowercase(),
                "visit_count": entry.visit_count,
                "last_visit": entry.last_visit.to_rfc3339(),
            })
        })
        .collect();

    serde_json::to_string(&json_entries).unwrap_or_else(|_| "[]".to_string())
}

fn format_url_only(results: &[(HistoryEntry, i64)]) -> String {
    results
        .iter()
        .map(|(entry, _)| entry.url.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn format_time_ago(dt: &DateTime<Utc>) -> String {
    let now = Utc::now();
    let duration = now - *dt;

    if duration.num_days() > 0 {
        format!("{} days ago", duration.num_days())
    } else if duration.num_hours() > 0 {
        format!("{} hours ago", duration.num_hours())
    } else if duration.num_minutes() > 0 {
        format!("{} minutes ago", duration.num_minutes())
    } else {
        dt.format("%Y-%m-%d %H:%M").to_string()
    }
}
