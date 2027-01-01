// Consolidated integration test crate (21 modules) to reduce Cargo compile/link overhead.

mod chain_grind_tests;
mod chain_loot_farming;
mod compare_headroom;
mod local_refinement_lanes;
mod no_hot_loop_warnings;
mod optimize_estimate_counting;
mod optimize_history_fingerprint_tests;
mod optimize_job_sse_tests;
mod optimize_pareto_tags;
mod optimizer_efficiency_regression;
mod optimizer_method_bench_tests;
mod optimizer_objectives;
mod optimizer_request_boundaries;
mod optimizer_support_warnings;
mod pvp_simulate;
mod search_strength;
mod sensitivity_engine_tests;
mod sensitivity_jobs_tests;
mod sensitivity_morris_tests;
mod sensitivity_scenario_validation;
mod sensitivity_sobol_tests;
