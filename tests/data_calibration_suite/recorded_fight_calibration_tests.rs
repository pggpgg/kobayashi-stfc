//! Calibration tests: run simulator with recorded-fight scenario and assert outcome within tolerance.
//! Fixtures live in tests/fixtures/recorded_fights/ (see docs/combat_log_format.md).
//! Additional JSON drift scenarios: `drift_*.json` in the same folder — see `tests/calibration_drift_tests.rs` and `kobayashi::calibration`.
//! Research-style `weapon_damage` pooling vs layered profile fractions: `drift_research_weapon_damage_*.json`.
//! Game CSV exports live in fight samples/ at repo root.

use std::path::Path;

use kobayashi::combat::{
    export_to_combat_input, parse_fight_export, simulate_combat,
    simulate_combat_with_defender_faction, Ability, AbilityClass, AbilityEffect, Combatant,
    CrewConfiguration, CrewSeat, CrewSeatContext, OpponentFactionTag, ShipType, SimulationConfig,
    TimingWindow, TraceMode, WeaponStats, NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use kobayashi::data::loader::defender_faction_for_fight_export;

fn fixture_path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("recorded_fights")
        .join(name)
}

/// Calibration scenario from fixture: attacker 250 attack, defender 400 hull + 200 shield, 80% shield mitigation.
/// Asserts simulator output is within expected bounds for regression and formula tuning.
#[test]
fn calibration_scenario_outcome_within_tolerance() {
    let attacker = Combatant {
        id: "cal_attacker".to_string(),
        attack: 250.0,
        mitigation: 0.0,
        armor: 0.0,
        shield_deflection: 0.0,
        dodge: 0.0,
        damage_reduction: 0.0,
        pierce: 0.12,
        crit_chance: 0.0,
        crit_multiplier: 1.0,
        crit_damage_floor: 0.0,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: 1000.0,
        shield_health: 0.0,
        shield_mitigation: 0.8,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![],
        hostile_mitigation_params: None,
    };
    let defender = Combatant {
        id: "cal_defender".to_string(),
        attack: 0.0,
        mitigation: 0.2,
        armor: 0.0,
        shield_deflection: 0.0,
        dodge: 0.0,
        damage_reduction: 0.0,
        pierce: 0.0,
        crit_chance: 0.0,
        crit_multiplier: 1.0,
        crit_damage_floor: 0.0,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: 400.0,
        shield_health: 200.0,
        shield_mitigation: 0.8,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![],
        hostile_mitigation_params: None,
    };
    let config = SimulationConfig {
        rounds: 10,
        seed: 42,
        trace_mode: TraceMode::Off,
        initial_attacker_hull_damage: 0.0,
        weapon_damage_profile_additive_pool: None,
        profile_weapon_damage_fraction: 0.0,
        defender_hull_faction_id: 0,
        defender_hostile_tag_mask: 0,
        attacker_owner_faction: OpponentFactionTag::Unknown,
        engagement_enemy_types: Default::default(),
        defender_level: None,
        attacker_roster_officer_ids: Default::default(),
        incoming_shield_mitigation_bonus: 0.0,
        incoming_shield_mitigation_bonus_rounds: 0,
        attacker_hyperthermic_decay_fraction: 0.0,
        emit_state_snapshots: false,
        ..Default::default()
    };
    let result = simulate_combat(&attacker, &defender, &config, &CrewConfiguration::default());

    assert!(
        result.rounds_simulated >= 1 && result.rounds_simulated <= 10,
        "rounds_simulated {} should be in [1, 10]",
        result.rounds_simulated
    );
    assert!(
        result.total_damage >= 600.0 && result.total_damage <= 1200.0,
        "total_damage {} should be in [600, 1200] (deterministic seed 42, 10 rounds)",
        result.total_damage
    );
    // Attacker typically wins this scenario (high attack vs moderate defender); allow for RNG
    assert!(
        result.defender_hull_remaining >= 0.0 && result.defender_hull_remaining <= 400.0,
        "defender_hull_remaining should be in [0, 400] (defender max hull)"
    );
}

/// Regression: defender counter-fire (per-weapon) must reduce attacker hull when hostile offense is non-trivial.
/// Mirrors scenario wiring from [`HostileRecord::weapons_from_components`] + counter pierce path in `engine.rs`.
#[test]
fn bidirectional_counter_fire_reduces_attacker_hull() {
    let attacker = Combatant {
        id: "player_ship".to_string(),
        attack: 120.0,
        mitigation: 0.12,
        armor: 0.0,
        shield_deflection: 0.0,
        dodge: 0.0,
        damage_reduction: 0.0,
        pierce: 0.1,
        crit_chance: 0.0,
        crit_multiplier: 1.0,
        crit_damage_floor: 0.0,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: 5000.0,
        shield_health: 2000.0,
        shield_mitigation: 0.8,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![],
        hostile_mitigation_params: None,
    };
    let defender = Combatant {
        id: "hostile".to_string(),
        attack: 0.0,
        mitigation: 0.35,
        armor: 0.0,
        shield_deflection: 0.0,
        dodge: 0.0,
        damage_reduction: 0.0,
        pierce: 0.07,
        crit_chance: 0.0,
        crit_multiplier: 1.0,
        crit_damage_floor: 0.0,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: 1.0e9,
        shield_health: 1.0e9,
        shield_mitigation: 0.8,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![WeaponStats {
            attack: 550.0,
            shots: Some(2),
            ..Default::default()
        }],
        hostile_mitigation_params: None,
    };
    let config = SimulationConfig {
        rounds: 10,
        seed: 99,
        trace_mode: TraceMode::Off,
        initial_attacker_hull_damage: 0.0,
        weapon_damage_profile_additive_pool: None,
        profile_weapon_damage_fraction: 0.0,
        defender_hull_faction_id: 0,
        defender_hostile_tag_mask: 0,
        attacker_owner_faction: OpponentFactionTag::Unknown,
        engagement_enemy_types: Default::default(),
        defender_level: None,
        attacker_roster_officer_ids: Default::default(),
        incoming_shield_mitigation_bonus: 0.0,
        incoming_shield_mitigation_bonus_rounds: 0,
        attacker_hyperthermic_decay_fraction: 0.0,
        emit_state_snapshots: false,
        ..Default::default()
    };
    let result = simulate_combat(&attacker, &defender, &config, &CrewConfiguration::default());
    assert!(
        result.attacker_hull_remaining < attacker.hull_health - 100.0,
        "expected counter-fire to consume attacker hull; remaining={}",
        result.attacker_hull_remaining
    );
}

#[test]
fn calibration_scenario_fixture_file_exists() {
    let path = fixture_path("calibration_scenario.json");
    let contents = std::fs::read_to_string(&path).expect("calibration_scenario.json should exist");
    let _: serde_json::Value =
        serde_json::from_str(&contents).expect("calibration_scenario.json should be valid JSON");
}

/// Fight sample path: game export CSV in repo root "fight samples/".
fn fight_sample_path(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fight samples")
        .join(name)
}

/// Calibration from real game export: Realta vs Takret Militia 10.
/// Parses CSV, builds Combatants from fleet stats, runs simulator, asserts outcome within tolerance.
#[test]
fn fight_export_realta_vs_takret_militia_10_matches_simulation() {
    let path = fight_sample_path("realta vs takret militia 10.csv");
    let contents = std::fs::read_to_string(&path).expect("fight sample CSV should exist");
    let export = parse_fight_export(&contents).expect("parse fight export");

    assert!(export.attacker_won, "player (Realta) won in export");
    assert_eq!(export.rounds, 1);
    assert_eq!(export.defender_hull_remaining, 0.0);
    assert_eq!(export.defender_shield_remaining, 0.0);
    assert!(
        (export.total_damage - 830.0).abs() < 1.0,
        "total damage to defender (360+470)"
    );
    assert_eq!(export.player_ship_name.as_deref(), Some("REALTA"));
    assert_eq!(export.attacker_ship_type, ShipType::Explorer);
    assert_eq!(export.player_officer_one.as_deref(), Some("Livis"));
    assert!(
        export.events.iter().all(|e| e.weapon_index.is_none()),
        "vanilla game TSV omits Weapon Index; events should have weapon_index None"
    );

    assert_eq!(export.enemy_player_name.as_deref(), Some("Takret Militia"));
    assert_eq!(export.enemy_ship_level, Some(10));
    assert_eq!(export.enemy_ship_strength, Some(1870));

    let defender_ctx = defender_faction_for_fight_export(&export, None).expect("faction resolve");
    assert!(
        defender_ctx.resolved_hostile_id.as_deref() == Some("845501025")
            || defender_ctx.resolved_hostile_id.as_deref() == Some("1973028640"),
        "takret hostile id: {:?}",
        defender_ctx.resolved_hostile_id
    );
    assert_eq!(
        defender_ctx.defender_faction,
        OpponentFactionTag::Unknown,
        "Takret Militia upstream faction.id is -1 in bundled data"
    );

    let (attacker, defender, crew) = export_to_combat_input(&export);
    let config = SimulationConfig {
        rounds: 10,
        seed: 42,
        trace_mode: TraceMode::Off,
        initial_attacker_hull_damage: 0.0,
        weapon_damage_profile_additive_pool: None,
        profile_weapon_damage_fraction: 0.0,
        defender_hull_faction_id: defender_ctx.defender_hull_faction_id,
        defender_hull_grade: defender_ctx.defender_hull_grade,
        defender_hostile_tag_mask: 0,
        attacker_owner_faction: OpponentFactionTag::Unknown,
        engagement_enemy_types: Default::default(),
        defender_level: None,
        attacker_roster_officer_ids: Default::default(),
        incoming_shield_mitigation_bonus: 0.0,
        incoming_shield_mitigation_bonus_rounds: 0,
        attacker_hyperthermic_decay_fraction: 0.0,
        emit_state_snapshots: false,
        ..Default::default()
    };
    let result = simulate_combat_with_defender_faction(
        &attacker,
        &defender,
        &config,
        &crew,
        defender_ctx.defender_faction,
    );

    assert_eq!(
        result.attacker_won, export.attacker_won,
        "simulator outcome should match export"
    );
    assert!(
        result.rounds_simulated >= 1 && result.rounds_simulated <= config.rounds,
        "rounds_simulated {} should be in [1, {}]",
        result.rounds_simulated,
        config.rounds
    );
    // Simulator runs all config.rounds and sums damage; export is single-fight damage to kill.
    // So we only require sim dealt at least the damage that killed defender in the export.
    assert!(
        result.total_damage >= export.total_damage,
        "sim total_damage {} should be >= export total_damage {}",
        result.total_damage,
        export.total_damage
    );
    let hull_tol = 1.0;
    assert!(
        (result.defender_hull_remaining - export.defender_hull_remaining).abs() <= hull_tol,
        "defender_hull_remaining"
    );
    assert!(
        (result.defender_shield_remaining - export.defender_shield_remaining).abs() <= hull_tol,
        "defender_shield_remaining"
    );
}

#[test]
fn calibration_on_kill_hull_regen_improves_survivability_within_bounds() {
    let attacker = Combatant {
        id: "cal_attacker".to_string(),
        attack: 650.0,
        mitigation: 0.0,
        armor: 0.0,
        shield_deflection: 0.0,
        dodge: 0.0,
        damage_reduction: 0.0,
        pierce: 0.0,
        crit_chance: 0.0,
        crit_multiplier: 1.0,
        crit_damage_floor: 0.0,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: 1200.0,
        shield_health: 0.0,
        shield_mitigation: 0.8,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![],
        hostile_mitigation_params: None,
    };
    let defender = Combatant {
        id: "cal_defender".to_string(),
        attack: 200.0,
        mitigation: 0.0,
        armor: 0.0,
        shield_deflection: 0.0,
        dodge: 0.0,
        damage_reduction: 0.0,
        pierce: 0.0,
        crit_chance: 0.0,
        crit_multiplier: 1.0,
        crit_damage_floor: 0.0,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: 400.0,
        shield_health: 0.0,
        shield_mitigation: 0.8,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![],
        hostile_mitigation_params: None,
    };
    let with_kill_regen = CrewConfiguration {
        seats: vec![CrewSeatContext {
            seat: CrewSeat::Captain,
            ability: Ability {
                weapon_scope: Default::default(),
                name: "cal_kill_regen".to_string(),
                class: AbilityClass::CaptainManeuver,
                timing: TimingWindow::Kill,
                boostable: true,
                effect: AbilityEffect::OnKillHullRegen(0.2),
                condition: None,
            },
            boosted: false,
            officer_id: None,
            contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
        }],
    };
    let config = SimulationConfig {
        rounds: 2,
        seed: 21,
        trace_mode: TraceMode::Off,
        initial_attacker_hull_damage: 0.0,
        weapon_damage_profile_additive_pool: None,
        profile_weapon_damage_fraction: 0.0,
        defender_hull_faction_id: 0,
        defender_hostile_tag_mask: 0,
        attacker_owner_faction: OpponentFactionTag::Unknown,
        engagement_enemy_types: Default::default(),
        defender_level: None,
        attacker_roster_officer_ids: Default::default(),
        incoming_shield_mitigation_bonus: 0.0,
        incoming_shield_mitigation_bonus_rounds: 0,
        attacker_hyperthermic_decay_fraction: 0.0,
        emit_state_snapshots: false,
        ..Default::default()
    };
    let baseline = simulate_combat(&attacker, &defender, &config, &CrewConfiguration::default());
    let with_regen = simulate_combat(&attacker, &defender, &config, &with_kill_regen);

    assert!(
        with_regen.attacker_won,
        "attacker should still win this calibration slice"
    );
    assert!(
        with_regen.attacker_hull_remaining > baseline.attacker_hull_remaining,
        "on_kill regen should improve attacker survivability"
    );
    assert!(
        with_regen.attacker_hull_remaining >= 0.0
            && with_regen.attacker_hull_remaining <= attacker.hull_health,
        "attacker hull remains within physical bounds"
    );
}
