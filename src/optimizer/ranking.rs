use crate::optimizer::chain::{chain_ranking_scalar, ChainSimulationSummary};
use crate::optimizer::crew_generator::CrewCandidate;
use crate::optimizer::loot::{
    fallback_unit_loot_per_hull_estimate, LootPerHullSummary, LootPerKillSummary,
};
use crate::optimizer::monte_carlo::SimulationResult;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// Search target for a single fight. Chain simulations have their own objectives.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Deserialize,
    Serialize,
    schemars::JsonSchema,
    PartialEq,
    Eq,
    clap::ValueEnum,
)]
#[value(rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum OptimizationObjective {
    #[default]
    Balanced,
    WinRate,
    RoundOne,
    HullRemaining,
    DamageDealt,
    LootPerHull,
    LootPerKill,
}

/// Point estimate and interval on the same scale. Higher is always better.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Estimate {
    pub value: f64,
    pub low: f64,
    pub high: f64,
}

// Both raw and ranked rows carry these exact Monte Carlo measurements.
macro_rules! estimate {
    ($objective:expr, $r:expr) => {{
        let r = $r;
        use OptimizationObjective::*;
        let (value, low, high) = match $objective {
            WinRate => (r.win_rate, r.win_rate_ci_low, r.win_rate_ci_high),
            RoundOne => (
                r.r1_kill_rate,
                r.r1_kill_rate_ci_low,
                r.r1_kill_rate_ci_high,
            ),
            HullRemaining => (
                r.avg_hull_remaining,
                r.avg_hull_remaining_ci_low,
                r.avg_hull_remaining_ci_high,
            ),
            // A placeholder has zeroes in all columns, including defender hull.
            DamageDealt if r.trials_run == 0 => (0.0, 0.0, 1.0),
            DamageDealt => (
                1.0 - r.avg_defender_hull_remaining,
                1.0 - r.avg_defender_hull_remaining_ci_high,
                1.0 - r.avg_defender_hull_remaining_ci_low,
            ),
            // Use unbuffed drops as a common unit for racing across crews on one target.
            LootPerKill => match r.loot_per_kill.as_ref() {
                Some(l) => (
                    l.expected_loot_per_attempt / l.base_drop_per_kill,
                    l.expected_loot_per_attempt_ci_low / l.base_drop_per_kill,
                    l.expected_loot_per_attempt_ci_high / l.base_drop_per_kill,
                ),
                None => (0.0, 0.0, 0.0),
            },
            LootPerHull => match r.loot_per_hull.as_ref() {
                Some(l) => (
                    l.normalized_score,
                    l.normalized_score_ci_low,
                    l.normalized_score_ci_high,
                ),
                None => fallback_unit_loot_per_hull_estimate(
                    r.trials_run,
                    r.win_rate,
                    r.win_rate_ci_low,
                    r.win_rate_ci_high,
                    r.avg_hull_remaining,
                    r.avg_hull_remaining_ci_low,
                    r.avg_hull_remaining_ci_high,
                ),
            },
            Balanced => (
                r.win_rate * 0.8 + r.avg_hull_remaining * 0.2,
                r.win_rate_ci_low * 0.8 + r.avg_hull_remaining_ci_low * 0.2,
                r.win_rate_ci_high * 0.8 + r.avg_hull_remaining_ci_high * 0.2,
            ),
        };
        Estimate { value, low, high }
    }};
}

macro_rules! strength {
    ($objective:expr, $r:expr, $captain:expr, $score:expr) => {{
        let r = $r;
        Strength {
            expected_hull_damage: r.expected_hull_damage,
            captain: $captain,
            chain_secondary: r.chain.as_ref().map(|c| c.secondary_mean_given_primary),
            estimate: estimate!($objective, r).value,
            score: $score,
            win_rate: r.win_rate,
            avg_hull_remaining: r.avg_hull_remaining,
            r1_kill_rate: r.r1_kill_rate,
            avg_defender_hull_remaining: r.avg_defender_hull_remaining,
        }
    }};
}

impl OptimizationObjective {
    pub(crate) fn is_loot(self) -> bool {
        matches!(self, Self::LootPerHull | Self::LootPerKill)
    }

    pub(crate) fn estimate(self, r: &SimulationResult) -> Estimate {
        estimate!(self, r)
    }

    pub(crate) fn ranked_estimate(self, r: &RankedCrewResult) -> Estimate {
        estimate!(self, r)
    }

    pub(crate) fn fitness(self, result: &SimulationResult) -> f32 {
        if let Some(ref c) = result.chain {
            chain_ranking_scalar(
                result.win_rate,
                result.avg_hull_remaining,
                c.secondary_objective,
                c.secondary_mean_given_primary,
            ) as f32
        } else if self == Self::Balanced {
            single_fight_ranking_score(result)
        } else {
            self.estimate(result).value as f32
        }
    }

    pub fn rank(self, simulation_results: Vec<SimulationResult>) -> Vec<RankedCrewResult> {
        rank_for(self, simulation_results)
    }
}

use std::collections::HashSet;

/// Default head size (when the client omits `novelty_diverse_top`) for MMR reordering of optimize results.
pub(crate) const DEFAULT_NOVELTY_DIVERSE_TOP: usize = 20;

#[derive(Debug, Clone, Copy, Serialize, Default)]
pub struct RankingScore {
    pub value: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct RankedCrewResult {
    /// Internal diagnostic; not persisted in historical wire rows.
    #[serde(skip)]
    pub unsupported_crew_health_effects: Option<bool>,
    pub captain: String,
    pub bridge: Vec<String>,
    pub below_decks: Vec<String>,
    /// Scout or exhaustive Monte Carlo trials backing this row (0 if unknown / synthetic).
    #[serde(default)]
    pub trials_run: usize,
    pub win_rate: f64,
    pub win_rate_ci_low: f64,
    pub win_rate_ci_high: f64,
    pub stall_rate: f64,
    pub stall_rate_ci_low: f64,
    pub stall_rate_ci_high: f64,
    pub loss_rate: f64,
    pub loss_rate_ci_low: f64,
    pub loss_rate_ci_high: f64,
    pub r1_kill_rate: f64,
    pub r1_kill_rate_ci_low: f64,
    pub r1_kill_rate_ci_high: f64,
    pub avg_hull_remaining: f64,
    pub avg_hull_remaining_ci_low: f64,
    pub avg_hull_remaining_ci_high: f64,
    pub avg_defender_hull_remaining: f64,
    pub avg_defender_hull_remaining_ci_low: f64,
    pub avg_defender_hull_remaining_ci_high: f64,
    pub score: RankingScore,
    /// Chain grind summary when optimize used sequential fights; primary = `win_rate`, secondary = `avg_hull_remaining`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain: Option<ChainSimulationSummary>,
    /// Single-fight effective loot per trip/hull summary when `objective == loot_per_hull`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loot_per_hull: Option<LootPerHullSummary>,
    /// Reward on a win and expected payout per attempt for the loot_per_kill objective.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loot_per_kill: Option<LootPerKillSummary>,
    /// Closed-form expected hull damage when ranked by linear eval (no Monte Carlo).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_hull_damage: Option<f64>,
}

/// Build ranked rows from linear-eval scores (pure expected hull damage, no Monte Carlo).
pub fn rank_results_by_expected_damage(scored: Vec<(CrewCandidate, f64)>) -> Vec<RankedCrewResult> {
    let mut scored = scored;
    scored.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| a.0.captain.cmp(&b.0.captain))
    });

    scored
        .into_iter()
        .map(|(candidate, damage)| RankedCrewResult {
            unsupported_crew_health_effects: None,
            captain: candidate.captain,
            bridge: candidate.bridge,
            below_decks: candidate.below_decks,
            trials_run: 0,
            win_rate: 0.0,
            win_rate_ci_low: 0.0,
            win_rate_ci_high: 0.0,
            stall_rate: 0.0,
            stall_rate_ci_low: 0.0,
            stall_rate_ci_high: 0.0,
            loss_rate: 0.0,
            loss_rate_ci_low: 0.0,
            loss_rate_ci_high: 0.0,
            r1_kill_rate: 0.0,
            r1_kill_rate_ci_low: 0.0,
            r1_kill_rate_ci_high: 0.0,
            avg_hull_remaining: 0.0,
            avg_hull_remaining_ci_low: 0.0,
            avg_hull_remaining_ci_high: 0.0,
            avg_defender_hull_remaining: 0.0,
            avg_defender_hull_remaining_ci_low: 0.0,
            avg_defender_hull_remaining_ci_high: 0.0,
            score: RankingScore {
                value: damage as f32,
            },
            chain: None,
            loot_per_hull: None,
            loot_per_kill: None,
            expected_hull_damage: Some(damage),
        })
        .collect()
}

/// Single-fight ranking score aligned with `0.8 * win_rate + 0.2 * avg_hull_remaining`.
///
/// When a matchup cannot be won solo (`win_rate == 0` and `avg_hull_remaining == 0`, e.g.
/// soloing a group armada), fall back to a strictly-dominated damage-contribution proxy
/// (`1e-6 * (1 - avg_defender_hull_remaining)`) for evaluated crews (`trials_run > 0`).
/// Even a single win at `MAX_SIMS = 100_000` scores `>= 8e-6`, so winning crews always
/// outrank non-winning crews, while tiered/genetic/refinement/MMR gain a real gradient
/// toward maximizing individual damage contribution.
pub(crate) fn single_fight_ranking_score(result: &SimulationResult) -> f32 {
    let base = result.win_rate * 0.8 + result.avg_hull_remaining * 0.2;
    if base > 0.0 || result.trials_run == 0 {
        base as f32
    } else {
        let damage_dealt =
            (1.0 - result.avg_defender_hull_remaining.clamp(0.0, 1.0)).clamp(0.0, 1.0);
        (damage_dealt * 1e-6) as f32
    }
}

pub fn rank_results(simulation_results: Vec<SimulationResult>) -> Vec<RankedCrewResult> {
    OptimizationObjective::Balanced.rank(simulation_results)
}

fn rank_for(
    objective: OptimizationObjective,
    simulation_results: Vec<SimulationResult>,
) -> Vec<RankedCrewResult> {
    let mut ranked: Vec<RankedCrewResult> = simulation_results
        .into_iter()
        .map(|result| {
            let score = objective.fitness(&result);
            RankedCrewResult {
                unsupported_crew_health_effects: result.unsupported_crew_health_effects,
                captain: result.candidate.captain,
                bridge: result.candidate.bridge,
                below_decks: result.candidate.below_decks,
                trials_run: result.trials_run,
                win_rate: result.win_rate,
                win_rate_ci_low: result.win_rate_ci_low,
                win_rate_ci_high: result.win_rate_ci_high,
                stall_rate: result.stall_rate,
                stall_rate_ci_low: result.stall_rate_ci_low,
                stall_rate_ci_high: result.stall_rate_ci_high,
                loss_rate: result.loss_rate,
                loss_rate_ci_low: result.loss_rate_ci_low,
                loss_rate_ci_high: result.loss_rate_ci_high,
                r1_kill_rate: result.r1_kill_rate,
                r1_kill_rate_ci_low: result.r1_kill_rate_ci_low,
                r1_kill_rate_ci_high: result.r1_kill_rate_ci_high,
                avg_hull_remaining: result.avg_hull_remaining,
                avg_hull_remaining_ci_low: result.avg_hull_remaining_ci_low,
                avg_hull_remaining_ci_high: result.avg_hull_remaining_ci_high,
                avg_defender_hull_remaining: result.avg_defender_hull_remaining,
                avg_defender_hull_remaining_ci_low: result.avg_defender_hull_remaining_ci_low,
                avg_defender_hull_remaining_ci_high: result.avg_defender_hull_remaining_ci_high,
                score: RankingScore { value: score },
                chain: result.chain,
                loot_per_hull: result.loot_per_hull,
                loot_per_kill: result.loot_per_kill,
                expected_hull_damage: result.expected_hull_damage,
            }
        })
        .collect();

    sort_for(objective, &mut ranked);

    ranked
}

/// Sort ranked rows in place: descending score (or, for linear-eval rows, descending
/// `expected_hull_damage`; for chain-grind rows, descending win_rate then avg_hull_remaining),
/// tie-broken deterministically. Extracted so ordering logic exists in exactly one place —
/// both [`rank_results`] and any caller that merges extra rows into an already-ranked list
/// (e.g. local refinement) sort through this same comparator.
pub fn sort_ranked_rows(rows: &mut [RankedCrewResult]) {
    sort_for(OptimizationObjective::Balanced, rows);
}

pub(crate) fn sort_for(objective: OptimizationObjective, rows: &mut [RankedCrewResult]) {
    rows.sort_by(|left, right| {
        compare_strength(
            objective,
            &strength!(objective, left, left.captain.as_str(), left.score.value),
            &strength!(objective, right, right.captain.as_str(), right.score.value),
        )
    });
}

/// Positions of `results` in the order of [`OptimizationObjective::rank`], keeping the deepest
/// evaluation per crew. `hashes` holds the stable hash of each crew; exact ties go to the lower
/// one. Neither the crews nor their results are copied, so this stays cheap for wide pools.
pub(crate) fn rank_order(
    objective: OptimizationObjective,
    results: &[SimulationResult],
    hashes: &[u64],
) -> Vec<usize> {
    debug_assert_eq!(results.len(), hashes.len());
    let mut by_hash: Vec<(u64, usize)> = hashes.iter().copied().zip(0..).collect();
    by_hash.par_sort_unstable();
    // Equal hashes are neighbors, in input order. At equal depth the later evaluation wins.
    by_hash.dedup_by(|later, kept| {
        let same_crew = later.0 == kept.0;
        if same_crew && results[later.1].trials_run >= results[kept.1].trials_run {
            kept.1 = later.1;
        }
        same_crew
    });
    let mut rows: Vec<(usize, Strength<'_>)> = by_hash
        .into_par_iter()
        .map(|(_, idx)| {
            let r = &results[idx];
            let captain = r.candidate.captain.as_str();
            (idx, strength!(objective, r, captain, objective.fitness(r)))
        })
        .collect();
    // A stable sort keeps the hash order of exact ties.
    rows.par_sort_by(|left, right| compare_strength(objective, &left.1, &right.1));
    rows.into_iter().map(|(idx, _)| idx).collect()
}

/// The measurements that decide the order of two crews.
struct Strength<'a> {
    expected_hull_damage: Option<f64>,
    captain: &'a str,
    chain_secondary: Option<f64>,
    estimate: f64,
    score: f32,
    win_rate: f64,
    avg_hull_remaining: f64,
    r1_kill_rate: f64,
    avg_defender_hull_remaining: f64,
}

/// [`std::cmp::Ordering::Less`] when `left` ranks before `right`.
fn compare_strength(
    objective: OptimizationObjective,
    left: &Strength<'_>,
    right: &Strength<'_>,
) -> std::cmp::Ordering {
    if let (Some(l), Some(r)) = (left.expected_hull_damage, right.expected_hull_damage) {
        return r
            .total_cmp(&l)
            .then_with(|| left.captain.cmp(right.captain));
    }
    if let (Some(l), Some(r)) = (left.chain_secondary, right.chain_secondary) {
        return right
            .win_rate
            .total_cmp(&left.win_rate)
            .then_with(|| r.total_cmp(&l))
            .then_with(|| right.avg_hull_remaining.total_cmp(&left.avg_hull_remaining));
    }
    if objective != OptimizationObjective::Balanced {
        return right
            .estimate
            .total_cmp(&left.estimate)
            .then_with(|| right.win_rate.total_cmp(&left.win_rate))
            .then_with(|| right.avg_hull_remaining.total_cmp(&left.avg_hull_remaining))
            .then_with(|| right.r1_kill_rate.total_cmp(&left.r1_kill_rate));
    }
    right
        .score
        .total_cmp(&left.score)
        .then_with(|| right.win_rate.total_cmp(&left.win_rate))
        .then_with(|| right.avg_hull_remaining.total_cmp(&left.avg_hull_remaining))
        .then_with(|| {
            left.avg_defender_hull_remaining
                .total_cmp(&right.avg_defender_hull_remaining)
        })
}

fn material_officer_set(r: &RankedCrewResult) -> HashSet<&str> {
    let mut s = HashSet::with_capacity(1 + r.bridge.len() + r.below_decks.len());
    s.insert(r.captain.as_str());
    for o in &r.bridge {
        s.insert(o.as_str());
    }
    for o in &r.below_decks {
        s.insert(o.as_str());
    }
    s
}

/// Relevance term for MMR: matches [`rank_results`] strength ordering (`RankingScore::value`).
fn mmr_relevance_value(r: &RankedCrewResult) -> f64 {
    r.score.value as f64
}

/// Jaccard similarity on the set of officer names (captain + bridge + below decks).
pub(crate) fn material_jaccard_similarity(a: &RankedCrewResult, b: &RankedCrewResult) -> f64 {
    let sa = material_officer_set(a);
    let sb = material_officer_set(b);
    let inter = sa.intersection(&sb).count();
    let union = sa.union(&sb).count();
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

/// Maximal Marginal Relevance on the strength-sorted list: reorders the first `diverse_top` positions
/// using officer-set overlap as redundancy, keeping the tail in original strength order.
///
/// `lambda` ∈ (0, 1]: higher values keep scores closer to pure strength ordering within the diverse head.
///
/// `history_anchors` — optional crews from past runs (e.g. `optimize_history`); each contributes to the
/// redundancy term like an already-selected row but is never emitted in the output.
pub fn apply_novelty_mmr_reordering(
    ranked: Vec<RankedCrewResult>,
    lambda: f32,
    diverse_top: usize,
    pool: usize,
    history_anchors: &[RankedCrewResult],
) -> Vec<RankedCrewResult> {
    let n = ranked.len();
    if n <= 1 || diverse_top == 0 {
        return ranked;
    }
    let lam = lambda as f64;
    if lam <= 0.0 || lam > 1.0 {
        return ranked;
    }

    let diverse = diverse_top.min(n).max(1);
    let pool = pool.max(diverse).min(n);
    if pool < 2 {
        return ranked;
    }

    // First pick is always the strongest crew in the pool (matches standard MMR anchor).
    let mut selected: Vec<usize> = vec![0];
    let mut remaining: Vec<usize> = (1..pool).collect();

    while selected.len() < diverse && !remaining.is_empty() {
        let mut best_j: usize = remaining[0];
        let mut best_score = f64::NEG_INFINITY;
        for &j in &remaining {
            let rel = mmr_relevance_value(&ranked[j]);
            let max_sim_selected = selected
                .iter()
                .map(|&i| material_jaccard_similarity(&ranked[j], &ranked[i]))
                .fold(0.0_f64, f64::max);
            let max_sim_anchors = history_anchors
                .iter()
                .map(|a| material_jaccard_similarity(&ranked[j], a))
                .fold(0.0_f64, f64::max);
            let max_sim = max_sim_selected.max(max_sim_anchors);
            let mmr = lam * rel - (1.0 - lam) * max_sim;
            if mmr > best_score || (mmr == best_score && j < best_j) {
                best_score = mmr;
                best_j = j;
            }
        }
        remaining.retain(|&x| x != best_j);
        selected.push(best_j);
    }

    let selected_set: HashSet<usize> = selected.iter().copied().collect();
    let mut out: Vec<RankedCrewResult> = Vec::with_capacity(n);
    for &i in &selected {
        out.push(ranked[i].clone());
    }
    for (i, crew) in ranked.iter().enumerate().take(pool) {
        if !selected_set.contains(&i) {
            out.push(crew.clone());
        }
    }
    for crew in ranked.iter().skip(pool) {
        out.push(crew.clone());
    }
    out
}

/// When `novelty_lambda` is set, reorders the head of the strength-sorted list for more diverse officer material.
pub fn apply_novelty_mmr_if_configured(
    ranked: Vec<RankedCrewResult>,
    novelty_lambda: Option<f32>,
    novelty_diverse_top: Option<usize>,
    novelty_pool_limit: Option<usize>,
    history_anchors: &[RankedCrewResult],
) -> Vec<RankedCrewResult> {
    let Some(lambda) = novelty_lambda else {
        return ranked;
    };
    let n = ranked.len();
    if n <= 1 {
        return ranked;
    }
    let diverse = novelty_diverse_top
        .unwrap_or(DEFAULT_NOVELTY_DIVERSE_TOP)
        .max(1)
        .min(n);
    let pool_default = (diverse.saturating_mul(5).max(64)).min(n);
    let pool = novelty_pool_limit
        .map(|p| p.max(diverse).min(n))
        .unwrap_or(pool_default)
        .min(n);
    apply_novelty_mmr_reordering(ranked, lambda, diverse, pool, history_anchors)
}

#[cfg(test)]
mod novelty_tests {
    use super::*;

    fn dummy(captain: &str, bridge: [&str; 2], below: &[&str], win_rate: f64) -> RankedCrewResult {
        RankedCrewResult {
            unsupported_crew_health_effects: None,
            captain: captain.to_string(),
            bridge: bridge.iter().map(|s| (*s).to_string()).collect(),
            below_decks: below.iter().map(|s| (*s).to_string()).collect(),
            trials_run: 0,
            win_rate,
            win_rate_ci_low: 0.0,
            win_rate_ci_high: 1.0,
            stall_rate: 0.0,
            stall_rate_ci_low: 0.0,
            stall_rate_ci_high: 0.0,
            loss_rate: 0.0,
            loss_rate_ci_low: 0.0,
            loss_rate_ci_high: 0.0,
            r1_kill_rate: 0.0,
            r1_kill_rate_ci_low: 0.0,
            r1_kill_rate_ci_high: 0.0,
            avg_hull_remaining: 0.5,
            avg_hull_remaining_ci_low: 0.0,
            avg_hull_remaining_ci_high: 1.0,
            avg_defender_hull_remaining: 0.0,
            avg_defender_hull_remaining_ci_low: 0.0,
            avg_defender_hull_remaining_ci_high: 0.0,
            score: RankingScore {
                value: win_rate as f32,
            },
            chain: None,
            loot_per_hull: None,
            loot_per_kill: None,
            expected_hull_damage: None,
        }
    }

    #[test]
    fn mmr_prefers_materially_different_second_slot_at_equal_win_rate() {
        let a = dummy("CapA", ["B1", "B2"], &["D1", "D2", "D3"], 0.6);
        let b = dummy("CapA", ["B1", "B2"], &["D1", "D2", "D4"], 0.6);
        let c = dummy("CapZ", ["X1", "X2"], &["Y1", "Y2", "Y3"], 0.6);
        let ranked = vec![a, b, c];
        let out = apply_novelty_mmr_reordering(ranked, 0.65, 2, 3, &[]);
        assert_eq!(out[0].captain, "CapA");
        // Second slot should be c (more different from CapA/B1/B2 than b is), not near-duplicate b.
        assert_eq!(out[1].captain, "CapZ");
    }

    #[test]
    fn mmr_lambda_one_preserves_pure_strength_head() {
        let crews: Vec<RankedCrewResult> = (0..4)
            .map(|i| {
                let wr = 0.9 - (i as f64) * 0.01;
                dummy("C", ["b1", "b2"], &["d1", "d2", "d3"], wr)
            })
            .collect();
        let out = apply_novelty_mmr_reordering(crews, 1.0, 3, 4, &[]);
        assert_eq!(out.len(), 4);
        assert!((out[0].win_rate - 0.9).abs() < 1e-9);
        assert!((out[1].win_rate - 0.89).abs() < 1e-9);
        assert!((out[2].win_rate - 0.88).abs() < 1e-9);
    }

    #[test]
    fn mmr_if_configured_none_lambda_returns_input_unchanged_even_with_extras() {
        let ranked = vec![
            dummy("A", ["b1", "b2"], &["d1", "d2", "d3"], 0.9),
            dummy("B", ["b1", "b2"], &["d1", "d2", "d4"], 0.8),
        ];
        let expected: Vec<String> = ranked.iter().map(|r| r.captain.clone()).collect();
        let out = apply_novelty_mmr_if_configured(ranked, None, Some(2), Some(64), &[]);
        assert_eq!(
            out.iter().map(|r| r.captain.as_str()).collect::<Vec<_>>(),
            expected.iter().map(|s| s.as_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn mmr_reordering_invalid_lambda_returns_unchanged() {
        let ranked = vec![
            dummy("A", ["b1", "b2"], &["d1", "d2", "d3"], 0.9),
            dummy("B", ["x1", "x2"], &["y1", "y2", "y3"], 0.8),
        ];
        let expected: Vec<String> = ranked.iter().map(|r| r.captain.clone()).collect();
        for bad_lambda in [0.0_f32, -0.5_f32, 1.000_000_1_f32] {
            let dup = ranked.clone();
            let out = apply_novelty_mmr_reordering(dup, bad_lambda, 2, 2, &[]);
            assert_eq!(
                out.iter().map(|r| r.captain.as_str()).collect::<Vec<_>>(),
                expected.iter().map(|s| s.as_str()).collect::<Vec<_>>(),
                "bad_lambda={bad_lambda}"
            );
        }
    }

    #[test]
    fn mmr_diverse_top_zero_is_noop() {
        let ranked = vec![
            dummy("A", ["b1", "b2"], &["d1", "d2", "d3"], 0.9),
            dummy("B", ["x1", "x2"], &["y1", "y2", "y3"], 0.8),
        ];
        let expected: Vec<String> = ranked.iter().map(|r| r.captain.clone()).collect();
        let out = apply_novelty_mmr_reordering(ranked, 0.65, 0, 4, &[]);
        assert_eq!(
            out.iter().map(|r| r.captain.as_str()).collect::<Vec<_>>(),
            expected.iter().map(|s| s.as_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn mmr_pool_composition_selected_then_remaining_pool_indices_then_tail() {
        // Strength order: P0 > P1 > P2 > P3 > P4 > P5 (same officer template for 0–1 = near dup).
        let p0 = dummy("P0", ["b1", "b2"], &["d1", "d2", "d3"], 0.95);
        let p1 = dummy("P1", ["b1", "b2"], &["d1", "d2", "d4"], 0.94);
        let p2 = dummy("P2", ["x1", "x2"], &["y1", "y2", "y3"], 0.93);
        let p3 = dummy("P3", ["x1", "x2"], &["y1", "y2", "y4"], 0.92);
        let p4 = dummy("P4", ["m1", "m2"], &["n1", "n2", "n3"], 0.50);
        let p5 = dummy("P5", ["m1", "m2"], &["n1", "n2", "n4"], 0.40);
        let ranked = vec![p0, p1, p2, p3, p4, p5];
        let out = apply_novelty_mmr_reordering(ranked, 0.65, 2, 4, &[]);
        assert_eq!(out.len(), 6);
        // Anchor P0; second pick favors material diversity → P2 over near-duplicate P1.
        assert_eq!(out[0].captain, "P0");
        assert_eq!(out[1].captain, "P2");
        // Remaining pool indices 1..4 not selected: P1 (idx 1), P3 (idx 3) in original order.
        assert_eq!(out[2].captain, "P1");
        assert_eq!(out[3].captain, "P3");
        // Beyond pool: unchanged tail in original list order.
        assert_eq!(out[4].captain, "P4");
        assert_eq!(out[5].captain, "P5");
    }

    #[test]
    fn mmr_very_low_lambda_prioritizes_diversity_over_small_win_rate_gap() {
        // Same captain/bridge; below_decks differ by one id — high Jaccard between adjacent rows.
        let near_a = dummy("Cap", ["B1", "B2"], &["D1", "D2", "D3"], 0.62);
        let near_b = dummy("Cap", ["B1", "B2"], &["D1", "D2", "D4"], 0.61);
        let near_c = dummy("Cap", ["B1", "B2"], &["D1", "D2", "D5"], 0.60);
        let far = dummy("CapZ", ["X1", "X2"], &["Y1", "Y2", "Y3"], 0.595);
        let ranked = vec![near_a, near_b, near_c, far];
        let out = apply_novelty_mmr_reordering(ranked, 0.05, 2, 4, &[]);
        assert_eq!(out[0].captain, "Cap");
        // With tiny λ, redundancy penalty dominates: pick materially different second row.
        assert_eq!(out[1].captain, "CapZ");
    }

    /// Strength order by blended score: B (0.87) > C (~0.744) > A (0.74), but win_rate alone would rank A > C.
    #[test]
    fn mmr_relevance_uses_ranking_score_not_raw_win_rate_for_non_chain() {
        let mut b = dummy("B", ["b1", "b2"], &["d1", "d2", "d3"], 0.85);
        b.avg_hull_remaining = 0.95;
        b.score.value = (0.85_f64 * 0.8 + 0.95 * 0.2) as f32;
        let mut c = dummy("C", ["b1", "b2"], &["d1", "d2", "d4"], 0.88);
        c.avg_hull_remaining = 0.2;
        c.score.value = (0.88 * 0.8 + 0.2 * 0.2) as f32;
        let mut a = dummy("A", ["x1", "x2"], &["y1", "y2", "y3"], 0.9);
        a.avg_hull_remaining = 0.1;
        a.score.value = (0.9 * 0.8 + 0.1 * 0.2) as f32;
        let ranked = vec![b, c, a];
        let out = apply_novelty_mmr_reordering(ranked, 1.0, 3, 3, &[]);
        assert_eq!(out[0].captain, "B");
        assert_eq!(out[1].captain, "C");
        assert_eq!(out[2].captain, "A");
    }

    #[test]
    fn mmr_history_anchor_penalizes_overlap_even_when_first_anchor_not_in_pool() {
        // Historical winner overlaps crew P0 (same officers); current run has P0 strongest then near-dup P1 then diverse P2.
        let anchor = dummy("P0", ["b1", "b2"], &["d1", "d2", "d3"], 0.99);
        let p0 = dummy("P0", ["b1", "b2"], &["d1", "d2", "d3"], 0.95);
        let p1 = dummy("P1", ["b1", "b2"], &["d1", "d2", "d4"], 0.94);
        let p2 = dummy("P2", ["x1", "x2"], &["y1", "y2", "y3"], 0.93);
        let ranked = vec![p0, p1, p2];
        let out = apply_novelty_mmr_reordering(ranked, 0.65, 2, 3, &[anchor]);
        assert_eq!(out[0].captain, "P0");
        // Second slot prefers P2 over near-duplicate P1 because anchor overlaps P0/P1 lineage.
        assert_eq!(out[1].captain, "P2");
    }

    fn sim_result_for_score_test(
        captain: &str,
        trials_run: usize,
        win_rate: f64,
        avg_hull_remaining: f64,
        avg_defender_hull_remaining: f64,
    ) -> SimulationResult {
        SimulationResult {
            candidate: CrewCandidate {
                captain: captain.to_string(),
                bridge: vec!["B1".into(), "B2".into()],
                below_decks: vec!["D1".into()],
            },
            unsupported_crew_health_effects: None,
            trials_run,
            win_rate,
            win_rate_ci_low: win_rate,
            win_rate_ci_high: win_rate,
            stall_rate: 0.0,
            stall_rate_ci_low: 0.0,
            stall_rate_ci_high: 0.0,
            loss_rate: 1.0 - win_rate,
            loss_rate_ci_low: 1.0 - win_rate,
            loss_rate_ci_high: 1.0 - win_rate,
            r1_kill_rate: 0.0,
            r1_kill_rate_ci_low: 0.0,
            r1_kill_rate_ci_high: 0.0,
            avg_hull_remaining,
            avg_hull_remaining_ci_low: avg_hull_remaining,
            avg_hull_remaining_ci_high: avg_hull_remaining,
            avg_defender_hull_remaining,
            avg_defender_hull_remaining_ci_low: avg_defender_hull_remaining,
            avg_defender_hull_remaining_ci_high: avg_defender_hull_remaining,
            chain: None,
            loot_per_hull: None,
            loot_per_kill: None,
            expected_hull_damage: None,
        }
    }

    #[test]
    fn limited_attempts_reward_expected_loot_without_extrapolating_repairs() {
        use crate::optimizer::loot::CrewLootProfile;
        let row = |name, win: f64, hull, loot, cargo| {
            let mut result = sim_result_for_score_test(name, 100, win, hull, 0.0);
            let profile = CrewLootProfile {
                resource_id: 1,
                resource_name: "Tokens".into(),
                has_catalog_drop: true,
                primary_base_per_kill: 100.,
                other_base_per_kill: 0.,
                primary_loot_multiplier: loot,
                other_loot_multiplier: 1.,
                base_cargo_capacity: cargo,
                effective_cargo_capacity: cargo,
                loot_sources: vec![],
            };
            result.loot_per_kill = Some(profile.per_kill_summary(win, win * 0.9, win));
            result
        };
        let goal = OptimizationObjective::LootPerKill;
        let crew = row("Winner", 0.8, 0.1, 2., None);
        let stat = goal.estimate(&crew);
        assert!((stat.low - 1.44).abs() < 1e-9);
        assert_eq!(stat.value, 1.6);
        let ranked = goal.rank(vec![
            row("Reliable", 1., 0.99, 1., None),
            row("Risky", 0.5, 0.45, 3., None),
            row("Capped", 1., 0.9, 3., Some(110.)),
            row("Never wins", 0., 0., 10., None),
            crew,
        ]);
        assert_eq!(
            ranked
                .iter()
                .map(|r| r.captain.as_str())
                .collect::<Vec<_>>(),
            ["Winner", "Risky", "Capped", "Reliable", "Never wins"]
        );
        let top = ranked[0].loot_per_kill.as_ref().unwrap();
        assert_eq!(
            (top.loot_per_kill, top.expected_loot_per_attempt),
            (200., 160.)
        );
        assert!(ranked[2].loot_per_kill.as_ref().unwrap().cargo_capped);
        assert_eq!(ranked[4].score.value, 0.);
    }

    #[test]
    fn objective_specialists_beat_the_balanced_leader_before_confirmation() {
        use OptimizationObjective::*;
        let row = |name, win, hull, r1, enemy| {
            let mut r = sim_result_for_score_test(name, 1000, win, hull, enemy);
            r.r1_kill_rate = r1;
            r.r1_kill_rate_ci_low = r1;
            r.r1_kill_rate_ci_high = r1;
            r
        };
        let pool = vec![
            row("Balanced", 0.95, 0.83, 0.2, 0.04),
            row("Reliable", 0.98, 0.1, 0.1, 0.02),
            row("Fast", 0.9, 0.7, 0.88, 0.08),
            row("Efficient", 0.86, 0.85, 0.3, 0.12),
            row("Damage", 0.65, 0.2, 0.4, 0.005),
            sim_result_for_score_test("Missing", 0, 0.0, 0.0, 0.0),
        ];
        for (objective, winner) in [
            (Balanced, "Balanced"),
            (WinRate, "Reliable"),
            (RoundOne, "Fast"),
            (HullRemaining, "Efficient"),
            (DamageDealt, "Damage"),
        ] {
            let ranked = objective.rank(pool.clone());
            assert_eq!(ranked[0].captain, winner);
            let best = pool
                .iter()
                .max_by(|a, b| objective.fitness(a).total_cmp(&objective.fitness(b)))
                .unwrap();
            assert_eq!(best.candidate.captain, winner);
        }
        assert_eq!(
            Balanced.rank(pool.clone())[0].score.value.to_bits(),
            0.926_f32.to_bits()
        );
    }

    #[test]
    fn objective_damage_inverts_both_bounds_and_round_one_uses_its_own_interval() {
        let mut r = sim_result_for_score_test("A", 100, 0.2, 0.1, 0.25);
        r.avg_defender_hull_remaining_ci_low = 0.125;
        r.avg_defender_hull_remaining_ci_high = 0.5;
        r.r1_kill_rate = 0.125;
        r.r1_kill_rate_ci_low = 0.0625;
        r.r1_kill_rate_ci_high = 0.25;
        for (objective, expected) in [
            (OptimizationObjective::DamageDealt, (0.75, 0.5, 0.875)),
            (OptimizationObjective::RoundOne, (0.125, 0.0625, 0.25)),
        ] {
            let m = objective.estimate(&r);
            assert_eq!((m.value, m.low, m.high), expected);
            let ranked = objective.rank(vec![r.clone()]);
            let m = objective.ranked_estimate(&ranked[0]);
            assert_eq!((m.value, m.low, m.high), expected);
            assert_eq!(
                crate::optimizer::tiered::confirm_ranking_uncertainty_width(objective, &ranked[0]),
                m.high - m.low
            );
        }
    }

    #[test]
    fn single_fight_ranking_score_ranks_damage_contribution_when_zero_wins() {
        let zero_eval = sim_result_for_score_test("Unevaluated", 0, 0.0, 0.0, 0.5);
        assert_eq!(single_fight_ranking_score(&zero_eval), 0.0);

        let low_dmg = sim_result_for_score_test("LowDmg", 1000, 0.0, 0.0, 0.98);
        let high_dmg = sim_result_for_score_test("HighDmg", 1000, 0.0, 0.0, 0.85);
        let near_kill = sim_result_for_score_test("NearKill", 1000, 0.0, 0.0, 0.01);
        let tiny_win = sim_result_for_score_test("TinyWin", 100_000, 1e-5, 0.0, 0.99);

        assert!(single_fight_ranking_score(&low_dmg) > 0.0);
        assert!(single_fight_ranking_score(&high_dmg) > single_fight_ranking_score(&low_dmg));
        assert!(single_fight_ranking_score(&near_kill) > single_fight_ranking_score(&high_dmg));
        assert!(
            single_fight_ranking_score(&tiny_win) > single_fight_ranking_score(&near_kill),
            "any win at MAX_SIMS must strictly outrank 0-win damage contribution"
        );

        let ranked = rank_results(vec![low_dmg, near_kill, high_dmg, zero_eval]);
        assert_eq!(
            ranked
                .iter()
                .map(|r| r.captain.as_str())
                .collect::<Vec<_>>(),
            vec!["NearKill", "HighDmg", "LowDmg", "Unevaluated"]
        );
    }
}
