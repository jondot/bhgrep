use crate::browsers::HistoryEntry;
use crate::scoring::score_and_rank_indices;
use fuzzy_matcher::skim::SkimMatcherV2;
use fuzzy_matcher::FuzzyMatcher;
use regex::RegexBuilder;
use std::sync::{Arc, OnceLock};

const REGEX_SCORE_BOTH_MATCH: i64 = 100;
const REGEX_SCORE_SINGLE_MATCH: i64 = 50;

static MATCHER: OnceLock<SkimMatcherV2> = OnceLock::new();

fn get_matcher() -> &'static SkimMatcherV2 {
    MATCHER.get_or_init(SkimMatcherV2::default)
}

pub trait MatchingStrategy: Send {
    fn calculate_base_scores(
        &self,
        query: &str,
        entries: &[HistoryEntry],
    ) -> Option<Vec<(usize, i64)>>;
}

#[derive(Clone, Copy)]
pub struct FuzzyMatching;

impl MatchingStrategy for FuzzyMatching {
    fn calculate_base_scores(
        &self,
        query: &str,
        entries: &[HistoryEntry],
    ) -> Option<Vec<(usize, i64)>> {
        let matcher = get_matcher();

        let entries_with_base_scores: Vec<(usize, i64)> = entries
            .iter()
            .enumerate()
            .map(|(idx, entry)| {
                let title_score = matcher.fuzzy_match(&entry.title, query).unwrap_or(0);
                let url_score = matcher.fuzzy_match(&entry.url, query).unwrap_or(0);
                let base_score = title_score.max(url_score);
                (idx, base_score)
            })
            .collect();

        Some(entries_with_base_scores)
    }
}

#[derive(Clone, Copy)]
pub struct RegexMatching;

impl MatchingStrategy for RegexMatching {
    fn calculate_base_scores(
        &self,
        query: &str,
        entries: &[HistoryEntry],
    ) -> Option<Vec<(usize, i64)>> {
        let regex = RegexBuilder::new(query)
            .case_insensitive(true)
            .build()
            .ok()?;

        let entries_with_base_scores: Vec<(usize, i64)> = entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let title_matches = regex.is_match(&entry.title);
                let url_matches = regex.is_match(&entry.url);

                if !title_matches && !url_matches {
                    return None;
                }

                let base_score = if title_matches && url_matches {
                    REGEX_SCORE_BOTH_MATCH
                } else {
                    REGEX_SCORE_SINGLE_MATCH
                };

                Some((idx, base_score))
            })
            .collect();

        Some(entries_with_base_scores)
    }
}

pub async fn search_with_strategy(
    strategy: Box<dyn MatchingStrategy>,
    query: &str,
    entries: Arc<Vec<HistoryEntry>>,
    limit: usize,
) -> Vec<(HistoryEntry, i64)> {
    let query = query.to_string();
    let entries = Arc::clone(&entries);
    tokio::task::spawn_blocking(move || {
        if query.is_empty() {
            return entries.iter().take(limit).map(|e| (e.clone(), 0)).collect();
        }

        let Some(entries_with_base_scores) =
            strategy.calculate_base_scores(&query, entries.as_slice())
        else {
            return Vec::new();
        };

        let scored_indices =
            score_and_rank_indices(entries.as_slice(), entries_with_base_scores, limit, None);

        scored_indices
            .into_iter()
            .map(|(idx, score)| (entries[idx].clone(), score))
            .collect()
    })
    .await
    .unwrap_or_default()
}

pub static FUZZY_MATCHING: FuzzyMatching = FuzzyMatching;
pub static REGEX_MATCHING: RegexMatching = RegexMatching;
