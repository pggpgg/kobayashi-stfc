//! How long a search takes, for `/api/optimize/estimate` and the `search-space-report` command.
//!
//! Nearly all of that time is fights, so the estimate counts them: each search states its
//! [`FightPhase`]s with the rules that it follows itself. The cost of a fight depends on the
//! matchup, because one ends in the first round and another after more than thirty. A round costs
//! about the same everywhere, so [`rounds_per_fight`] runs a few fights of the matchup to see.
//!
//! The times were measured with 10 threads on a 10-core laptop, over 12 PvE matchups of different
//! kinds. Portfolio has its own constant.

use super::{
    candidate_strategy_from_scenario, random_stratified_candidates_for_scenario,
    resolved_analytical_prefilter_keep, shared_scenario_data, OptimizationScenario,
    OptimizerStrategy, OPTIMIZE_PROGRESS_BATCH_COUNT, PREFILTER_FIGHTS,
};
use crate::combat::{EnemyType, TraceMode};
use crate::data::data_registry::DataRegistry;
use crate::optimizer::crew_generator::{build_officer_pools_from_registry_for_tags, CrewGenerator};
use crate::optimizer::genetic::GeneticConfig;
use crate::optimizer::monte_carlo::scenario::{CrewInputs, SharedScenarioData};
use crate::optimizer::monte_carlo::PreparedTrials;
use crate::optimizer::portfolio::{
    default_portfolio_scout_cap, default_portfolio_top_k, CrewPlan, DEFAULT_PORTFOLIO_CANDIDATES,
};
use crate::optimizer::random_stratified::DEFAULT_RANDOM_STRATIFIED_CANDIDATES;
use crate::optimizer::tiered::{self, tiered_scout_sims_for_workload, tiered_top_k_for_workload};

/// Thread time of one combat round. Median of the matchups; half of them take 1.1 to 1.4
/// microseconds.
const SECONDS_PER_ROUND: f64 = 1.3e-6;
/// Thread time to prepare a crew for its fights.
const SECONDS_PER_CREW: f64 = 35e-6;
/// Time to draw a crew and to sort it by its score, one crew after the other.
const SECONDS_PER_DRAWN_CREW: f64 = 2e-6;
/// Thread time to score a crew with the analytical model.
const SECONDS_PER_SCORED_CREW: f64 = 9e-6;
/// Time to list a crew in the result of a linear evaluation, one crew after the other.
const SECONDS_PER_LISTED_CREW: f64 = 4.5e-6;
/// Time for what a search does once, such as loading the profile.
const SECONDS_PER_SEARCH: f64 = 0.02;
/// Rounds of a fight when the matchup is unknown. Median of the matchups.
pub(crate) const TYPICAL_ROUNDS_PER_FIGHT: f64 = 3.0;

/// Random crews that stand in for the crews of a search, and the fights of each one. Together they
/// take 1 to 2 milliseconds and come within about 10% of the mean of 16,000 fights.
const SAMPLE_CREWS: usize = 32;
const SAMPLE_FIGHTS_PER_CREW: u64 = 2;

/// Seconds per fight of a Portfolio search, whose estimate counts the fights that the search
/// runs. Measured as whole-search time divided by fights on 32 PvE matchups with a 10-core
/// laptop: median 3 microseconds, and half of the matchups between 1.8 and 4.9.
const PORTFOLIO_SEC_PER_FIGHT: f64 = 3e-6;

/// Crews that fight side by side, one crew per thread.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FightPhase {
    pub crews: usize,
    pub fights_per_crew: usize,
    /// Groups that the crews fight in, one group after the other.
    pub batches: usize,
}

impl FightPhase {
    fn trials(&self) -> u64 {
        self.crews as u64 * self.fights_per_crew as u64
    }

    /// At the end of each batch the threads wait for the last crew. On average that costs half the
    /// time of a crew, so small batches keep fewer threads busy.
    fn seconds(&self, rounds_per_trial: f64, threads: usize) -> f64 {
        (self.crews as f64 / threads as f64 + self.batches as f64 / 2.0)
            * crew_seconds(self.fights_per_crew, rounds_per_trial)
    }
}

fn crew_seconds(fights: usize, rounds_per_fight: f64) -> f64 {
    SECONDS_PER_CREW + fights as f64 * rounds_per_fight * SECONDS_PER_ROUND
}

/// Seconds to run `fights_per_crew` fights with each of `crews` crews in an unknown matchup.
pub(crate) fn typical_sweep_seconds(crews: u128, fights_per_crew: usize, threads: usize) -> f64 {
    crews as f64 / threads as f64 * crew_seconds(fights_per_crew, TYPICAL_ROUNDS_PER_FIGHT)
}

/// What a search does, as far as it takes time.
#[derive(Default)]
struct SearchWork {
    /// Crews that the search tests.
    crews: usize,
    /// Crews that the analytical model scores.
    scored_crews: usize,
    /// Crews that a linear evaluation returns.
    listed_crews: usize,
    phases: Vec<FightPhase>,
}

/// Predicted size and duration of a search.
#[derive(Debug, Clone, Copy)]
pub struct SearchEstimate {
    /// Crews that the search tests.
    pub crews: usize,
    /// Fights that it runs. With a chain, all fights of every trial.
    pub fights: u64,
    pub seconds: f64,
}

/// Predict a search of `scenario`. Work that a request can add, such as local refinement, is not
/// included.
pub fn estimate_search(
    registry: &DataRegistry,
    scenario: &OptimizationScenario<'_>,
) -> SearchEstimate {
    // A chain trial fights the same target until the crew loses. Charging every trial for the full
    // chain is the worst case; chains that fail early cost less.
    let fights_per_trial = scenario
        .chain_grind
        .as_ref()
        .map_or(1, |chain| chain.kills_target.max(1));
    if scenario.strategy == OptimizerStrategy::Portfolio {
        return portfolio_estimate(registry, scenario, fights_per_trial);
    }
    let shared = shared_scenario_data(registry, scenario);
    let work = match scenario.strategy {
        OptimizerStrategy::RandomStratified => random_work(registry, scenario),
        OptimizerStrategy::Genetic => genetic_work(scenario),
        _ => shortlist_work(registry, scenario, &shared),
    };
    let trials: u64 = work.phases.iter().map(FightPhase::trials).sum();
    let rounds_per_trial = if trials == 0 {
        0.0
    } else {
        rounds_per_fight(registry, scenario, &shared) * f64::from(fights_per_trial)
    };
    let threads = rayon::current_num_threads();
    let fighting: f64 = work
        .phases
        .iter()
        .map(|phase| phase.seconds(rounds_per_trial, threads))
        .sum();
    let scoring = work.scored_crews as f64
        * (SECONDS_PER_DRAWN_CREW + SECONDS_PER_SCORED_CREW / threads as f64);
    let listing = work.listed_crews as f64 * SECONDS_PER_LISTED_CREW;
    SearchEstimate {
        crews: work.crews,
        fights: trials * u64::from(fights_per_trial),
        seconds: SECONDS_PER_SEARCH + scoring + fighting + listing,
    }
}

/// A search of the crews that the generator draws for the fight. The analytical model scores all of
/// them, and a few fights decide which ones drop out. A chain skips both steps.
fn shortlist_work(
    registry: &DataRegistry,
    scenario: &OptimizationScenario<'_>,
    shared: &SharedScenarioData,
) -> SearchWork {
    let crews = CrewGenerator::with_strategy(candidate_strategy_from_scenario(scenario))
        .count_candidates_for_fight(registry, shared, scenario.profile_id);
    if scenario.strategy == OptimizerStrategy::LinearEval {
        return SearchWork {
            crews,
            scored_crews: crews,
            listed_crews: crews,
            ..SearchWork::default()
        };
    }
    let mut phases = Vec::new();
    let mut finalists = crews;
    if scenario.chain_grind.is_none() {
        if let Some(keep) = resolved_analytical_prefilter_keep(scenario, crews)
            .filter(|&keep| keep > 0 && keep < crews)
        {
            phases.push(FightPhase {
                crews,
                fights_per_crew: PREFILTER_FIGHTS,
                batches: 1,
            });
            finalists = keep;
        }
    }
    if scenario.strategy == OptimizerStrategy::Tiered {
        phases.extend(tiered_phases(scenario, finalists));
    } else {
        phases.push(FightPhase {
            crews: finalists,
            fights_per_crew: scenario.simulation_count.max(1),
            batches: OPTIMIZE_PROGRESS_BATCH_COUNT.min(finalists),
        });
    }
    SearchWork {
        crews,
        scored_crews: if scenario.chain_grind.is_none() {
            crews
        } else {
            0
        },
        phases,
        ..SearchWork::default()
    }
}

/// A search of random crews from all eligible officers. Every crew fights.
fn random_work(registry: &DataRegistry, scenario: &OptimizationScenario<'_>) -> SearchWork {
    let limit = scenario
        .max_candidates
        .unwrap_or(DEFAULT_RANDOM_STRATIFIED_CANDIDATES);
    let crews = eligible_crews(registry, scenario, &[scenario.enemy_type], limit);
    SearchWork {
        crews,
        phases: tiered_phases(scenario, crews),
        ..SearchWork::default()
    }
}

/// The genetic search breeds its own crews and ignores the limit on candidates.
fn genetic_work(scenario: &OptimizationScenario<'_>) -> SearchWork {
    let phases = GeneticConfig::default().expected_phases(scenario.simulation_count.max(1));
    SearchWork {
        crews: phases[0].crews,
        phases: phases.to_vec(),
        ..SearchWork::default()
    }
}

fn tiered_phases(scenario: &OptimizationScenario<'_>, crews: usize) -> Vec<FightPhase> {
    let scout_sims = scenario
        .tiered_scout_sims
        .unwrap_or_else(|| tiered_scout_sims_for_workload(crews));
    let top_k = scenario
        .tiered_top_k
        .unwrap_or_else(|| tiered_top_k_for_workload(crews));
    tiered::expected_phases(crews, scout_sims, top_k, scenario.simulation_count.max(1)).to_vec()
}

/// Crews that the officers of the profile can form for the engagement `tags`, up to `limit`.
fn eligible_crews(
    registry: &DataRegistry,
    scenario: &OptimizationScenario<'_>,
    tags: &[EnemyType],
    limit: usize,
) -> usize {
    build_officer_pools_from_registry_for_tags(
        registry,
        scenario.below_decks_pool_mode,
        Some(tags),
        scenario.profile_id,
        scenario.below_decks_slots,
        scenario.constraints.as_ref(),
    )
    .map_or(0, |pools| {
        pools
            .crew_combinations(scenario.below_decks_slots)
            .min(limit as u128) as usize
    })
}

/// Mean rounds of a fight in this matchup, from a small fixed sample of random crews.
fn rounds_per_fight(
    registry: &DataRegistry,
    scenario: &OptimizationScenario<'_>,
    shared: &SharedScenarioData,
) -> f64 {
    let crews = random_stratified_candidates_for_scenario(
        registry,
        &OptimizationScenario {
            max_candidates: Some(SAMPLE_CREWS),
            ..scenario.clone()
        },
    );
    if crews.is_empty() {
        return TYPICAL_ROUNDS_PER_FIGHT;
    }
    let inputs = CrewInputs::new(shared, crews.len());
    let mut rounds = 0;
    for crew in &crews {
        let input = inputs.combat_input(crew, scenario.seed);
        let mut trials = PreparedTrials::new(shared, &input, TraceMode::Off);
        for fight in 0..SAMPLE_FIGHTS_PER_CREW {
            let (result, _) = trials.fight(input.base_seed.wrapping_add(fight), 0.0);
            rounds += u64::from(result.rounds_simulated);
        }
    }
    rounds as f64 / (crews.len() as u64 * SAMPLE_FIGHTS_PER_CREW) as f64
}

fn portfolio_estimate(
    registry: &DataRegistry,
    scenario: &OptimizationScenario<'_>,
    fights_per_trial: u32,
) -> SearchEstimate {
    let mut tags = scenario.eligibility_enemy_types();
    if !tags.contains(&scenario.enemy_type) {
        tags.push(scenario.enemy_type);
    }
    let limit = scenario
        .max_candidates
        .unwrap_or(DEFAULT_PORTFOLIO_CANDIDATES);
    let crews = eligible_crews(registry, scenario, &tags, limit);
    let trials = if crews == 0 {
        0
    } else {
        let sims = scenario.simulation_count;
        let top_k = default_portfolio_top_k(crews);
        CrewPlan::new(crews).expected_race_trials(default_portfolio_scout_cap(crews, sims), top_k)
            + top_k as u64 * sims as u64
    };
    let fights = trials * u64::from(fights_per_trial);
    SearchEstimate {
        crews,
        fights,
        seconds: fights as f64 * PORTFOLIO_SEC_PER_FIGHT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_batches_keep_fewer_threads_busy() {
        // Speed-up over one thread, measured with 10 threads.
        for (crews, batches, measured) in
            [(500, 40, 7.0), (20, 1, 8.3), (40, 1, 9.0), (65_536, 1, 9.7)]
        {
            let phase = FightPhase {
                crews,
                fights_per_crew: 5_000,
                batches,
            };
            let speedup = crews as f64 * crew_seconds(5_000, 3.0) / phase.seconds(3.0, 10);
            assert!(
                (speedup / measured - 1.0).abs() < 0.1,
                "{crews} crews: {speedup}, measured {measured}"
            );
        }
    }

    #[test]
    fn the_report_and_the_estimate_charge_the_same_for_a_sweep() {
        let phase = FightPhase {
            crews: 1_000_000,
            fights_per_crew: 50,
            batches: 1,
        };
        for threads in [1, 10] {
            let report = typical_sweep_seconds(1_000_000, 50, threads);
            let estimate = phase.seconds(TYPICAL_ROUNDS_PER_FIGHT, threads);
            assert!((report / estimate - 1.0).abs() < 1e-3);
        }
    }
}
