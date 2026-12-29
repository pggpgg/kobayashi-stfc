//! Regression test for the 2026 Leslie nerf: his captain's maneuver "Minor Damage Control"
//! is now capped at Hostile Level 51 via the canonical `TargetMaxLevel` token.
//!
//! The devs also referenced a 10-round limit in game data but explicitly stated it is
//! **not enforced** in live combat, so this test does not assert any round cap.

use kobayashi::combat::abilities::{
    AbilityClass, AbilityCondition, AbilityEffect, CombatContext, CrewSeat, CrewSeatContext,
    TimingWindow,
};
use kobayashi::combat::condition::evaluate_ability_condition;
use kobayashi::combat::types::{EnemyTypes, OpponentFactionTag, ShipType};
use kobayashi::combat::{
    simulate_combat_with_defender_faction_and_defender_crew, Combatant, CrewConfiguration,
    SimulationConfig, TraceMode, WeaponStats,
};
use kobayashi::lcars::{build_officer_model_file_default, resolve_officer_ability, ResolveOptions};

const LESLIE_ID: &str = "leslie-975ce0";

fn load_leslie_captain_contexts() -> Vec<CrewSeatContext> {
    let officers = build_officer_model_file_default()
        .expect("build officer model")
        .officers;
    let leslie = officers
        .into_iter()
        .find(|o| o.id == LESLIE_ID)
        .expect("Leslie must be present in officers.lcars.yaml");
    let cap = leslie
        .captain_ability
        .clone()
        .expect("Leslie must have a captain ability");
    let opts = ResolveOptions::default();
    resolve_officer_ability(
        &leslie,
        &cap,
        CrewSeat::Captain,
        AbilityClass::CaptainManeuver,
        &opts,
        0,
    )
}

fn ctx_with(hull_pct: f64, defender_level: Option<u32>) -> CombatContext {
    CombatContext {
        round_index: 1,
        defender_hull_pct: 1.0,
        defender_shield_pct: 1.0,
        attacker_hull_pct: hull_pct,
        attacker_hull_pct_of_fight_start: Some(hull_pct),
        attacker_shield_pct: 1.0,
        attacker_morale_active: false,
        defender_morale_active: false,
        defender_burning_active: false,
        defender_hull_breach_active: false,
        attacker_burning_active: false,
        attacker_hull_breach_active: false,
        defender_assimilated_active: false,
        defender_faction: OpponentFactionTag::Unknown,
        defender_hull_faction_id: 0,
        defender_hull_grade: 0,
        defender_ship_type: ShipType::Battleship,
        attacker_ship_type: ShipType::Explorer,
        attacker_ship_id: std::sync::Arc::from(""),
        defender_is_npc_hostile: true,
        defender_is_player_ship: false,
        attacker_tal_assigned_captain_or_bridge: false,
        defender_hostile_tag_mask: 0,
        attacker_owner_faction: OpponentFactionTag::Unknown,
        engagement_enemy_types: std::sync::Arc::new(EnemyTypes::default()),
        combat_battle_type_id: None,
        combat_game_context: kobayashi::combat::CombatGameContext::OpenSpace,
        attacker_is_defending: false,
        attacker_at_station: false,
        defender_level,
    }
}

#[test]
fn leslie_captain_ability_condition_is_and_of_hull_below_and_level_cap_51() {
    let contexts = load_leslie_captain_contexts();
    assert!(
        !contexts.is_empty(),
        "Leslie captain ability must resolve into at least one crew seat context"
    );
    let condition = contexts[0]
        .ability
        .condition
        .clone()
        .expect("Leslie CM must carry a gating condition after 2026 nerf");
    let children = match &condition {
        AbilityCondition::And(children) => children.clone(),
        other => panic!("expected And(_) gating condition, got {other:?}"),
    };

    let has_level_cap = children
        .iter()
        .any(|c| matches!(c, AbilityCondition::DefenderLevelAtMost(51)));
    assert!(
        has_level_cap,
        "Leslie CM must include DefenderLevelAtMost(51); got children: {children:?}"
    );

    let has_hull_below_35 = children.iter().any(|c| {
        matches!(
            c,
            AbilityCondition::StatBelow { stat, threshold_pct }
                if stat == "attacker_hull_pct_of_fight_start" && (*threshold_pct - 0.35).abs() < 1e-12
        )
    });
    assert!(
        has_hull_below_35,
        "Leslie CM must keep the start-relative hull<35% gate; got children: {children:?}"
    );
    assert_eq!(contexts[0].ability.timing, TimingWindow::RoundEnd);
    assert!(
        matches!(
            contexts[0].ability.effect,
            AbilityEffect::HullRegenMaxFraction(f) if (f - 0.05).abs() < 1e-12
        ),
        "Leslie CM must compile to RoundEnd HullRegenMaxFraction(0.05), got {:?}",
        contexts[0].ability.effect
    );
}

#[test]
fn leslie_captain_ability_activates_against_level_51_and_below_when_hull_low() {
    let contexts = load_leslie_captain_contexts();
    let condition = contexts[0]
        .ability
        .condition
        .clone()
        .expect("Leslie CM gating condition");

    // Hull below 35% and hostile level <= 51 → ability activates.
    let ctx_eligible = ctx_with(0.10, Some(51));
    assert!(
        evaluate_ability_condition(&condition, &ctx_eligible),
        "Leslie CM must activate vs level-51 hostile with hull < 35%"
    );

    let ctx_eligible_low = ctx_with(0.10, Some(30));
    assert!(
        evaluate_ability_condition(&condition, &ctx_eligible_low),
        "Leslie CM must activate vs level-30 hostile with hull < 35%"
    );
}

#[test]
fn leslie_captain_ability_blocked_against_level_52_and_above() {
    let contexts = load_leslie_captain_contexts();
    let condition = contexts[0]
        .ability
        .condition
        .clone()
        .expect("Leslie CM gating condition");

    // Hull criteria met but level > 51 → ability must not activate (post-nerf cap).
    let ctx_capped = ctx_with(0.10, Some(52));
    assert!(
        !evaluate_ability_condition(&condition, &ctx_capped),
        "Leslie CM must be blocked vs level-52 hostile"
    );

    let ctx_capped_high = ctx_with(0.10, Some(70));
    assert!(
        !evaluate_ability_condition(&condition, &ctx_capped_high),
        "Leslie CM must be blocked vs level-70 hostile"
    );
}

#[test]
fn leslie_captain_ability_still_respects_hull_gate_below_level_cap() {
    let contexts = load_leslie_captain_contexts();
    let condition = contexts[0]
        .ability
        .condition
        .clone()
        .expect("Leslie CM gating condition");

    // Level <= 51 but hull healthy → hull gate still blocks activation.
    let ctx_healthy = ctx_with(0.90, Some(40));
    assert!(
        !evaluate_ability_condition(&condition, &ctx_healthy),
        "Leslie CM must not activate when hull is above 35%, even vs a low-level hostile"
    );
}

#[test]
fn leslie_captain_heals_at_round_end_when_hull_drops_below_35_pct_of_fight_start() {
    let contexts = load_leslie_captain_contexts();
    let crew = CrewConfiguration { seats: contexts };
    let attacker = Combatant {
        id: "att".to_string(),
        attack: 10.0,
        mitigation: 0.0,
        pierce: 0.0,
        crit_chance: 0.0,
        crit_multiplier: 1.5,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: 1_000.0,
        shield_health: 0.0,
        shield_mitigation: 0.0,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![WeaponStats {
            attack: 10.0,
            shots: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    // Defender deals 700 hull damage in R1 -> attacker drops to 300/1000 (30% < 35% of fight start),
    // so Leslie heals +5% max hull (+50) at R1 end -> 350 remaining.
    let defender = Combatant {
        id: "def".to_string(),
        attack: 700.0,
        hull_health: 100_000.0,
        shield_health: 0.0,
        weapons: vec![WeaponStats {
            attack: 700.0,
            shots: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut cfg_ok = SimulationConfig {
        rounds: 1,
        seed: 7,
        trace_mode: TraceMode::Off,
        defender_level: Some(51),
        ..Default::default()
    };
    let res_ok = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg_ok,
        &crew,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Explorer,
        true,
        false,
        &CrewConfiguration::default(),
    );
    assert!(
        (res_ok.attacker_hull_remaining - 350.0).abs() < 1e-6,
        "Leslie should heal +50 HHP at R1 end vs L51 (got {})",
        res_ok.attacker_hull_remaining
    );

    // Against L52 hostile, Leslie is capped out -> stays at 300 HHP.
    cfg_ok.defender_level = Some(52);
    let res_capped = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg_ok,
        &crew,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Explorer,
        true,
        false,
        &CrewConfiguration::default(),
    );
    assert!(
        (res_capped.attacker_hull_remaining - 300.0).abs() < 1e-6,
        "Leslie must stay inactive vs L52 (got {})",
        res_capped.attacker_hull_remaining
    );

    // Pre-damaged ship starting at 500/1000 HHP taking 200 damage ends R1 at 300/500 = 60% of
    // fight-start hull (above 35% of start, even though 30% of max hull): Leslie must NOT heal!
    let mut cfg_predamaged = cfg_ok.clone();
    cfg_predamaged.defender_level = Some(51);
    cfg_predamaged.initial_attacker_hull_damage = 500.0;
    let mut def_200 = defender.clone();
    def_200.attack = 200.0;
    def_200.weapons[0].attack = 200.0;
    let res_predamaged = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &def_200,
        &cfg_predamaged,
        &crew,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Explorer,
        true,
        false,
        &CrewConfiguration::default(),
    );
    assert!(
        (res_predamaged.attacker_hull_remaining - 300.0).abs() < 1e-6,
        "Leslie must evaluate 35% against fight-start hull, not max hull (got {})",
        res_predamaged.attacker_hull_remaining
    );
}
