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
    resolved_analytical_prefilter_keep, scenario_support_buff_request, OptimizationScenario,
    OptimizerStrategy, OPTIMIZE_PROGRESS_BATCH_COUNT,
};
use crate::combat::{EnemyType, TraceMode};
use crate::data::data_registry::DataRegistry;
use crate::optimizer::crew_generator::{build_officer_pools_from_registry_for_tags, CrewGenerator};
use crate::optimizer::genetic::GeneticConfig;
use crate::optimizer::monte_carlo::scenario::{
    build_shared_scenario_data_from_registry_with_context, CrewInputs,
};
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
/// Time to generate a crew and score it with the analytical model, one crew after the other.
const SECONDS_PER_SCORED_CREW: f64 = 11e-6;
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
struct SearchWork {
    /// Crews that the search tests.
    crews: usize,
    /// Crews that the analytical model scores.
    scored_crews: usize,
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
    let work = match scenario.strategy {
        OptimizerStrategy::Portfolio => {
            return portfolio_estimate(registry, scenario, fights_per_trial)
        }
        OptimizerStrategy::RandomStratified => random_work(registry, scenario),
        OptimizerStrategy::Genetic => genetic_work(scenario),
        OptimizerStrategy::Exhaustive
        | OptimizerStrategy::Tiered
        | OptimizerStrategy::LinearEval => shortlist_work(registry, scenario),
    };
    let trials: u64 = work.phases.iter().map(FightPhase::trials).sum();
    let rounds_per_trial = if trials == 0 {
        0.0
    } else {
        rounds_per_fight(registry, scenario) * f64::from(fights_per_trial)
    };
    let threads = rayon::current_num_threads();
    let fighting: f64 = work
        .phases
        .iter()
        .map(|phase| phase.seconds(rounds_per_trial, threads))
        .sum();
    SearchEstimate {
        crews: work.crews,
        fights: trials * u64::from(fights_per_trial),
        seconds: SECONDS_PER_SEARCH + work.scored_crews as f64 * SECONDS_PER_SCORED_CREW + fighting,
    }
}

/// A search of the generator's shortlist. The analytical model scores every crew, and the weakest
/// drop out before the first fight. A chain skips both steps, so there every crew fights.
fn shortlist_work(registry: &DataRegistry, scenario: &OptimizationScenario<'_>) -> SearchWork {
    let crews = CrewGenerator::with_strategy(candidate_strategy_from_scenario(scenario))
        .effective_run_candidate_count_from_registry(
            registry,
            scenario.ship,
            scenario.hostile,
            scenario.seed,
            scenario.profile_id,
        );
    let fighting =
        resolved_analytical_prefilter_keep(scenario, crews).map_or(crews, |keep| keep.min(crews));
    let phases = match scenario.strategy {
        OptimizerStrategy::LinearEval => Vec::new(),
        OptimizerStrategy::Tiered => tiered_phases(scenario, fighting),
        _ => vec![FightPhase {
            crews: fighting,
            fights_per_crew: scenario.simulation_count.max(1),
            batches: OPTIMIZE_PROGRESS_BATCH_COUNT.min(fighting),
        }],
    };
    let scores_crews =
        scenario.chain_grind.is_none() || scenario.strategy == OptimizerStrategy::LinearEval;
    SearchWork {
        crews,
        scored_crews: if scores_crews { crews } else { 0 },
        phases,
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
        scored_crews: 0,
        phases: tiered_phases(scenario, crews),
    }
}

/// The genetic search breeds its own crews and ignores the limit on candidates.
fn genetic_work(scenario: &OptimizationScenario<'_>) -> SearchWork {
    let phases = GeneticConfig::default().expected_phases(scenario.simulation_count.max(1));
    SearchWork {
        crews: phases[0].crews,
        scored_crews: 0,
        phases: phases.to_vec(),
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
fn rounds_per_fight(registry: &DataRegistry, scenario: &OptimizationScenario<'_>) -> f64 {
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
    let shared = build_shared_scenario_data_from_registry_with_context(
        registry,
        scenario.ship,
        scenario.hostile,
        scenario.ship_tier,
        scenario.ship_level,
        scenario.profile_id,
        scenario_support_buff_request(scenario),
        scenario.defender_opponent,
        scenario.player_defender_officer_crew.clone(),
        scenario.pvp.clone(),
        scenario.effective_engagement_override(),
    );
    let inputs = CrewInputs::new(&shared, crews.len());
    let mut rounds = 0;
    for crew in &crews {
        let input = inputs.combat_input(crew, scenario.seed);
        let mut trials = PreparedTrials::new(&shared, &input, TraceMode::Off);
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
