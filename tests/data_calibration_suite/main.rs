// Consolidated integration test crate (21 modules) to reduce Cargo compile/link overhead.

mod apex_research_warnings;
mod calibration_drift_tests;
mod calibration_scoreboard_tests;
mod data_provenance_tests;
mod demo_roster_bundle_test;
mod log_ingest_tests;
mod normalize_ship_ability_catalog;
mod offline_cli;
mod openapi_contract_test;
mod openapi_optimizer_wire_contract;
mod openapi_response_contract_test;
mod openapi_schema_parity_test;
mod recorded_fight_calibration_tests;
mod research_conditional_defense;
mod research_hull_repair;
mod research_orlop_defense;
mod research_profile_merge_tests;
mod research_real_log_diagnostics;
mod roster_import_safety;
mod server_browser_boundary;
mod workflow_security;
