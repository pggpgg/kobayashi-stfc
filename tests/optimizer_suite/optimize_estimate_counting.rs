use kobayashi::data::data_registry::DataRegistry;
use kobayashi::data::heuristics::BelowDecksPoolMode;
use kobayashi::optimizer::chain::{ChainGrindParams, ChainSecondaryObjective};
use kobayashi::optimizer::crew_generator::{
    CandidateStrategy, CrewGenerator, NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS,
};
use kobayashi::optimizer::genetic::{run_genetic_optimizer_ranked_with_stats, GeneticConfig};
use kobayashi::optimizer::time_estimate::estimate_search;
use kobayashi::optimizer::{
    optimize_scenario_with_progress_with_registry, OptimizationScenario, OptimizerStrategy,
};
use kobayashi::server::api::optimize_estimate_payload;

#[test]
fn omitted_limit_estimate_matches_the_actual_safety_limit() {
    let registry = DataRegistry::load().unwrap();
    let generator = CrewGenerator::with_strategy(CandidateStrategy {
        max_candidates: None,
        below_decks_slots: 2,
        ..CandidateStrategy::default()
    });
    let expected = generator.effective_run_candidate_count_from_registry(
        &registry,
        "realta",
        "2918121098",
        0,
        Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
    );
    let response = optimize_estimate_payload(
        &registry,
        "/api/optimize/estimate?ship=realta&hostile=2918121098&below_decks_slots=2",
        Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
    )
    .unwrap();
    let body: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert_eq!(body["estimated_candidates"].as_u64(), Some(expected as u64));
    assert!(expected <= 10_000);
}

#[test]
fn estimate_matches_bounded_generation_without_materializing_every_crew() {
    let registry = DataRegistry::load().unwrap();
    for mode in [
        BelowDecksPoolMode::Strict,
        BelowDecksPoolMode::Scored,
        BelowDecksPoolMode::Relaxed,
    ] {
        for cap in [1, 17] {
            let generator = CrewGenerator::with_strategy(CandidateStrategy {
                max_candidates: Some(cap),
                below_decks_pool_mode: mode,
                below_decks_slots: 2,
                ..CandidateStrategy::default()
            });
            let expected = generator
                .generate_candidates_from_registry(
                    &registry,
                    "realta",
                    "2918121098",
                    0,
                    Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
                )
                .len();
            let path = format!(
                "/api/optimize/estimate?ship=realta&hostile=2918121098&max_candidates={cap}&below_decks_pool_mode={}&below_decks_slots=2",
                mode.as_api_str()
            );
            let response = optimize_estimate_payload(
                &registry,
                &path,
                Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
            )
            .unwrap();
            let body: serde_json::Value = serde_json::from_str(&response).unwrap();
            assert_eq!(body["estimated_candidates"].as_u64(), Some(expected as u64));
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
        };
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
    let (_, stats) = run_genetic_optimizer_ranked_with_stats(
        scenario.ship,
        scenario.hostile,
        &config,
        scenario.seed,
        scenario.simulation_count,
        Some(&registry),
        |_, _, _| true,
        || true,
    );
    // The statistics count a crew once, also when it returns in a later generation and fights
    // again.
    let share =
        stats.unique_crews_evaluated as f64 / estimate_search(&registry, &scenario).crews as f64;
    assert!((0.4..=1.1).contains(&share), "{share}");
}
