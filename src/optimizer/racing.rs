//! Multi-fidelity Hyperband / Successive Halving racing with Common Random Numbers (CRN).
//!
//! Instead of spending an equal flat scouting budget on every candidate, racing screens a wide
//! candidate pool through geometrically increasing trial rungs (e.g. `6 -> 18 -> 54 -> 144`) using
//! incremental [`CandidateTrialAccumulator`] advancement under the shared scenario seed panel.
//!
//! Properties:
//! - **Zero wasted trials:** surviving crews advance only the delta `[prev_rung..next_rung)` and
//!   accumulate exact counts and Welford variance over `0..next_rung`.
//! - **Common Random Numbers (CRN):** every crew in a rung experiences the exact same scenario
//!   trial seeds, sharply lowering relative ranking variance between crews.
//! - **Captain-stratum protection:** early brackets protect the strongest crew per captain stratum
//!   (up to a configurable cap) so high-variance captains are not prematurely wiped out by small-N
//!   noise before reaching deeper brackets.
//! - **Deterministic:** independent of Rayon worker count and scheduling order.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use rayon::prelude::*;

use crate::optimizer::chain::{chain_ranking_scalar, ChainGrindParams};
use crate::optimizer::constraints::normalize_officer_name;
use crate::optimizer::crew_generator::CrewCandidate;
use crate::optimizer::monte_carlo::scenario::{CrewInputs, SharedScenarioData};
use crate::optimizer::monte_carlo::{
    crew_candidate_stable_hash, CandidateTrialAccumulator, SimulationResult,
};
use crate::optimizer::ranking::RankedCrewResult;
use crate::optimizer::OptimizationObjective;
use crate::optimizer::OptimizeProgressTick;
use crate::parallel::monte_carlo_batch_count_for_candidates;

const PARTIAL_TOP_MIN_INTERVAL: Duration = Duration::from_millis(200);
/// Racing work between two progress reports. Every report waits for all worker threads, so a rung
/// of quick fights reports less often than one of slow fights.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(40);
/// Best crews by racing score that a live preview ranks to find its top five.
const PARTIAL_TOP_POOL: usize = 32;
/// Label of a progress report from the first rung of a race, where every crew fights.
pub(crate) const PHASE_RACE_COARSE: &str = "portfolio_race_coarse";
/// Label of a progress report from a deeper rung.
pub(crate) const PHASE_RACE_REFINE: &str = "portfolio_race_refine";
/// Trials of the first rung. Every crew fights the same few fights, which is enough to drop the
/// hopeless majority of a wide pool.
const FIRST_RUNG: usize = 6;

/// Configuration for multi-fidelity Successive Halving / Hyperband racing.
#[derive(Debug, Clone)]
pub struct RacingConfig {
    pub objective: OptimizationObjective,
    /// Strictly increasing cumulative trial counts per bracket (e.g. `[6, 18, 54, 144]`).
    pub brackets: Vec<usize>,
    /// Survival divisor between consecutive brackets (default `3`: keep ~1/3 per rung).
    pub halving_factor: usize,
    /// Minimum crews kept into deeper brackets (typically `2 * top_k`).
    pub min_survivors: usize,
    /// Protect the single best crew per captain stratum in early brackets (bounded by `max_protected_strata`).
    pub protect_captain_strata: bool,
    /// Upper cap on extra crews retained solely via captain-stratum protection per bracket.
    pub max_protected_strata: usize,
    /// Upper cap on extra crews retained via confidence-interval overlap near the bracket cutline.
    pub max_ci_overlap_extra: usize,
    /// Optional hard cap on total newly executed trials across all racing brackets.
    pub total_trial_budget: Option<u64>,
    /// Crews (by stable hash) that always survive every bracket cut in addition to the normal
    /// survivors, so they are compared against the field at equal depth on identical trials.
    /// Empty by default.
    pub pinned_hashes: HashSet<u64>,
}

impl RacingConfig {
    pub fn for_workload(
        n_candidates: usize,
        scout_cap: usize,
        top_k: usize,
        total_trial_budget: Option<u64>,
    ) -> Self {
        let brackets = default_racing_brackets(scout_cap);
        let min_survivors = top_k.saturating_mul(2).max(16).min(n_candidates.max(1));
        Self {
            objective: OptimizationObjective::Balanced,
            brackets,
            halving_factor: 3,
            min_survivors,
            protect_captain_strata: true,
            max_protected_strata: top_k.saturating_mul(2).clamp(16, 48),
            max_ci_overlap_extra: top_k.saturating_mul(2).clamp(8, 32),
            total_trial_budget,
            pinned_hashes: HashSet::new(),
        }
    }

    /// Crews that leave a rung after `field` crews fought in it, counting every borderline and
    /// protected crew that the configuration allows.
    fn expected_survivors(&self, field: usize, bracket_index: usize) -> usize {
        let protected = if self.protect_captain_strata && bracket_index == 0 {
            self.max_protected_strata
        } else {
            0
        };
        let kept = (field / self.halving_factor.max(2)).max(self.min_survivors);
        field.min(kept + self.max_ci_overlap_extra + protected)
    }

    /// About how many trials a race of `n_candidates` crews takes. Used to plan a trial budget and to
    /// estimate run time.
    pub fn expected_trials(&self, n_candidates: usize) -> u64 {
        let mut field = n_candidates;
        let mut done = 0usize;
        let mut trials = 0u64;
        for (bracket_index, &rung) in self.brackets.iter().enumerate() {
            trials += (field * rung.saturating_sub(done)) as u64;
            done = rung;
            field = self.expected_survivors(field, bracket_index);
        }
        trials
    }
}

/// Build a geometric progression of cumulative trial rungs ending at `scout_cap`.
///
/// Examples:
/// - `scout_cap = 8`   -> `[8]`
/// - `scout_cap = 80`  -> `[6, 18, 54, 80]`
/// - `scout_cap = 144` -> `[6, 18, 54, 144]`
/// - `scout_cap = 500` -> `[6, 18, 54, 162, 500]`
pub fn default_racing_brackets(scout_cap: usize) -> Vec<usize> {
    let cap = scout_cap.max(1);
    let mut rungs = Vec::new();
    let mut rung = FIRST_RUNG;
    // A last step of less than 1.4x would add trials without separating the crews any better.
    while rung * 7 / 5 < cap {
        rungs.push(rung);
        rung *= 3;
    }
    rungs.push(cap);
    rungs
}

/// Telemetry emitted for each completed racing bracket.
#[derive(Debug, Clone, Copy, Default, serde::Serialize, schemars::JsonSchema)]
pub struct RacingBracketTelemetry {
    pub bracket_index: usize,
    pub target_trials: usize,
    pub crews_evaluated: usize,
    pub trials_executed: u64,
    pub survivors_kept: usize,
    pub strata_protected: usize,
    pub ci_overlap_kept: usize,
}

/// Full output of [`run_hyperband_racing_with_shared`].
#[derive(Debug, Clone)]
pub struct RacingOutcome {
    /// Deepest evaluation for every input candidate (plus any preconfirmed rows).
    pub all_results: Vec<SimulationResult>,
    /// Stable crew hash of each row in `all_results`.
    pub result_hashes: Vec<u64>,
    /// Stable hashes (sorted best-first) of crews surviving the final bracket.
    pub finalist_hashes: Vec<u64>,
    /// Exact newly executed Monte Carlo trials across all racing brackets.
    pub executed_trials: u64,
    /// Per-bracket telemetry in execution order.
    pub brackets: Vec<RacingBracketTelemetry>,
    /// True when cooperative cancellation ended racing early.
    pub cancelled: bool,
}

/// Keep the historical chain proxy and use the selected metric for single fights.
fn racing_scores(objective: OptimizationObjective, r: &SimulationResult) -> (f64, f64, f64) {
    if let Some(c) = &r.chain {
        let score = |win, hull, secondary| {
            chain_ranking_scalar(win, hull, c.secondary_objective, secondary)
        };
        (
            score(
                r.win_rate,
                r.avg_hull_remaining,
                c.secondary_mean_given_primary,
            ),
            score(
                r.win_rate_ci_low,
                r.avg_hull_remaining_ci_low,
                c.secondary_ci_low,
            ),
            score(
                r.win_rate_ci_high,
                r.avg_hull_remaining_ci_high,
                c.secondary_ci_high,
            ),
        )
    } else {
        let m = objective.estimate(r);
        (m.value, m.low, m.high)
    }
}

/// What ranking needs to know about one crew. A wide pool sorts these small rows instead of full
/// results.
#[derive(Debug, Clone, Copy)]
struct RaceRow {
    idx: usize,
    hash: u64,
    score: f64,
    score_low: f64,
    score_high: f64,
    win_rate: f64,
    secondary: f64,
    hull: f64,
}

impl RaceRow {
    fn new(idx: usize, hash: u64, objective: OptimizationObjective, r: &SimulationResult) -> Self {
        let (score, score_low, score_high) = racing_scores(objective, r);
        Self {
            idx,
            hash,
            score,
            score_low,
            score_high,
            win_rate: r.win_rate,
            secondary: r
                .chain
                .as_ref()
                .map_or(r.avg_hull_remaining, |c| c.secondary_mean_given_primary),
            hull: r.avg_hull_remaining,
        }
    }

    /// Best crew first. The crew hash settles exact ties.
    fn best_first(a: &Self, b: &Self) -> Ordering {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.win_rate.total_cmp(&a.win_rate))
            .then_with(|| b.secondary.total_cmp(&a.secondary))
            .then_with(|| b.hull.total_cmp(&a.hull))
            .then_with(|| a.hash.cmp(&b.hash))
    }
}

/// The crews of one race with their accumulated trials.
struct RaceField<'a, 'r> {
    objective: OptimizationObjective,
    chain_grind: Option<&'a ChainGrindParams>,
    candidates: &'a [CrewCandidate],
    hashes: &'a [u64],
    /// Full results from an earlier run; these crews need no trials.
    cached: Vec<Option<&'r SimulationResult>>,
    accumulators: Vec<CandidateTrialAccumulator>,
}

impl RaceField<'_, '_> {
    fn is_evaluated(&self, idx: usize) -> bool {
        self.cached[idx].is_some() || self.accumulators[idx].trials_done > 0
    }

    fn result(&self, idx: usize) -> SimulationResult {
        match self.cached[idx] {
            Some(cached) => cached.clone(),
            None => self.accumulators[idx]
                .to_simulation_result(self.candidates[idx].clone(), self.chain_grind),
        }
    }

    fn row(&self, idx: usize) -> RaceRow {
        let hash = self.hashes[idx];
        match self.cached[idx] {
            Some(cached) => RaceRow::new(idx, hash, self.objective, cached),
            None => {
                let nameless = self.accumulators[idx]
                    .to_simulation_result(CrewCandidate::default(), self.chain_grind);
                RaceRow::new(idx, hash, self.objective, &nameless)
            }
        }
    }

    /// Bring every listed crew to `target_trials` and return how many trials that took.
    fn advance(
        &mut self,
        crews: &[usize],
        inputs: &CrewInputs,
        seed: u64,
        target_trials: usize,
    ) -> u64 {
        let advanced: Vec<(CandidateTrialAccumulator, usize)> = crews
            .par_iter()
            .map(|&idx| {
                let mut acc = self.accumulators[idx].clone();
                let executed = acc.advance_to(
                    &self.candidates[idx],
                    inputs,
                    seed,
                    target_trials,
                    self.chain_grind,
                );
                (acc, executed)
            })
            .collect();
        let mut trials = 0u64;
        for (&idx, (acc, executed)) in crews.iter().zip(advanced) {
            self.accumulators[idx] = acc;
            trials += executed as u64;
        }
        trials
    }

    /// Best five of the active crews so far, for the live preview.
    fn partial_top(&self, active: &[usize]) -> Vec<RankedCrewResult> {
        let mut rows: Vec<(usize, RaceRow)> = active
            .par_iter()
            .enumerate()
            .filter(|&(_, &idx)| self.is_evaluated(idx))
            .map(|(position, &idx)| (position, self.row(idx)))
            .collect();
        if rows.len() > PARTIAL_TOP_POOL {
            rows.select_nth_unstable_by(PARTIAL_TOP_POOL, |a, b| RaceRow::best_first(&a.1, &b.1));
            rows.truncate(PARTIAL_TOP_POOL);
        }
        rows.sort_unstable_by_key(|&(position, _)| position);
        let mut ranked = self
            .objective
            .rank(rows.iter().map(|(_, row)| self.result(row.idx)).collect());
        ranked.truncate(5);
        ranked
    }
}

/// Captain stratum per crew as a small number, without normalizing a captain's name twice.
fn captain_strata(
    candidates: &[CrewCandidate],
    captain_stratum_by_name: &HashMap<String, String>,
) -> Vec<usize> {
    let mut by_captain: HashMap<&str, usize> = HashMap::new();
    let mut by_stratum: HashMap<String, usize> = HashMap::new();
    candidates
        .iter()
        .map(|crew| {
            *by_captain.entry(crew.captain.as_str()).or_insert_with(|| {
                let norm = normalize_officer_name(&crew.captain);
                let stratum = captain_stratum_by_name.get(&norm).cloned().unwrap_or(norm);
                let next = by_stratum.len();
                *by_stratum.entry(stratum).or_insert(next)
            })
        })
        .collect()
}

/// Run multi-fidelity Hyperband / Successive Halving racing over `candidates`.
///
/// - `captain_stratum_by_name`: maps normalized captain name to its stratum/group key for early
///   stratum protection (missing entries fall back to the normalized captain name itself).
/// - `preconfirmed`: optional cached full results; preconfirmed crews skip racing simulation
///   (charging 0 executed trials) and participate in ranking/finalist selection.
/// - `on_progress`: cooperative progress & cancellation callback; returning `false` cancels.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_hyperband_racing_with_shared<F>(
    shared: &SharedScenarioData,
    candidates: Vec<CrewCandidate>,
    seed: u64,
    chain_grind: Option<&ChainGrindParams>,
    config: &RacingConfig,
    captain_stratum_by_name: &HashMap<String, String>,
    preconfirmed: Option<&HashMap<u64, SimulationResult>>,
    mut on_progress: F,
) -> RacingOutcome
where
    F: FnMut(OptimizeProgressTick) -> bool,
{
    let n = candidates.len();
    if n == 0 {
        return RacingOutcome {
            all_results: Vec::new(),
            result_hashes: Vec::new(),
            finalist_hashes: Vec::new(),
            executed_trials: 0,
            brackets: Vec::new(),
            cancelled: false,
        };
    }

    let brackets = if config.brackets.is_empty() {
        vec![16]
    } else {
        config.brackets.clone()
    };

    let inputs = CrewInputs::new(shared, n);
    let hashes: Vec<u64> = candidates
        .par_iter()
        .map(crew_candidate_stable_hash)
        .collect();
    let mut field = RaceField {
        objective: config.objective,
        chain_grind,
        candidates: &candidates,
        hashes: &hashes,
        cached: hashes
            .iter()
            .map(|h| preconfirmed.and_then(|m| m.get(h)))
            .collect(),
        accumulators: vec![CandidateTrialAccumulator::new(); n],
    };

    // Active indices into `candidates` / `accumulators`.
    let mut active: Vec<usize> = (0..n).collect();
    let mut total_executed_trials = 0u64;
    let mut bracket_telemetry = Vec::with_capacity(brackets.len());
    let mut cancelled = false;
    let mut last_partial_emit: Option<Instant> = None;

    for (bracket_index, &rung_target) in brackets.iter().enumerate() {
        if active.is_empty() {
            break;
        }
        let target_trials = rung_target.max(1);

        // Identify which active indices actually need new trials in this rung.
        let mut to_run: Vec<usize> = active
            .iter()
            .copied()
            .filter(|&idx| {
                field.cached[idx].is_none() && field.accumulators[idx].trials_done < target_trials
            })
            .collect();

        // Enforce optional hard total trial budget by capping how many crews advance this rung
        // (preserving higher-ranked active order from the previous bracket) or trimming target.
        let mut effective_target = target_trials;
        if let Some(budget) = config.total_trial_budget {
            let remaining = budget.saturating_sub(total_executed_trials);
            if remaining == 0 {
                break;
            }
            if !to_run.is_empty() {
                let needed_full: u64 = to_run
                    .iter()
                    .map(|&idx| (target_trials - field.accumulators[idx].trials_done) as u64)
                    .sum();
                if needed_full > remaining {
                    if bracket_index == 0 {
                        // First bracket: try to evaluate all candidates at a slightly shallower rung
                        // if >= 8 trials/crew fits; otherwise evaluate as many as fit at 8+ trials.
                        let per_crew = (remaining / to_run.len() as u64) as usize;
                        if per_crew >= 8 {
                            effective_target = per_crew.min(target_trials);
                        } else {
                            let min_r = target_trials.clamp(1, 8);
                            effective_target = min_r;
                            let max_crews = (remaining / min_r as u64).max(1) as usize;
                            to_run.truncate(max_crews);
                            // Also restrict `active` for subsequent brackets to evaluated + cached.
                            let run_set: HashSet<usize> = to_run.iter().copied().collect();
                            active.retain(|idx| {
                                field.cached[*idx].is_some() || run_set.contains(idx)
                            });
                        }
                    } else {
                        // Later bracket: keep the top prefix that fits inside remaining budget.
                        let mut acc_cost = 0u64;
                        let mut fit_count = 0usize;
                        for &idx in &to_run {
                            let delta =
                                (target_trials - field.accumulators[idx].trials_done) as u64;
                            if acc_cost + delta <= remaining {
                                acc_cost += delta;
                                fit_count += 1;
                            } else {
                                break;
                            }
                        }
                        if fit_count == 0 {
                            // Spend remaining budget smoothly across the leading survivors.
                            let lead_count = to_run.len().min(config.min_survivors.max(1));
                            let min_done = to_run[..lead_count]
                                .iter()
                                .map(|&i| field.accumulators[i].trials_done)
                                .max()
                                .unwrap_or(0);
                            let extra_each = (remaining / lead_count as u64) as usize;
                            if extra_each == 0 {
                                break;
                            }
                            effective_target = min_done + extra_each;
                            to_run.truncate(lead_count);
                        } else {
                            to_run.truncate(fit_count);
                        }
                    }
                }
            }
        }

        // Up to 16 progress reports per rung, fewer when the fights are quick.
        let min_chunk = to_run
            .len()
            .div_ceil(monte_carlo_batch_count_for_candidates(to_run.len()).clamp(1, 16));
        let mut chunk_len = min_chunk;
        let mut bracket_trials = 0u64;
        let mut evaluated_in_bracket = 0usize;
        let phase_label: &'static str = if bracket_index == 0 {
            PHASE_RACE_COARSE
        } else {
            PHASE_RACE_REFINE
        };

        while evaluated_in_bracket < to_run.len() {
            let start = evaluated_in_bracket;
            let end = (start + chunk_len).min(to_run.len());
            let chunk_began = Instant::now();
            let chunk_trials = field.advance(&to_run[start..end], &inputs, seed, effective_target);
            let chunk_seconds = chunk_began.elapsed().as_secs_f64().max(1e-6);
            chunk_len = (((end - start) as f64 * PROGRESS_INTERVAL.as_secs_f64() / chunk_seconds)
                as usize)
                .max(min_chunk);
            bracket_trials += chunk_trials;
            total_executed_trials += chunk_trials;
            evaluated_in_bracket = end;

            let is_last_batch = end == to_run.len();
            let emit_partial = is_last_batch
                || last_partial_emit.is_none_or(|t| t.elapsed() >= PARTIAL_TOP_MIN_INTERVAL);
            let partial_top = emit_partial.then(|| {
                last_partial_emit = Some(Instant::now());
                field.partial_top(&active)
            });

            if !on_progress(OptimizeProgressTick {
                crews_done: evaluated_in_bracket as u32,
                total_crews: to_run.len() as u32,
                phase: phase_label,
                partial_top,
            }) {
                cancelled = true;
                break;
            }
        }

        if cancelled {
            bracket_telemetry.push(RacingBracketTelemetry {
                bracket_index,
                target_trials: effective_target,
                crews_evaluated: evaluated_in_bracket,
                trials_executed: bracket_trials,
                survivors_kept: active.len(),
                strata_protected: 0,
                ci_overlap_kept: 0,
            });
            break;
        }

        // Rank the active crews deterministically, best first.
        let mut rows: Vec<RaceRow> = active.par_iter().map(|&idx| field.row(idx)).collect();
        rows.par_sort_by(RaceRow::best_first);

        let is_final_bracket = bracket_index + 1 == brackets.len();
        if is_final_bracket {
            active = rows.iter().map(|row| row.idx).collect();
            bracket_telemetry.push(RacingBracketTelemetry {
                bracket_index,
                target_trials: effective_target,
                crews_evaluated: evaluated_in_bracket,
                trials_executed: bracket_trials,
                survivors_kept: active.len(),
                strata_protected: 0,
                ci_overlap_kept: 0,
            });
            break;
        }

        // Select survivors for the next bracket:
        // 1. Top `keep_target` globally by racing score.
        // 2. Confidence-interval overlap contenders whose upper bound clears the cutline's lower bound.
        // 3. Captain-stratum protection: best crew per distinct captain stratum (early brackets only).
        let divisor = config.halving_factor.max(2);
        let keep_target = (rows.len() / divisor)
            .max(config.min_survivors)
            .min(rows.len());
        let (leaders, rest) = rows.split_at(keep_target);

        let mut kept_indices: Vec<usize> = Vec::with_capacity(keep_target + 32);
        kept_indices.extend(leaders.iter().map(|row| row.idx));
        let mut kept = vec![false; n];
        for &idx in &kept_indices {
            kept[idx] = true;
        }

        // Confidence-interval overlap retention near the cutline (bounded).
        let cut_lower = rows
            .get(keep_target.saturating_sub(1))
            .map_or(0.0, |row| row.score_low);
        for row in rest
            .iter()
            .filter(|row| row.score_high >= cut_lower)
            .take(config.max_ci_overlap_extra)
        {
            kept[row.idx] = true;
            kept_indices.push(row.idx);
        }
        let ci_overlap_kept = kept_indices.len() - keep_target;

        // Captain-stratum protection (only on early brackets so the final bracket concentrates
        // depth on top contenders + diverse archive candidates).
        let mut strata_protected = 0usize;
        if config.protect_captain_strata && bracket_index == 0 && config.max_protected_strata > 0 {
            let strata = captain_strata(&candidates, captain_stratum_by_name);
            let mut covered: HashSet<usize> = kept_indices.iter().map(|&idx| strata[idx]).collect();
            for row in rest {
                if strata_protected >= config.max_protected_strata {
                    break;
                }
                if covered.insert(strata[row.idx]) && !kept[row.idx] {
                    kept[row.idx] = true;
                    kept_indices.push(row.idx);
                    strata_protected += 1;
                }
            }
        }

        // Pinned crews always survive the cut (equal-depth comparison for an incumbent).
        if !config.pinned_hashes.is_empty() {
            for row in rest {
                if config.pinned_hashes.contains(&row.hash) && !kept[row.idx] {
                    kept[row.idx] = true;
                    kept_indices.push(row.idx);
                }
            }
        }

        bracket_telemetry.push(RacingBracketTelemetry {
            bracket_index,
            target_trials: effective_target,
            crews_evaluated: evaluated_in_bracket,
            trials_executed: bracket_trials,
            survivors_kept: kept_indices.len(),
            strata_protected,
            ci_overlap_kept,
        });
        active = kept_indices;
    }

    let finalist_hashes: Vec<u64> = active.into_iter().map(|idx| hashes[idx]).collect();

    // The crews move into their results, so a wide pool needs no copies of their names.
    let RaceField {
        cached,
        accumulators,
        ..
    } = field;
    let evaluated: Vec<bool> = cached
        .iter()
        .zip(&accumulators)
        .map(|(cached, acc)| cached.is_some() || acc.trials_done > 0)
        .collect();
    let mut all_results: Vec<SimulationResult> = cached
        .into_par_iter()
        .zip(accumulators)
        .zip(candidates)
        .map(|((cached, acc), candidate)| match cached {
            Some(cached) => cached.clone(),
            None => acc.to_simulation_result(candidate, chain_grind),
        })
        .collect();
    let mut result_hashes = hashes;
    if evaluated.contains(&false) {
        let mut keep = evaluated.iter().copied();
        all_results.retain(|_| keep.next().unwrap_or(false));
        let mut keep = evaluated.iter().copied();
        result_hashes.retain(|_| keep.next().unwrap_or(false));
    }

    RacingOutcome {
        all_results,
        result_hashes,
        finalist_hashes,
        executed_trials: total_executed_trials,
        brackets: bracket_telemetry,
        cancelled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::data_registry::DataRegistry;
    use crate::data::profile_index::DEMO_PROFILE_ID;
    use crate::data::support_buffs::SupportBuffScenarioRequest;
    use crate::optimizer::monte_carlo::run_monte_carlo_scout_phase_with_shared;
    use crate::optimizer::monte_carlo::scenario::{
        build_shared_scenario_data_from_registry, DefenderOpponent,
    };

    #[test]
    fn default_racing_brackets_are_strictly_increasing_and_hit_cap() {
        assert_eq!(default_racing_brackets(8), vec![8]);
        assert_eq!(default_racing_brackets(80), vec![6, 18, 54, 80]);
        assert_eq!(default_racing_brackets(144), vec![6, 18, 54, 144]);
        for cap in 1..=600 {
            let rungs = default_racing_brackets(cap);
            assert_eq!(rungs.last(), Some(&cap));
            assert!(rungs.windows(2).all(|w| w[0] < w[1]), "{rungs:?}");
        }
    }

    #[test]
    fn expected_trials_follow_the_survivors_of_each_rung() {
        let mut cfg = RacingConfig::for_workload(300, 144, 20, None);
        cfg.brackets = vec![6, 18, 54];
        cfg.min_survivors = 40;
        cfg.max_ci_overlap_extra = 10;
        cfg.max_protected_strata = 20;
        // 300 crews fight 6 times, 100 + 10 + 20 of them 12 more, 43 + 10 of those 36 more.
        assert_eq!(cfg.expected_trials(300), 300 * 6 + 130 * 12 + 53 * 36);
        // A field that is smaller than the survivor floor loses nobody.
        assert_eq!(cfg.expected_trials(30), 30 * 54);
        assert_eq!(cfg.expected_trials(0), 0);
    }

    #[test]
    fn incremental_accumulator_matches_single_contiguous_scout_bit_for_bit() {
        let registry = DataRegistry::load().expect("registry loads");
        let shared = build_shared_scenario_data_from_registry(
            &registry,
            "uss_saladin",
            "2918121098",
            None,
            None,
            Some(DEMO_PROFILE_ID),
            SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        let crew = CrewCandidate {
            captain: "James T. Kirk".to_string(),
            bridge: vec!["Spock".to_string(), "Bones".to_string()],
            below_decks: vec![
                "Uhura".to_string(),
                "Sulu".to_string(),
                "Scotty".to_string(),
            ],
        };
        let inputs = CrewInputs::new(&shared, 1);
        let mut acc = CandidateTrialAccumulator::new();
        let d1 = acc.advance_to(&crew, &inputs, 42, 16, None);
        let d2 = acc.advance_to(&crew, &inputs, 42, 48, None);
        assert_eq!(d1, 16);
        assert_eq!(d2, 32);
        let inc = acc.to_simulation_result(crew.clone(), None);

        let direct = run_monte_carlo_scout_phase_with_shared(
            Default::default(),
            shared.clone(),
            &[crew],
            48,
            42,
            false,
            None,
        );
        assert_eq!(direct.len(), 1);
        let d = &direct[0];
        assert_eq!(inc.trials_run, d.trials_run);
        assert_eq!(inc.win_rate.to_bits(), d.win_rate.to_bits());
        assert_eq!(inc.stall_rate.to_bits(), d.stall_rate.to_bits());
        assert_eq!(inc.loss_rate.to_bits(), d.loss_rate.to_bits());
        assert_eq!(inc.r1_kill_rate.to_bits(), d.r1_kill_rate.to_bits());
        assert_eq!(
            inc.avg_hull_remaining.to_bits(),
            d.avg_hull_remaining.to_bits()
        );
        assert_eq!(
            inc.avg_hull_remaining_ci_low.to_bits(),
            d.avg_hull_remaining_ci_low.to_bits()
        );
        assert_eq!(
            inc.avg_defender_hull_remaining.to_bits(),
            d.avg_defender_hull_remaining.to_bits()
        );
    }

    #[test]
    fn hyperband_racing_respects_budget_and_is_deterministic() {
        let registry = DataRegistry::load().expect("registry loads");
        let shared = build_shared_scenario_data_from_registry(
            &registry,
            "uss_saladin",
            "2918121098",
            None,
            None,
            Some(DEMO_PROFILE_ID),
            SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        let crews = vec![
            CrewCandidate {
                captain: "James T. Kirk".to_string(),
                bridge: vec!["Spock".to_string(), "Bones".to_string()],
                below_decks: vec!["Uhura".to_string(), "Sulu".to_string()],
            },
            CrewCandidate {
                captain: "Spock".to_string(),
                bridge: vec!["James T. Kirk".to_string(), "Bones".to_string()],
                below_decks: vec!["Uhura".to_string(), "Sulu".to_string()],
            },
            CrewCandidate {
                captain: "Bones".to_string(),
                bridge: vec!["James T. Kirk".to_string(), "Spock".to_string()],
                below_decks: vec!["Uhura".to_string(), "Sulu".to_string()],
            },
            CrewCandidate {
                captain: "Uhura".to_string(),
                bridge: vec!["James T. Kirk".to_string(), "Spock".to_string()],
                below_decks: vec!["Bones".to_string(), "Sulu".to_string()],
            },
        ];
        let cfg = RacingConfig {
            objective: Default::default(),
            brackets: vec![12, 36],
            halving_factor: 2,
            min_survivors: 2,
            protect_captain_strata: false,
            max_protected_strata: 0,
            max_ci_overlap_extra: 0,
            total_trial_budget: Some(120),
            pinned_hashes: HashSet::new(),
        };
        let strata = HashMap::new();
        let r1 = run_hyperband_racing_with_shared(
            &shared,
            crews.clone(),
            7,
            None,
            &cfg,
            &strata,
            None,
            |_| true,
        );
        let r2 = run_hyperband_racing_with_shared(
            &shared,
            crews.clone(),
            7,
            None,
            &cfg,
            &strata,
            None,
            |_| true,
        );
        assert!(r1.executed_trials <= 120);
        assert_eq!(r1.executed_trials, r2.executed_trials);
        assert_eq!(r1.finalist_hashes, r2.finalist_hashes);
        assert_eq!(r1.all_results.len(), 4);
    }

    #[test]
    fn pinned_hashes_survive_every_bracket_cut() {
        let registry = DataRegistry::load().expect("registry loads");
        let shared = build_shared_scenario_data_from_registry(
            &registry,
            "uss_saladin",
            "2918121098",
            None,
            None,
            Some(DEMO_PROFILE_ID),
            SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        let names = ["Spock", "Bones", "Uhura", "Sulu", "Scotty", "Chekov"];
        let crews: Vec<CrewCandidate> = (0..6)
            .map(|i| CrewCandidate {
                captain: "James T. Kirk".to_string(),
                bridge: vec![names[i].to_string(), names[(i + 1) % 6].to_string()],
                below_decks: vec![names[(i + 2) % 6].to_string()],
            })
            .collect();
        let hashes: Vec<u64> = crews.iter().map(crew_candidate_stable_hash).collect();
        let mut cfg = RacingConfig {
            objective: Default::default(),
            brackets: vec![8, 16, 32],
            halving_factor: 3,
            min_survivors: 1,
            protect_captain_strata: false,
            max_protected_strata: 0,
            max_ci_overlap_extra: 0,
            total_trial_budget: None,
            pinned_hashes: HashSet::new(),
        };
        let strata = HashMap::new();
        let unpinned = run_hyperband_racing_with_shared(
            &shared,
            crews.clone(),
            3,
            None,
            &cfg,
            &strata,
            None,
            |_| true,
        );
        // Pin the crew that finished worst at the shallowest depth it was cut at.
        let worst = hashes
            .iter()
            .copied()
            .find(|h| !unpinned.finalist_hashes.contains(h))
            .expect("some crew is cut with min_survivors = 1");
        let worst_depth = |out: &RacingOutcome| {
            out.all_results
                .iter()
                .find(|r| crew_candidate_stable_hash(&r.candidate) == worst)
                .map(|r| r.trials_run)
                .unwrap_or(0)
        };
        assert!(
            worst_depth(&unpinned) < 32,
            "unpinned crew should be cut early"
        );
        cfg.pinned_hashes.insert(worst);
        let pinned = run_hyperband_racing_with_shared(
            &shared,
            crews.clone(),
            3,
            None,
            &cfg,
            &strata,
            None,
            |_| true,
        );
        assert_eq!(
            worst_depth(&pinned),
            32,
            "pinned crew reaches the deepest bracket"
        );
        assert!(pinned.finalist_hashes.contains(&worst));
    }
}
