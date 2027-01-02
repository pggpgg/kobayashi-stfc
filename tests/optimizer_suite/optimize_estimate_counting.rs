use kobayashi::data::data_registry::DataRegistry;
use kobayashi::data::heuristics::BelowDecksPoolMode;
use kobayashi::optimizer::chain::{ChainGrindParams, ChainSecondaryObjective};
use kobayashi::optimizer::crew_generator::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS;
use kobayashi::optimizer::genetic::{run_genetic_optimizer_ranked_with_stats, GeneticConfig};
use kobayashi::optimizer::time_estimate::estimate_search;
use kobayashi::optimizer::{
    optimize_scenario_with_progress_with_registry, OptimizationScenario, OptimizerStrategy,
};
use kobayashi::server::api::optimize_estimate_payload;

#[test]
fn the_endpoint_counts_the_crews_that_a_search_generates() {
    let registry = DataRegistry::load().unwrap();
    for mode in [
        BelowDecksPoolMode::Strict,
        BelowDecksPoolMode::Scored,
        BelowDecksPoolMode::Relaxed,
    ] {
        for (limit, expected) in [(Some(1), 1), (Some(17), 17), (None, 10_000)] {
            // This search ranks every crew that it generates, without a fight.
            let scenario = OptimizationScenario {
                ship: "realta",
                hostile: "2918121098",
                max_candidates: limit,
                strategy: OptimizerStrategy::LinearEval,
                below_decks_pool_mode: mode,
                below_decks_slots: 2,
                profile_id: Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
                ..OptimizationScenario::default()
            };
            let run = optimize_scenario_with_progress_with_registry(
                &registry,
                &scenario,
                |_| true,
                || true,
            );
            let limit = limit.map_or(String::new(), |limit| format!("&max_candidates={limit}"));
            let path = format!(
                "/api/optimize/estimate?ship=realta&hostile=2918121098&strategy=linear_eval&below_decks_pool_mode={}&below_decks_slots=2{limit}",
                mode.as_api_str()
            );
            let response =
                optimize_estimate_payload(&registry, &path, scenario.profile_id).unwrap();
            let body: serde_json::Value = serde_json::from_str(&response).unwrap();
            assert_eq!(body["estimated_candidates"], expected, "{path}");
            assert_eq!(run.ranked.len(), expected, "{path}");
        }
    }
}

/// A fight that good crews win. Against a hopeless target the crews stop early, and the estimate
/// is only an upper bound.
fn scenario(strategy: OptimizerStrategy, max_candidates: usize) -> OptimizationScenario<'static> {
    OptimizationScenario {
        ship: "uss_kelvin",
        ship_tier: Some(10),
        ship_level: Some(44),
        hostile: "731419826",
        simulation_count: 200,
        max_candidates: Some(max_candidates),
        strategy,
        profile_id: Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
        ..OptimizationScenario::default()
    }
}

#[test]
fn estimates_count_the_crews_and_fights_of_real_searches() {
    let registry = DataRegistry::load().unwrap();
    let chain = |kills_target| ChainGrindParams {
        kills_target,
        secondary: ChainSecondaryObjective::MinHullDamage,
    };
    for (strategy, max_candidates, kills_target) in [
        (OptimizerStrategy::Exhaustive, 100, None),
        (OptimizerStrategy::Exhaustive, 1_200, None),
        (OptimizerStrategy::Exhaustive, 600, Some(2)),
        (OptimizerStrategy::Tiered, 100, None),
        (OptimizerStrategy::Tiered, 1_200, None),
        (OptimizerStrategy::Tiered, 600, Some(2)),
        (OptimizerStrategy::RandomStratified, 600, None),
    ] {
        let scenario = OptimizationScenario {
            chain_grind: kills_target.map(chain),
            ..scenario(strategy, max_candidates)
        };
        let case = format!("{strategy:?}, {max_candidates} crews, chain {kills_target:?}");
        let run =
            optimize_scenario_with_progress_with_registry(&registry, &scenario, |_| true, || true);
        let trials = match &run.tiered_scout_budget {
            Some(budget) => budget.scout_trials_executed_total + budget.confirm_trials_total,
            None => run.ranked.iter().map(|row| row.trials_run as u64).sum(),
        } + run.candidate_funnel.prefilter_fights();
        let estimate = estimate_search(&registry, &scenario);
        assert_eq!(
            run.candidate_funnel.generated_candidates,
            Some(estimate.crews),
            "{case}"
        );
        let fights = trials * u64::from(kills_target.unwrap_or(1));
        let share = fights as f64 / estimate.fights as f64;
        assert!((0.95..=1.05).contains(&share), "{case}: {share}");
    }
}

#[test]
fn the_genetic_estimate_is_close_to_the_crews_that_evolve() {
    let registry = DataRegistry::load().unwrap();
    let scenario = scenario(OptimizerStrategy::Genetic, 1);
    let config = GeneticConfig {
        ship_tier: scenario.ship_tier,
        ship_level: scenario.ship_level,
        roster_profile_id: scenario.profile_id.map(String::from),
        sims_per_eval: 100,
        ..GeneticConfig::default()
    };
    // One search can evolve half or twice as many crews as the next, so look at the average.
    const SEARCHES: u64 = 8;
    let evolved: u64 = (0..SEARCHES)
        .map(|seed| {
            let (_, stats) = run_genetic_optimizer_ranked_with_stats(
                scenario.ship,
                scenario.hostile,
                &config,
                seed,
                scenario.simulation_count,
                Some(&registry),
                |_, _, _| true,
                || true,
            );
            stats.unique_crews_evaluated as u64
        })
        .sum();
    // The statistics count a crew once, also when it returns in a later generation and fights
    // again.
    let estimate = estimate_search(&registry, &scenario).crews as f64;
    let share = evolved as f64 / SEARCHES as f64 / estimate;
    assert!((0.4..=1.1).contains(&share), "{share}");
}
