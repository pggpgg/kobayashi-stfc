//! Polaron Solo Squadron hostiles (`loca_id` 97100..=97102, levels 51-79):
//! - engagement classification (one player's ships, so Solo Armada and not Group Armada);
//! - *Experimental Defense Array* (`431997058`, translation `97002`): Inertial Diverters,
//!   Isolytic Dampeners and Shield Sweep, and none of the extra Polaron Prototype clauses;
//! - *Polaron Weaponry ∃* (`435761413`, translation `97001`): Bane of the Enemy destroys a ship
//!   with Dajash Tolra, Chang or Toli on board on the first landed hostile weapon shot.

use kobayashi::combat::abilities::{
    Ability, AbilityClass, AbilityEffect, CrewSeat, CrewSeatContext,
    BANE_OF_THE_ENEMY_OFFICER_LCARS_IDS, TAL_OFFICER_LCARS_ID, YUKI_OFFICER_LCARS_ID,
};
use kobayashi::combat::types::{CombatGameContext, OpponentKind, WeaponFiringSchedule};
use kobayashi::combat::{
    simulate_combat_with_defender_faction_and_defender_crew, Combatant, CrewConfiguration,
    DefenderStats, EnemyType, OpponentFactionTag, ShipType, SimulationConfig, SimulationResult,
    TimingWindow, TraceMode, WeaponStats, WeaponType,
};
use kobayashi::data::hostile::{load_hostile_index, HostileRecord, DEFAULT_HOSTILES_INDEX_PATH};
use kobayashi::data::hostile_ability_resolve::{
    hostile_abilities_to_defender_crew, hostile_ability_catalog_for_default_path,
};
use kobayashi::data::loader::resolve_hostile;
use kobayashi::data::officer_eligibility::{
    derive_combat_battle_type_id, infer_base_hostile_enemy_type,
};
use kobayashi::lcars::{build_officer_model_default, index_lcars_officers_by_id};

/// Level 51 Federation / Klingon / Romulan Polaron Solo Squadron.
const SQUADRONS: [(&str, OpponentFactionTag); 3] = [
    ("3798667077", OpponentFactionTag::Federation),
    ("892763923", OpponentFactionTag::Klingon),
    ("2085197091", OpponentFactionTag::Romulan),
];
/// Level 51+ Federation Polaron Prototype, the closest existing Polaron hostile.
const POLARON_PROTOTYPE: &str = "1020392011";

fn squadron(id: &str) -> HostileRecord {
    resolve_hostile(id).unwrap_or_else(|| panic!("Polaron Solo Squadron {id}"))
}

fn defender_crew(hostile: &HostileRecord) -> CrewConfiguration {
    hostile_abilities_to_defender_crew(
        &hostile.ability,
        hostile_ability_catalog_for_default_path(),
        hostile.level,
    )
}

fn combatant(id: &str) -> Combatant {
    Combatant {
        id: id.to_string(),
        attack: 10_000.0,
        mitigation: 0.0,
        armor: 0.0,
        shield_deflection: 0.0,
        dodge: 0.0,
        damage_reduction: 0.0,
        pierce: 0.0,
        crit_chance: 0.0,
        crit_multiplier: 1.5,
        crit_damage_floor: 0.0,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: 1_000_000.0,
        shield_health: 500_000.0,
        shield_mitigation: 0.8,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: Vec::new(),
        hostile_mitigation_params: None,
    }
}

fn polaron_weapon(attack: f64, shots: u32, first_round: u32) -> WeaponStats {
    WeaponStats {
        attack,
        shots: Some(shots),
        weapon_type: WeaponType::Polaron,
        firing_schedule: Some(WeaponFiringSchedule {
            first_round,
            interval_rounds: 1,
        }),
        ..Default::default()
    }
}

/// Weak mock hull that carries a real squadron's resolved abilities.
fn mock_defender(weapon: WeaponStats) -> Combatant {
    Combatant {
        attack: weapon.attack,
        hull_health: 100_000.0,
        shield_health: 50_000.0,
        shield_mitigation: 1.0,
        weapons: vec![weapon],
        ..combatant("polaron_solo_squadron_mock")
    }
}

fn ship_seat(effect: AbilityEffect) -> CrewSeatContext {
    CrewSeatContext::legacy(
        CrewSeat::Ship,
        Ability {
            name: "test_seat".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::CombatBegin,
            boostable: false,
            effect,
            condition: None,
            weapon_scope: Default::default(),
        },
        false,
    )
}

fn crew(effects: impl IntoIterator<Item = AbilityEffect>) -> CrewConfiguration {
    CrewConfiguration {
        seats: effects.into_iter().map(ship_seat).collect(),
    }
}

fn config(rounds: u32, officers: &[&str]) -> SimulationConfig {
    SimulationConfig {
        rounds,
        seed: 7,
        trace_mode: TraceMode::Events,
        attacker_owner_faction: OpponentFactionTag::Klingon,
        attacker_roster_officer_ids: officers.iter().map(|id| id.to_string()).collect(),
        engagement_enemy_types: EnemyType::SoloArmadas.into(),
        ..Default::default()
    }
}

fn fight(
    attacker: &Combatant,
    defender: &Combatant,
    config: &SimulationConfig,
    attacker_crew: &CrewConfiguration,
    defender_crew: &CrewConfiguration,
) -> SimulationResult {
    simulate_combat_with_defender_faction_and_defender_crew(
        attacker,
        defender,
        config,
        attacker_crew,
        OpponentFactionTag::Federation,
        ShipType::Armada,
        ShipType::Explorer,
        true,
        false,
        defender_crew,
    )
}

fn event_count(result: &SimulationResult, event_type: &str) -> usize {
    result
        .events
        .iter()
        .filter(|event| event.event_type == event_type)
        .count()
}

#[test]
fn every_solo_squadron_is_a_solo_armada_target() {
    let index = load_hostile_index(DEFAULT_HOSTILES_INDEX_PATH).expect("hostile index");
    let squadrons: Vec<_> = index
        .hostiles
        .iter()
        .filter(|entry| entry.hostile_name.ends_with("Polaron Solo Squadron"))
        .collect();
    assert_eq!(squadrons.len(), 51, "17 levels for each of three factions");
    for entry in squadrons {
        assert_eq!(
            entry.inferred_enemy_type.as_deref(),
            Some("solo_armadas"),
            "{} L{}",
            entry.hostile_name,
            entry.level
        );
        assert!(matches!(entry.loca_id, Some(97_100..=97_102)));
    }

    for (id, faction) in SQUADRONS {
        let hostile = squadron(id);
        assert_eq!(hostile.opponent_faction_tag(), faction);
        // `hull_type` 5 is the armada-target hull. `survey` is only its catalog label; combat uses
        // `ShipType::Armada` for solo, group and outpost armadas.
        assert_eq!(hostile.hull_type_raw, 5);
        let enemy_type = infer_base_hostile_enemy_type(Some(&hostile));
        assert_eq!(enemy_type, EnemyType::SoloArmadas);
        assert_eq!(
            hostile.engagement_enemy_types,
            Some(EnemyType::SoloArmadas.into())
        );
    }
}

#[test]
fn solo_squadron_resolves_only_the_clauses_in_its_own_text() {
    for (id, _) in SQUADRONS {
        let hostile = squadron(id);
        let effects: Vec<AbilityEffect> = defender_crew(&hostile)
            .seats
            .into_iter()
            .map(|seat| seat.ability.effect)
            .collect();
        assert_eq!(effects.len(), 4, "{id}: {effects:?}");
        assert!(effects.contains(&AbilityEffect::IsolyticDefenseBonus(50.0)));
        assert!(effects.contains(&AbilityEffect::HostileNegatesStandardDamage));
        assert!(effects.contains(&AbilityEffect::HostileShieldRestoreOnDeplete));
        assert!(effects.contains(&AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer));

        let weapon_types: Vec<WeaponType> = hostile
            .weapons_for_counter_attack(ShipType::Explorer, DefenderStats::default())
            .iter()
            .map(|weapon| weapon.weapon_type)
            .collect();
        assert_eq!(
            weapon_types,
            [
                WeaponType::Polaron,
                WeaponType::Polaron,
                WeaponType::Kinetic
            ]
        );
    }
}

#[test]
fn defense_array_negates_standard_damage_and_holds_the_shield_floor() {
    let defense = defender_crew(&squadron(SQUADRONS[0].0));
    let defender = mock_defender(polaron_weapon(1.0, 1, 1));
    let attacker = combatant("uss_enterprise");
    let config = config(3, &[]);

    // Inertial Diverters: standard damage does nothing.
    let standard = fight(
        &attacker,
        &defender,
        &config,
        &CrewConfiguration::default(),
        &defense,
    );
    assert_eq!(standard.defender_hull_remaining, 100_000.0);
    assert_eq!(standard.defender_shield_remaining, 50_000.0);
    // The same ship wins without the array.
    let undefended = fight(
        &attacker,
        &defender,
        &SimulationConfig {
            rounds: 20,
            ..config.clone()
        },
        &CrewConfiguration::default(),
        &CrewConfiguration::default(),
    );
    assert!(undefended.attacker_won);

    // Isolytic Dampeners: 10,000 standard at +510% isolytic is 51,000, divided by (1 + 50).
    let mut isolytic = attacker.clone();
    isolytic.isolytic_damage = 5.1;
    let one_round = SimulationConfig {
        rounds: 1,
        ..config.clone()
    };
    let dampened = fight(
        &isolytic,
        &defender,
        &one_round,
        &CrewConfiguration::default(),
        &defense,
    );
    assert_eq!(dampened.defender_hull_remaining, 100_000.0);
    assert!((dampened.defender_shield_remaining - 49_000.0).abs() < 1e-6);

    // Shield Sweep: a hit larger than the base shield refills it and never reaches the hull.
    isolytic.isolytic_damage = 1_000.0;
    let swept = fight(
        &isolytic,
        &defender,
        &one_round,
        &CrewConfiguration::default(),
        &defense,
    );
    assert_eq!(swept.defender_hull_remaining, 100_000.0);
    assert_eq!(swept.defender_shield_remaining, 50_000.0);

    // Infusion bypasses the shield: 10,000 standard x 300% per round for three rounds.
    let infusion = fight(
        &attacker,
        &defender,
        &config,
        &crew([AbilityEffect::InfusionCapacitors(300_000.0)]),
        &defense,
    );
    assert!((infusion.defender_hull_remaining - 10_000.0).abs() < 1e-6);
}

#[test]
fn solo_squadron_text_has_no_prototype_only_gates() {
    let defense = defender_crew(&squadron(SQUADRONS[0].0));
    let defender = mock_defender(polaron_weapon(100.0, 1, 1));
    let attacker = combatant("uss_enterprise");
    let no_crew = CrewConfiguration::default();

    // Test of Power, Not Worthy, Thorn in My Side: all absent from translation 97002.
    let mut other_faction = config(12, &[YUKI_OFFICER_LCARS_ID, TAL_OFFICER_LCARS_ID]);
    other_faction.attacker_owner_faction = OpponentFactionTag::Borg;
    let survived = fight(&attacker, &defender, &other_faction, &no_crew, &defense);
    assert_eq!(survived.rounds_simulated, 12);
    assert!((survived.attacker_hull_remaining - (1_000_000.0 - 1_200.0)).abs() < 1e-6);

    // Known Weakness and On Lookout: absent from translation 97001, so the attacking ship's
    // faction does not change Polaron damage.
    let mut same_faction = config(12, &[]);
    same_faction.attacker_owner_faction = OpponentFactionTag::Federation;
    let same = fight(&attacker, &defender, &same_faction, &no_crew, &defense);
    assert_eq!(
        same.attacker_hull_remaining,
        survived.attacker_hull_remaining
    );
}

#[test]
fn bane_of_the_enemy_officer_ids_match_the_officer_catalog() {
    let officers =
        index_lcars_officers_by_id(build_officer_model_default().expect("officer model"));
    let names: Vec<&str> = BANE_OF_THE_ENEMY_OFFICER_LCARS_IDS
        .iter()
        .map(|id| {
            officers
                .get(*id)
                .unwrap_or_else(|| panic!("missing {id}"))
                .name
                .as_str()
        })
        .collect();
    assert_eq!(names, ["Dajash Tolra", "Chang", "Toli"]);
}

#[test]
fn bane_of_the_enemy_kills_on_the_first_landed_weapon_shot() {
    let defense = defender_crew(&squadron(SQUADRONS[0].0));
    let attacker = combatant("uss_enterprise");
    let no_crew = CrewConfiguration::default();
    let volley = mock_defender(polaron_weapon(100.0, 3, 1));

    for id in BANE_OF_THE_ENEMY_OFFICER_LCARS_IDS {
        let lost = fight(&attacker, &volley, &config(5, &[id]), &no_crew, &defense);
        assert!(!lost.attacker_won, "{id}");
        assert_eq!(lost.attacker_hull_remaining, 0.0, "{id}");
        // The fight starts: this is a weapon hit in round 1, not a combat-begin loss.
        assert_eq!(lost.rounds_simulated, 1, "{id}");
        assert_eq!(event_count(&lost, "hostile_lethal_weapon_hit"), 1, "{id}");
    }

    // An officer resolved only from a crew seat counts as on board.
    let mut seat = ship_seat(AbilityEffect::InfusionCapacitors(0.0));
    seat.officer_id = Some("chang-ecc238".to_string());
    let from_seat = fight(
        &attacker,
        &volley,
        &config(5, &[]),
        &CrewConfiguration { seats: vec![seat] },
        &defense,
    );
    assert_eq!(from_seat.attacker_hull_remaining, 0.0);

    // Control: any other crew survives the same volleys.
    let survived = fight(
        &attacker,
        &volley,
        &config(5, &["planetfall-kirk-0def07"]),
        &no_crew,
        &defense,
    );
    assert_eq!(survived.rounds_simulated, 5);
    assert_eq!(event_count(&survived, "hostile_lethal_weapon_hit"), 0);
    assert!((survived.attacker_hull_remaining - (1_000_000.0 - 1_500.0)).abs() < 1e-6);
}

#[test]
fn bane_of_the_enemy_needs_a_hit() {
    let defense = defender_crew(&squadron(SQUADRONS[0].0));
    let attacker = combatant("uss_enterprise");
    let no_crew = CrewConfiguration::default();
    let chang = ["chang-ecc238"];

    // No hostile weapon fires before round 3, so the ship lives until round 3.
    let late = mock_defender(polaron_weapon(100.0, 1, 3));
    let lost = fight(&attacker, &late, &config(5, &chang), &no_crew, &defense);
    assert_eq!(lost.rounds_simulated, 3);
    assert_eq!(lost.attacker_hull_remaining, 0.0);

    // Destroying the hostile before its first shot still wins.
    let won = fight(
        &attacker,
        &late,
        &config(5, &chang),
        &crew([AbilityEffect::InfusionCapacitors(600_000.0)]),
        &defense,
    );
    assert!(won.attacker_won);
    assert_eq!(won.rounds_simulated, 2);

    // A fully deflected volley never hits.
    let single = mock_defender(polaron_weapon(100.0, 1, 1));
    let deflected = fight(
        &attacker,
        &single,
        &config(5, &chang),
        &crew([AbilityEffect::IncomingShotDeflection(1)]),
        &defense,
    );
    assert_eq!(deflected.rounds_simulated, 5);
    assert_eq!(deflected.attacker_hull_remaining, 1_000_000.0);
    // A partly deflected volley still hits.
    let double = mock_defender(polaron_weapon(100.0, 2, 1));
    let partly = fight(
        &attacker,
        &double,
        &config(5, &chang),
        &crew([AbilityEffect::IncomingShotDeflection(1)]),
        &defense,
    );
    assert_eq!(partly.rounds_simulated, 1);
    assert_eq!(partly.attacker_hull_remaining, 0.0);
}

#[test]
fn bane_of_the_enemy_does_not_apply_to_polaron_prototypes() {
    let prototype = squadron(POLARON_PROTOTYPE);
    let attacker = combatant("uss_enterprise");
    let result = fight(
        &attacker,
        &mock_defender(polaron_weapon(100.0, 1, 1)),
        &config(5, &BANE_OF_THE_ENEMY_OFFICER_LCARS_IDS),
        &CrewConfiguration::default(),
        &defender_crew(&prototype),
    );
    assert_eq!(result.rounds_simulated, 5);
    assert!(result.attacker_hull_remaining > 0.0);
}

#[test]
fn solo_armada_battle_type_reaches_the_scenario() {
    assert_eq!(
        derive_combat_battle_type_id(
            OpponentKind::NpcHostile,
            &EnemyType::SoloArmadas.into(),
            CombatGameContext::OpenSpace,
        ),
        Some(8)
    );
}
