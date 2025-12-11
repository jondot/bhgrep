use crate::browsers::HistoryEntry;
use chrono::{DateTime, Utc};

pub struct ScoringConfig {
    pub base_weight: f64,
    pub recency_weight: f64,
    pub visit_weight: f64,
    pub max_recency_bonus: f64,
    pub max_visit_bonus: f64,
    pub recency_decay_days: i64,
    pub max_visit_count: u64,
}

impl Default for ScoringConfig {
    fn default() -> Self {
        Self {
            base_weight: 0.7,
            recency_weight: 0.2,
            visit_weight: 0.1,
            max_recency_bonus: 20.0,
            max_visit_bonus: 10.0,
            recency_decay_days: 365,
            max_visit_count: 100,
        }
    }
}

// Scoring combines: base match (70%), recency bonus (20%, decays over 365 days), visit count bonus (10%, caps at 100 visits)
// Precision loss and truncation are acceptable for scoring calculations
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
pub fn calculate_score(
    base_score: i64,
    entry: &HistoryEntry,
    now: DateTime<Utc>,
    config: Option<&ScoringConfig>,
) -> i64 {
    let default_config = ScoringConfig::default();
    let config = config.unwrap_or(&default_config);

    let days_ago = (now - entry.last_visit).num_days();
    let recency_factor = ((config.recency_decay_days as f64 - days_ago as f64)
        / config.recency_decay_days as f64)
        .clamp(0.0, 1.0);
    let recency_bonus = recency_factor * config.max_recency_bonus;

    let visit_factor = (entry.visit_count.min(config.max_visit_count) as f64
        / config.max_visit_count as f64)
        .min(1.0);
    let visit_bonus = visit_factor * config.max_visit_bonus;

    (base_score as f64 * config.base_weight
        + recency_bonus * config.recency_weight
        + visit_bonus * config.visit_weight) as i64
}

pub fn score_and_rank_indices(
    entries: &[HistoryEntry],
    entries_with_base_scores: Vec<(usize, i64)>,
    limit: usize,
    config: Option<&ScoringConfig>,
) -> Vec<(usize, i64)> {
    let now = Utc::now();
    let default_config = ScoringConfig::default();
    let config = config.unwrap_or(&default_config);

    let mut scored: Vec<(usize, i64)> = entries_with_base_scores
        .into_iter()
        .filter_map(|(idx, base_score)| {
            if base_score == 0 {
                return None;
            }

            let final_score = calculate_score(base_score, &entries[idx], now, Some(config));

            Some((idx, final_score))
        })
        .collect();

    scored.sort_by(|a, b| b.1.cmp(&a.1));

    if limit > 0 {
        scored.into_iter().take(limit).collect()
    } else {
        scored
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browsers::Browser;

    fn create_test_entry(visit_count: u64, days_ago: i64) -> HistoryEntry {
        let last_visit = Utc::now() - chrono::Duration::days(days_ago);
        HistoryEntry {
            url: "https://example.com".to_string(),
            title: "Example".to_string(),
            browser: Browser::Chrome,
            visit_count,
            last_visit,
        }
    }

    #[test]
    fn test_scoring_recent_high_visits() {
        let entry = create_test_entry(100, 1);
        let now = Utc::now();
        let base_score = 100;

        let score = calculate_score(base_score, &entry, now, None);
        assert!((70..=80).contains(&score));
    }

    #[test]
    fn test_scoring_old_low_visits() {
        let entry = create_test_entry(1, 400);
        let now = Utc::now();
        let base_score = 50;

        let score = calculate_score(base_score, &entry, now, None);
        assert!((30..=40).contains(&score));
    }

    #[test]
    fn test_scoring_zero_base() {
        let entry = create_test_entry(50, 10);
        let now = Utc::now();
        let base_score = 0;

        let score = calculate_score(base_score, &entry, now, None);
        assert!(score < 10);
    }

    #[test]
    fn test_score_and_rank_filters_zero_scores() {
        let entries = vec![
            create_test_entry(10, 5),
            create_test_entry(20, 10),
            create_test_entry(30, 15),
        ];
        let entries_with_base_scores = vec![
            (0, 100),
            (1, 0), // Should be filtered out
            (2, 50),
        ];

        let scored_indices = score_and_rank_indices(&entries, entries_with_base_scores, 0, None);
        let results: Vec<(HistoryEntry, i64)> = scored_indices
            .into_iter()
            .map(|(idx, score)| (entries[idx].clone(), score))
            .collect();

        assert_eq!(results.len(), 2);
        assert!(results[0].1 >= results[1].1);
    }

    #[test]
    fn test_score_and_rank_applies_limit() {
        let entries: Vec<HistoryEntry> = (0..10)
            .map(|i| create_test_entry(i as u64, i as i64))
            .collect();
        let entries_with_base_scores: Vec<(usize, i64)> =
            (0..10).map(|i| (i, 100 - i as i64)).collect();

        let scored_indices = score_and_rank_indices(&entries, entries_with_base_scores, 5, None);
        let results: Vec<(HistoryEntry, i64)> = scored_indices
            .into_iter()
            .map(|(idx, score)| (entries[idx].clone(), score))
            .collect();

        assert_eq!(results.len(), 5);
        for i in 0..results.len().saturating_sub(1) {
            assert!(results[i].1 >= results[i + 1].1);
        }
    }

    #[test]
    fn test_score_and_rank_sorts_by_score() {
        let entries = vec![
            create_test_entry(10, 5),
            create_test_entry(20, 10),
            create_test_entry(30, 15),
        ];
        let entries_with_base_scores = vec![(0, 50), (1, 100), (2, 25)];

        let scored_indices = score_and_rank_indices(&entries, entries_with_base_scores, 0, None);
        let results: Vec<(HistoryEntry, i64)> = scored_indices
            .into_iter()
            .map(|(idx, score)| (entries[idx].clone(), score))
            .collect();

        assert_eq!(results.len(), 3);
        assert!(results[0].1 >= results[1].1);
        assert!(results[1].1 >= results[2].1);
    }
}
