use kobayashi::data::data_registry::DataRegistry;
use kobayashi::data::profile_index::DEMO_PROFILE_ID;
use kobayashi::optimizer::{
    optimize_scenario_with_progress_with_registry, OptimizationScenario, OptimizerStrategy,
};

/// The winners of these fights need officers from deep inside the pools, and the analytical model
/// underrates some of them. A search that leaves either out loses to a plain random draw.
#[test]
fn ranked_searches_are_as_strong_as_a_random_draw_of_the_same_size() {
    let registry = DataRegistry::load().expect("data registry");
    for (ship, ship_tier, ship_level, below_decks_slots, hostile) in [
        ("uss_enterprise", 9, 45, 7, "3388186365"),
        ("uss_kelvin", 10, 44, 4, "4129778299"),
        ("uss_franklin_a", 12, 33, 4, "3089914043"),
    ] {
        let best_win_rate = |strategy| {
            let scenario = OptimizationScenario {
                ship,
                ship_tier: Some(ship_tier),
                ship_level: Some(ship_level),
                below_decks_slots,
                hostile,
                simulation_count: 400,
                max_candidates: Some(1_024),
                strategy,
                profile_id: Some(DEMO_PROFILE_ID),
                ..OptimizationScenario::default()
            };
            let run = optimize_scenario_with_progress_with_registry(
                &registry,
                &scenario,
                |_| true,
                || true,
            );
            run.ranked.first().map_or(0.0, |crew| crew.win_rate)
        };
        let random = best_win_rate(OptimizerStrategy::RandomStratified);
        for strategy in [OptimizerStrategy::Tiered, OptimizerStrategy::Exhaustive] {
            let found = best_win_rate(strategy);
            assert!(
                found >= random - 0.02,
                "{ship}, {strategy:?}: {found}, random crews {random}"
            );
        }
    }
}
