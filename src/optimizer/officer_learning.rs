//! Per-officer performance scores for learning-based warm start in crew generation.
//!
//! Maintains scores per hostile, ship and officer derived from optimization history.
//! [`crate::optimizer::crew_draw`] uses them to seat below-decks officers who were in strong
//! crews of the same fight more often.

use crate::data::optimize_history::OptimizeHistoryEntry;
use crate::optimizer::ranking::{RankedCrewResult, RankingScore};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// On-disk shape version for `officer_learning.json`.
pub const OFFICER_LEARNING_SCHEMA: u32 = 1;

/// Per-officer performance score derived from optimization history.
/// Higher score = officer appeared more frequently in top-ranked crews for this matchup.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfficerPerformanceScores {
    /// On-disk shape version. `0` on files written before versioning; those are adopted as-is
    /// rather than discarded (see [`crate::data::optimize_history::load_officer_scores`]).
    #[serde(default)]
    schema: u32,
    /// `data` segment of the [`crate::data::optimize_fingerprint::ReuseFingerprint`] these scores
    /// were accumulated under. Keys are officer **names**, so a catalog change can orphan them —
    /// the loader resets on mismatch. Engine and profile changes are irrelevant here: these scores
    /// only bias candidate sampling, they never become a reported metric.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    data_fingerprint: Option<String>,
    /// Scores by hostile, ship and officer name. JSON only takes text as a key, and sorted maps
    /// write the same scores as the same file.
    scores: BTreeMap<String, BTreeMap<String, BTreeMap<String, f64>>>,
    /// Minimum score assigned to officers with no history (ensures all have non-zero prob).
    floor: f64,
    /// Exploration rate: the share of crews that do not use the scores.
    /// Default: 0.20 (20% exploration).
    epsilon: f64,
    /// Exponential decay factor for the scores of a fight that is searched again.
    /// Default: 0.95 (each of its searches retains 95% of the prior scores).
    decay: f64,
}

impl Default for OfficerPerformanceScores {
    fn default() -> Self {
        Self {
            schema: OFFICER_LEARNING_SCHEMA,
            data_fingerprint: None,
            scores: BTreeMap::new(),
            floor: 0.01,
            epsilon: 0.20,
            decay: 0.95,
        }
    }
}

impl OfficerPerformanceScores {
    /// Create with default parameters (0.01 floor, 0.20 epsilon, 0.95 decay).
    pub fn new() -> Self {
        Self::default()
    }

    /// Create with custom parameters.
    pub fn with_params(floor: f64, epsilon: f64, decay: f64) -> Self {
        Self {
            schema: OFFICER_LEARNING_SCHEMA,
            data_fingerprint: None,
            scores: BTreeMap::new(),
            floor: floor.max(0.0),
            epsilon: epsilon.clamp(0.0, 1.0),
            decay: decay.clamp(0.0, 1.0),
        }
    }

    /// Catalog fingerprint these scores were accumulated under, if recorded.
    pub fn data_fingerprint(&self) -> Option<&str> {
        self.data_fingerprint.as_deref()
    }

    /// Stamp the catalog fingerprint (and current schema) before persisting.
    pub fn set_data_fingerprint(&mut self, fingerprint: &str) {
        self.schema = OFFICER_LEARNING_SCHEMA;
        self.data_fingerprint = Some(fingerprint.to_string());
    }

    /// Whether these scores may be carried into a run whose catalog fingerprint is `expected`.
    ///
    /// A file with no recorded fingerprint is adopted rather than discarded: there is no evidence it
    /// is stale, and these scores are only a sampling bias, never a reported number.
    pub fn is_compatible_with_data_fingerprint(&self, expected: Option<&str>) -> bool {
        if self.schema > OFFICER_LEARNING_SCHEMA {
            return false;
        }
        match (self.data_fingerprint.as_deref(), expected) {
            (Some(stored), Some(expected)) => stored == expected,
            (Some(_), None) => true,
            (None, _) => true,
        }
    }

    /// Update scores from a set of ranked optimization results.
    ///
    /// For each result in `ranked`, officers appearing in higher-ranked crews receive
    /// a larger score increment. The increment for the K-th ranked crew is `1.0 / (K + 1)`,
    /// so the top-ranked crew's officers get +1.0, second gets +0.5, etc.
    ///
    /// The scores of the same fight are decayed by `self.decay` first, so that its old history
    /// fades. Other fights keep theirs: once all scores of a fight are down at the floor, its crews
    /// would get any below-decks officers, and the search would be weaker than without scores.
    pub fn update_from_results(&mut self, ranked: &[RankedCrewResult], hostile: &str, ship: &str) {
        let fight = self
            .scores
            .entry(hostile.to_string())
            .or_default()
            .entry(ship.to_string())
            .or_default();
        for score in fight.values_mut() {
            *score *= self.decay;
        }

        // Add increments from ranked results (higher rank = larger increment)
        for (rank, result) in ranked.iter().enumerate() {
            let increment = 1.0 / (rank as f64 + 1.0);
            for name in std::iter::once(&result.captain)
                .chain(&result.bridge)
                .chain(&result.below_decks)
            {
                *fight.entry(name.clone()).or_insert(0.0) += increment;
            }
        }
    }

    /// Scores of the officers in earlier searches of a fight.
    fn fight(&self, hostile: &str, ship: &str) -> Option<&BTreeMap<String, f64>> {
        self.scores.get(hostile)?.get(ship)
    }

    /// Get the score for an officer in a specific matchup context.
    /// Returns at least `self.floor` so no officer has zero probability.
    pub fn get_score(&self, officer_name: &str, hostile: &str, ship: &str) -> f64 {
        self.fight(hostile, ship)
            .and_then(|fight| fight.get(officer_name).copied())
            .unwrap_or(self.floor)
            .max(self.floor)
    }

    /// Which officers of `pool` did well in earlier searches of a fight. `None` if it has none.
    pub(crate) fn choice(
        &self,
        pool: &[String],
        hostile: &str,
        ship: &str,
    ) -> Option<LearnedChoice> {
        self.fight(hostile, ship)?;
        Some(LearnedChoice {
            epsilon: self.epsilon,
            score_sums: pool
                .iter()
                .scan(0.0, |sum, name| {
                    *sum += self.get_score(name, hostile, ship);
                    Some(*sum)
                })
                .collect(),
        })
    }

    /// Number of entries in the score map.
    pub fn len(&self) -> usize {
        self.scores
            .values()
            .flat_map(BTreeMap::values)
            .map(BTreeMap::len)
            .sum()
    }

    /// Whether the score map is empty.
    pub fn is_empty(&self) -> bool {
        self.scores.is_empty()
    }

    /// Set the exploration rate (epsilon). 0.0 = always weighted, 1.0 = always uniform.
    pub fn set_epsilon(&mut self, epsilon: f64) {
        self.epsilon = epsilon.clamp(0.0, 1.0);
    }
}

/// A choice of officers from one pool, weighted by their scores.
pub(crate) struct LearnedChoice {
    epsilon: f64,
    /// For each officer, the scores of the pool added up to this officer.
    score_sums: Vec<f64>,
}

impl LearnedChoice {
    /// Whether a crew uses the scores. A share of `epsilon` of all crews does not, so that the
    /// search still tries other officers. `u` is a uniform number below 1, as for [`Self::place`].
    pub(crate) fn applies(&self, u: f64) -> bool {
        u >= self.epsilon
    }

    /// Place of the officer that `u` picks.
    pub(crate) fn place(&self, u: f64) -> usize {
        let last = self.score_sums.len() - 1;
        let target = u * self.score_sums[last];
        self.score_sums
            .partition_point(|&sum| sum <= target)
            .min(last)
    }
}

/// Build per-officer performance scores from a stored optimize-history entry.
///
/// Converts the entry's top crew records into ranked results, then calls
/// [`OfficerPerformanceScores::update_from_results`] to populate scores.
/// Returns an empty (all-floor) score set when the entry has no crews.
///
/// Decay and epsilon use the default values (0.95 decay, 0.20 epsilon, 0.01 floor).
/// Use [`OfficerPerformanceScores::with_params`] for custom parameters.
pub fn build_from_history_entry(
    entry: &OptimizeHistoryEntry,
    hostile: &str,
    ship: &str,
) -> OfficerPerformanceScores {
    let mut scores = OfficerPerformanceScores::new();
    if entry.crews.is_empty() {
        return scores;
    }

    let ranked: Vec<RankedCrewResult> = entry
        .crews
        .iter()
        .map(|crew| RankedCrewResult {
            unsupported_crew_health_effects: None,
            captain: crew.captain.clone(),
            bridge: crew.bridge.clone(),
            below_decks: crew.below_decks.clone(),
            trials_run: crew.trials_run,
            win_rate: crew.win_rate,
            win_rate_ci_low: crew.win_rate_ci_low,
            win_rate_ci_high: crew.win_rate_ci_high,
            stall_rate: crew.stall_rate,
            stall_rate_ci_low: crew.stall_rate_ci_low,
            stall_rate_ci_high: crew.stall_rate_ci_high,
            loss_rate: crew.loss_rate,
            loss_rate_ci_low: crew.loss_rate_ci_low,
            loss_rate_ci_high: crew.loss_rate_ci_high,
            r1_kill_rate: crew.r1_kill_rate,
            r1_kill_rate_ci_low: crew.r1_kill_rate_ci_low,
            r1_kill_rate_ci_high: crew.r1_kill_rate_ci_high,
            avg_hull_remaining: crew.avg_hull_remaining,
            avg_hull_remaining_ci_low: crew.avg_hull_remaining_ci_low,
            avg_hull_remaining_ci_high: crew.avg_hull_remaining_ci_high,
            avg_defender_hull_remaining: crew.avg_defender_hull_remaining,
            avg_defender_hull_remaining_ci_low: crew.avg_defender_hull_remaining_ci_low,
            avg_defender_hull_remaining_ci_high: crew.avg_defender_hull_remaining_ci_high,
            score: RankingScore {
                value: crew.win_rate as f32,
            },
            chain: crew.chain.clone(),
            loot_per_hull: crew.loot_per_hull.clone(),
            loot_per_kill: crew.loot_per_kill.clone(),
            expected_hull_damage: None,
        })
        .collect();

    scores.update_from_results(&ranked, hostile, ship);
    scores
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_score(
        scores: &mut OfficerPerformanceScores,
        hostile: &str,
        ship: &str,
        officer: &str,
        score: f64,
    ) {
        scores
            .scores
            .entry(hostile.into())
            .or_default()
            .entry(ship.into())
            .or_default()
            .insert(officer.into(), score);
    }

    #[test]
    fn empty_scores_return_floor() {
        let scores = OfficerPerformanceScores::new();
        assert!((scores.get_score("unknown", "swarm", "enterprise") - 0.01).abs() < 1e-9);
    }

    #[test]
    fn update_from_results_increases_scores() {
        let mut scores = OfficerPerformanceScores::new();
        // Create a minimal ranked result (just needs officer names)
        let result = crate::optimizer::ranking::RankedCrewResult {
            unsupported_crew_health_effects: None,
            captain: "Kirk".into(),
            bridge: vec!["Spock".into(), "McCoy".into()],
            below_decks: vec!["Scotty".into(), "Sulu".into(), "Uhura".into()],
            trials_run: 100,
            win_rate: 0.9,
            win_rate_ci_low: 0.85,
            win_rate_ci_high: 0.95,
            stall_rate: 0.05,
            stall_rate_ci_low: 0.0,
            stall_rate_ci_high: 0.1,
            loss_rate: 0.05,
            loss_rate_ci_low: 0.0,
            loss_rate_ci_high: 0.1,
            r1_kill_rate: 0.3,
            r1_kill_rate_ci_low: 0.0,
            r1_kill_rate_ci_high: 1.0,
            avg_hull_remaining: 0.5,
            avg_hull_remaining_ci_low: 0.0,
            avg_hull_remaining_ci_high: 1.0,
            avg_defender_hull_remaining: 0.0,
            avg_defender_hull_remaining_ci_low: 0.0,
            avg_defender_hull_remaining_ci_high: 0.0,
            score: crate::optimizer::ranking::RankingScore { value: 0.82 },
            chain: None,
            loot_per_hull: None,
            loot_per_kill: None,
            expected_hull_damage: None,
        };

        scores.update_from_results(&[result], "romulan", "defiant");
        // Rank 0 → increment 1.0 for all 6 officers
        assert!((scores.get_score("Kirk", "romulan", "defiant") - 1.0).abs() < 1e-9);
        assert!((scores.get_score("Spock", "romulan", "defiant") - 1.0).abs() < 1e-9);
        // Unknown officer still gets floor
        assert!((scores.get_score("Unknown", "romulan", "defiant") - 0.01).abs() < 1e-9);
    }

    #[test]
    fn decay_reduces_old_scores_on_update() {
        let mut scores = OfficerPerformanceScores::with_params(0.01, 0.2, 0.5);
        let result = crate::optimizer::ranking::RankedCrewResult {
            unsupported_crew_health_effects: None,
            captain: "Kirk".into(),
            bridge: vec!["Spock".into(), "McCoy".into()],
            below_decks: vec!["Scotty".into(), "Sulu".into(), "Uhura".into()],
            trials_run: 100,
            win_rate: 0.9,
            win_rate_ci_low: 0.85,
            win_rate_ci_high: 0.95,
            stall_rate: 0.05,
            stall_rate_ci_low: 0.0,
            stall_rate_ci_high: 0.1,
            loss_rate: 0.05,
            loss_rate_ci_low: 0.0,
            loss_rate_ci_high: 0.1,
            r1_kill_rate: 0.3,
            r1_kill_rate_ci_low: 0.0,
            r1_kill_rate_ci_high: 1.0,
            avg_hull_remaining: 0.5,
            avg_hull_remaining_ci_low: 0.0,
            avg_hull_remaining_ci_high: 1.0,
            avg_defender_hull_remaining: 0.0,
            avg_defender_hull_remaining_ci_low: 0.0,
            avg_defender_hull_remaining_ci_high: 0.0,
            score: crate::optimizer::ranking::RankingScore { value: 0.82 },
            chain: None,
            loot_per_hull: None,
            loot_per_kill: None,
            expected_hull_damage: None,
        };
        scores.update_from_results(std::slice::from_ref(&result), "romulan", "defiant");
        let after_first = scores.get_score("Kirk", "romulan", "defiant");
        assert!((after_first - 1.0).abs() < 1e-9);

        scores.update_from_results(&[result], "romulan", "defiant");
        let after_second = scores.get_score("Kirk", "romulan", "defiant");
        // 1.0 * 0.5 + 1.0 = 1.5
        assert!((after_second - 1.5).abs() < 1e-9);
    }

    #[test]
    fn a_search_leaves_the_scores_of_other_fights_alone() {
        let mut scores = OfficerPerformanceScores::new();
        for (hostile, ship) in [
            ("swarm", "enterprise"),
            ("gorn", "enterprise"),
            ("gorn", "saladin"),
        ] {
            set_score(&mut scores, hostile, ship, "Kirk", 2.0);
        }
        scores.update_from_results(&[], "gorn", "enterprise");
        assert_eq!(scores.get_score("Kirk", "gorn", "enterprise"), 1.9);
        assert_eq!(scores.get_score("Kirk", "gorn", "saladin"), 2.0);
        assert_eq!(scores.get_score("Kirk", "swarm", "enterprise"), 2.0);
    }

    #[test]
    fn officers_are_chosen_in_proportion_to_their_scores() {
        let mut scores = OfficerPerformanceScores::with_params(1.0, 0.25, 1.0);
        set_score(&mut scores, "swarm", "enterprise", "Strong", 3.0);
        let pool = ["New", "Strong", "Other"].map(String::from);
        let choice = scores
            .choice(&pool, "swarm", "enterprise")
            .expect("the fight has scores");

        let places = [0.0, 0.19, 0.2, 0.5, 0.79, 0.8, 0.99].map(|u| choice.place(u));
        assert_eq!(places, [0, 0, 1, 1, 1, 2, 2]);
        assert!(!choice.applies(0.24), "a quarter of the crews ignore them");
        assert!(choice.applies(0.25));
    }

    #[test]
    fn a_fight_without_scores_has_no_learned_choice() {
        let mut scores = OfficerPerformanceScores::new();
        set_score(&mut scores, "swarm", "enterprise", "Strong", 3.0);
        let pool = ["Strong".to_string()];
        assert!(scores.choice(&pool, "swarm", "saladin").is_none());
        assert!(scores.choice(&pool, "gorn", "enterprise").is_none());
    }
}
