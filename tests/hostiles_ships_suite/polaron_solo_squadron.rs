//! Polaron Solo Squadron hostiles (`loca_id` 97100..=97102, levels 51-79):
//! - engagement classification (`InvadingEntities` / non-Armada Solo Squadrons, live-verified
//!   across 6 fights on L53 Federation Polaron Solo Squadron `3231977959`);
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
use kobayashi::data::forbidden_chaos::{
    load_forbidden_chaos, DEFAULT_FORBIDDEN_CHAOS_PATH, KLINGON_MIND_SCANNER_FID as SCANNER,
    PROTOMORPHOSIS_T_CELL_FID as T_CELL,
};
use kobayashi::data::hostile::{load_hostile_index, HostileRecord, DEFAULT_HOSTILES_INDEX_PATH};
use kobayashi::data::hostile_ability_resolve::{
    hostile_abilities_to_defender_crew, hostile_ability_catalog_for_default_path,
};
use kobayashi::data::import::ForbiddenTechEntry;
use kobayashi::data::loader::resolve_hostile;
use kobayashi::data::officer_eligibility::{
    derive_combat_battle_type_id, infer_base_hostile_enemy_type,
};
use kobayashi::data::profile::{
    galactic_anomaly_squadron_support_seats, infusion_modulator_forbidden_tech_seats,
    merge_tech_fids_into_profile_with_level_tier, squadron_forbidden_tech_seats, PlayerProfile,
    GALACTIC_ANOMALY_SQUADRON_SUPPORT_BUFF_ID, INFUSION_MODULATOR_FORBIDDEN_TECH_FID as MODULATOR,
};
use kobayashi::lcars::{
    build_officer_model_default, index_lcars_officers_by_id, resolve_crew_to_buff_set,
    LcarsOfficer, ResolveOptions,
};
use std::collections::HashMap;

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
fn squadron_tech_uses_the_equipped_rank_without_flat_or_economy_bonuses() {
    use AbilityEffect::{
        AttackMultiplier, BaseCritDamageBonus, CritChanceBonus, InfusionCapacitors,
    };
    let catalog = load_forbidden_chaos(DEFAULT_FORBIDDEN_CHAOS_PATH).unwrap();
    let effects = |fid, tier, level| {
        let imported = [ForbiddenTechEntry {
            fid,
            tier,
            level,
            shard_count: 0,
        }];
        let mut profile = PlayerProfile::default();
        merge_tech_fids_into_profile_with_level_tier(
            &mut profile,
            &[fid],
            &imported,
            &catalog,
            true,
        );
        assert!(profile.bonuses.is_empty());
        assert!(squadron_forbidden_tech_seats(&imported, &[], &catalog).is_empty());
        assert!(squadron_forbidden_tech_seats(&[], &[fid], &catalog).is_empty());
        squadron_forbidden_tech_seats(&imported, &[fid], &catalog)
            .into_iter()
            .map(|s| s.ability.effect)
            .collect::<Vec<_>>()
    };
    assert_eq!(effects(T_CELL, 1, 1), [AttackMultiplier(1.2)]);
    assert_eq!(effects(T_CELL, 6, 30), [AttackMultiplier(5.0)]);
    assert!(effects(T_CELL, 6, 31).is_empty());
    assert_eq!(effects(SCANNER, 1, 1), [InfusionCapacitors(3000.)]);
    assert_eq!(effects(SCANNER, 2, 11), [InfusionCapacitors(3980.)]);
    assert_eq!(effects(SCANNER, 3, 10), [InfusionCapacitors(3820.)]);
    assert_eq!(
        effects(SCANNER, 3, 11),
        [InfusionCapacitors(3980.), AttackMultiplier(5.)]
    );
    assert_eq!(effects(SCANNER, 5, 25).len(), 2);
    assert_eq!(effects(SCANNER, 6, 25)[2], CritChanceBonus(0.02));
    assert_eq!(effects(SCANNER, 7, 36).len(), 3);
    assert_eq!(effects(SCANNER, 8, 36)[3], BaseCritDamageBonus(0.5));
    assert_eq!(
        effects(SCANNER, 12, 60),
        [
            InfusionCapacitors(25000.),
            AttackMultiplier(80.),
            CritChanceBonus(0.5),
            BaseCritDamageBonus(5.),
        ]
    );
    assert!(effects(SCANNER, 12, 0).is_empty());
    assert!(effects(SCANNER, 12, 61).is_empty());
}

#[test]
fn squadron_tech_respects_ship_target_and_inertial_diverters() {
    use OpponentFactionTag::{Borg, Federation, Klingon, Romulan, Unknown};
    let catalog = load_forbidden_chaos(DEFAULT_FORBIDDEN_CHAOS_PATH).unwrap();
    let defense = defender_crew(&squadron(SQUADRONS[0].0));
    let defender = mock_defender(polaron_weapon(100., 1, 1));
    let run = |fid, ship, owner, faction, npc, loca_id| {
        let imported = [ForbiddenTechEntry {
            fid,
            tier: 1,
            level: 1,
            shard_count: 0,
        }];
        let mut seats = squadron_forbidden_tech_seats(&imported, &[fid], &catalog);
        // A fixed existing pool makes the T-Cell weapon modifier observable through Diverters.
        seats.push(ship_seat(AbilityEffect::InfusionCapacitors(10_000.)));
        let mut target = squadron(SQUADRONS[0].0);
        target.loca_id = Some(loca_id);
        let cfg = SimulationConfig {
            rounds: 1,
            attacker_owner_faction: owner,
            defender_hostile_tag_mask: target.hostile_tag_mask(),
            engagement_enemy_types: target.engagement_enemy_types_for_combat(),
            ..Default::default()
        };
        let result = simulate_combat_with_defender_faction_and_defender_crew(
            &combatant(ship),
            &defender,
            &cfg,
            &CrewConfiguration { seats },
            faction,
            ShipType::Armada,
            ShipType::Explorer,
            npc,
            !npc,
            &defense,
        );
        defender.hull_health - result.defender_hull_remaining
    };
    for (fid, expected) in [(T_CELL, 2200.), (SCANNER, 1300.)] {
        for (ship, owner) in [
            ("d4", Klingon),
            ("augur", Romulan),
            ("uss_enterprise", Federation),
            ("uss_vengeance", Unknown),
        ] {
            assert_eq!(run(fid, ship, owner, Federation, true, 97_100), expected);
        }
        assert_eq!(run(fid, "borg_cube", Borg, Federation, true, 97_100), 1000.);
        assert_eq!(run(fid, "d4", Klingon, Borg, true, 97_100), 1000.);
        assert_eq!(run(fid, "d4", Klingon, Federation, false, 97_100), 1000.);
        assert_eq!(run(fid, "d4", Klingon, Federation, true, 97_205), 1000.);
        assert_eq!(
            run(fid, "d4", Klingon, Federation, true, 97_200),
            if fid == SCANNER { expected } else { 1000. }
        );
    }
}

#[test]
fn every_solo_squadron_is_an_invading_entity_target() {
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
            Some("invading_entities"),
            "{} L{}",
            entry.hostile_name,
            entry.level
        );
        assert!(matches!(entry.loca_id, Some(97_100..=97_102)));
        let record = squadron(&entry.id);
        assert_eq!(entry.hostile_tags, record.effective_hostile_tags());
        assert_eq!(
            record.hostile_tag_mask(),
            kobayashi::combat::hostile_tags::HOSTILE_TAG_MASK_POLARON_SOLO_SQUADRON
        );
    }

    for (id, faction) in SQUADRONS {
        let hostile = squadron(id);
        assert_eq!(hostile.opponent_faction_tag(), faction);
        // `hull_type` 5 is the squadron/armada hull, but Solo Squadrons are non-Armada
        // `InvadingEntities` (live-verified: TargetNotArmada buffs fire, Armada buffs do not).
        assert_eq!(hostile.hull_type_raw, 5);
        assert_eq!(hostile.ship_type_for_combat(), ShipType::Survey);
        let enemy_type = infer_base_hostile_enemy_type(Some(&hostile));
        assert_eq!(enemy_type, EnemyType::InvadingEntities);
        assert_eq!(
            hostile.engagement_enemy_types,
            Some(EnemyType::InvadingEntities.into())
        );
    }
}

#[test]
fn galactic_anomaly_squadron_support_gates_to_fkr_ships_and_level_53_or_lower_solo_squadrons() {
    use OpponentFactionTag::{Borg, Federation, Klingon, Romulan, Unknown};
    let defense = defender_crew(&squadron(SQUADRONS[0].0));
    let defender = mock_defender(polaron_weapon(100., 1, 1));
    let active_buffs = vec![GALACTIC_ANOMALY_SQUADRON_SUPPORT_BUFF_ID.to_string()];
    assert!(galactic_anomaly_squadron_support_seats(&[]).is_empty());

    let run = |buffs: &[String], ship, owner, faction, npc, loca_id, level| {
        let seats = galactic_anomaly_squadron_support_seats(buffs);
        let mut target = squadron(SQUADRONS[0].0);
        target.loca_id = Some(loca_id);
        let cfg = SimulationConfig {
            rounds: 1,
            attacker_owner_faction: owner,
            defender_hostile_tag_mask: target.hostile_tag_mask(),
            engagement_enemy_types: target.engagement_enemy_types_for_combat(),
            defender_level: level,
            ..Default::default()
        };
        let result = simulate_combat_with_defender_faction_and_defender_crew(
            &combatant(ship),
            &defender,
            &cfg,
            &CrewConfiguration { seats },
            faction,
            ShipType::Survey,
            ShipType::Explorer,
            npc,
            !npc,
            &defense,
        );
        defender.hull_health - result.defender_hull_remaining
    };

    // +10,000 Infusion Capacitors converts 10% of 10,000 standard damage = 1,000 direct hull damage.
    for (ship, owner) in [
        ("uss_enterprise_d", Federation),
        ("d4", Klingon),
        ("augur", Romulan),
        ("uss_vengeance", Unknown),
    ] {
        assert_eq!(
            run(
                &active_buffs,
                ship,
                owner,
                Federation,
                true,
                97_100,
                Some(51)
            ),
            1_000.0
        );
        assert_eq!(
            run(&active_buffs, ship, owner, Klingon, true, 97_101, Some(53)),
            1_000.0
        );
    }
    // Level 55+ Squadrons, missing level, Raid Squadrons, non-FKR ships/targets, PvP, or toggle off: 0.
    assert_eq!(
        run(
            &active_buffs,
            "uss_enterprise_d",
            Federation,
            Federation,
            true,
            97_100,
            Some(55)
        ),
        0.0
    );
    assert_eq!(
        run(
            &active_buffs,
            "uss_enterprise_d",
            Federation,
            Federation,
            true,
            97_100,
            None
        ),
        0.0
    );
    assert_eq!(
        run(
            &active_buffs,
            "uss_enterprise_d",
            Federation,
            Federation,
            true,
            97_200,
            Some(53)
        ),
        0.0
    );
    assert_eq!(
        run(
            &active_buffs,
            "borg_cube",
            Borg,
            Federation,
            true,
            97_100,
            Some(53)
        ),
        0.0
    );
    assert_eq!(
        run(
            &active_buffs,
            "uss_enterprise_d",
            Federation,
            Borg,
            true,
            97_100,
            Some(53)
        ),
        0.0
    );
    assert_eq!(
        run(
            &active_buffs,
            "uss_enterprise_d",
            Federation,
            Federation,
            false,
            97_100,
            Some(53)
        ),
        0.0
    );
    assert_eq!(
        run(
            &[],
            "uss_enterprise_d",
            Federation,
            Federation,
            true,
            97_100,
            Some(53)
        ),
        0.0
    );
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

const UNA: &str = "planetfall-una-ef6aea";
const USH_YN: &str = "planetfall-ush-yn-b4d172";
const MBENGA: &str = "planetfall-m-benga-31eae2";

fn planetfall(
    officers: &HashMap<String, LcarsOfficer>,
    rank: u8,
    captain: &str,
    bridge: &[&str],
    below: &[&str],
) -> CrewConfiguration {
    let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    resolve_crew_to_buff_set(
        captain,
        &ids(bridge),
        &ids(below),
        officers,
        &ResolveOptions {
            tier: Some(rank),
            ..Default::default()
        },
    )
    .crew
}

#[test]
fn fkr_bonuses_stack_on_squadrons_without_opening_other_armadas() {
    use OpponentFactionTag::{Borg, Federation, Unknown};
    let officers = index_lcars_officers_by_id(build_officer_model_default().unwrap());
    let catalog = load_forbidden_chaos(DEFAULT_FORBIDDEN_CHAOS_PATH).unwrap();
    let tech = |tier, level| {
        infusion_modulator_forbidden_tech_seats(
            &[ForbiddenTechEntry {
                fid: MODULATOR,
                tier,
                level,
                shard_count: 0,
            }],
            &[MODULATOR],
            &catalog,
        )
    };
    assert_eq!(tech(2, 11).len(), 1);
    assert_eq!(tech(3, 11).len(), 2);
    assert_eq!(tech(5, 26).len(), 2);
    assert_eq!(tech(6, 26).len(), 3);

    let kirk = "planetfall-kirk-0def07";
    let ortegas = "planetfall-ortegas-408465";
    let scotty = "planetfall-scotty-5a60c7";
    let uhura = "planetfall-uhura-f1ba9e";
    let mut crew = planetfall(&officers, 1, kirk, &[ortegas, scotty], &[]);
    crew.seats.extend(tech(1, 1));
    let defender = mock_defender(polaron_weapon(12000., 1, 1));
    let defense = defender_crew(&squadron(SQUADRONS[0].0));
    let run =
        |crew: &CrewConfiguration, target: &HostileRecord, battle, ship, owner, enemy, npc| {
            let cfg = SimulationConfig {
                rounds: 1,
                attacker_owner_faction: owner,
                combat_battle_type_id: Some(battle),
                defender_hostile_tag_mask: target.hostile_tag_mask(),
                engagement_enemy_types: target.engagement_enemy_types_for_combat(),
                ..Default::default()
            };
            let result = simulate_combat_with_defender_faction_and_defender_crew(
                &combatant(ship),
                &defender,
                &cfg,
                crew,
                enemy,
                ShipType::Armada,
                ShipType::Explorer,
                npc,
                !npc,
                &defense,
            );
            (
                100_000. - result.defender_hull_remaining,
                1_000_000. - result.attacker_hull_remaining,
            )
        };
    let attack = |c, h: &HostileRecord, kind| {
        run(
            c,
            h,
            kind,
            "uss_enterprise",
            Federation,
            h.opponent_faction_tag(),
            true,
        )
    };
    // 2,000 Kirk + 1,000 Modulator amplified by 10% Scotty. Ortegas gives
    // 5,000 mitigation doubled by full Kirk captain synergy.
    let active = (330., 10_000.);
    let inactive = (0., 12_000.);
    let index = load_hostile_index(DEFAULT_HOSTILES_INDEX_PATH).unwrap();
    let mut seen = 0;
    for row in index
        .hostiles
        .iter()
        .filter(|h| h.hostile_name.ends_with("Polaron Solo Squadron"))
    {
        let record = squadron(&row.id);
        assert_eq!(attack(&crew, &record, 8), active, "{}", row.id);
        seen += 1;
    }
    assert_eq!(seen, 51);
    let mut h = squadron(SQUADRONS[0].0);
    let bridge = planetfall(&officers, 5, "", &[uhura], &[]);
    assert_eq!(attack(&bridge, &h, 8), (200., 12_000.));
    // Isolate each remaining bridge effect. Give Scotty a known pool to amplify.
    let kirk_only = planetfall(&officers, 1, "", &[kirk], &[]);
    assert_eq!(attack(&kirk_only, &h, 8), (200., 12_000.));
    let ortegas_only = planetfall(&officers, 1, "", &[ortegas], &[]);
    let (outgoing, incoming) = attack(&ortegas_only, &h, 8);
    assert_eq!(outgoing, 0.);
    assert!((incoming - 12_000. / 1.1).abs() < 1e-6);
    let mut scotty_only = planetfall(&officers, 5, "", &[scotty], &[]);
    scotty_only
        .seats
        .push(ship_seat(AbilityEffect::InfusionCapacitors(1000.)));
    assert_eq!(attack(&scotty_only, &h, 8), (200., 12_000.));
    let mut captain = planetfall(&officers, 1, kirk, &[], &[]);
    captain
        .seats
        .push(ship_seat(AbilityEffect::PolaronMitigation(5000.)));
    let (_, incoming) = attack(&captain, &h, 8);
    assert!((incoming - 12_000. / 1.12).abs() < 1e-6);
    assert_eq!(
        run(&crew, &h, 8, "uss_vengeance", Unknown, Federation, true),
        active
    );
    assert_eq!(
        run(&crew, &h, 8, "borg_cube", Borg, Federation, true),
        inactive
    );
    assert_eq!(
        run(&crew, &h, 8, "uss_enterprise", Federation, Borg, true),
        inactive
    );
    assert_eq!(
        run(
            &crew,
            &h,
            1,
            "uss_enterprise",
            Federation,
            Federation,
            false
        ),
        inactive
    );
    assert_eq!(attack(&crew, &squadron("25478842"), 7), inactive);
    h.loca_id = None;
    assert_eq!(attack(&crew, &h, 8), inactive);
    for kind in [2, 5, 6] {
        assert_eq!(attack(&crew, &h, kind), active);
    }
    h.engagement_enemy_types = Some(EnemyType::GroupArmadas.into());
    for id in [97_200, 97_210, 97_220, 97_300] {
        h.loca_id = Some(id);
        assert_eq!(attack(&crew, &h, 7), active);
        assert_eq!(attack(&bridge, &h, 7), (200., 12_000.));
    }
    h.loca_id = Some(97_205);
    assert_eq!(attack(&crew, &h, 7), inactive);
    assert_eq!(attack(&bridge, &h, 7), inactive);
}

#[test]
fn planetfall_registry_names_and_synergy_match_the_import() {
    let officers = index_lcars_officers_by_id(build_officer_model_default().unwrap());
    let registry: HashMap<String, String> =
        serde_json::from_str(include_str!("../../data/officers/id_registry.json")).unwrap();
    for (source_id, id, name, class, bridge, below) in [
        (
            "246324659",
            UNA,
            "Planetfall Una",
            1,
            "Infusion Ferocity",
            None,
        ),
        (
            "513776384",
            USH_YN,
            "Planetfall Ush'Yn",
            3,
            "Mitigating Circumstances",
            Some("Strength Through Endurance"),
        ),
        (
            "2178159671",
            MBENGA,
            "Planetfall M'Benga",
            2,
            "Infusion Dissection",
            Some("Recuperative Polaron"),
        ),
    ] {
        assert_eq!(registry[source_id], id);
        let o = &officers[id];
        assert_eq!(o.name, name);
        assert_eq!(o.bridge_ability.as_ref().unwrap().name, bridge);
        assert_eq!(
            o.below_decks_ability.as_ref().map(|a| a.name.as_str()),
            below
        );
        assert_eq!(
            o.captain_ability.as_ref().map(|a| a.name.as_str()),
            (id == UNA).then_some("Illyrian Adaptivity")
        );
        let identity = o.native_synergy.as_ref().unwrap().identity;
        assert_eq!((identity.group_id, identity.officer_class), (55, class));
        assert_eq!(o.max_level_by_rank, [5, 10, 15, 20, 30]);
    }
}

#[test]
fn una_uses_synergy_instead_of_rank_and_all_five_rank_curves_resolve() {
    let officers = index_lcars_officers_by_id(build_officer_model_default().unwrap());
    for (i, (una, ush_yn, spike, flat, multiplier)) in [
        (35_000., 10_000., 0.1, 250_000., 0.5),
        (45_000., 12_500., 0.3, 470_000., 0.75),
        (80_000., 18_500., 0.6, 770_000., 1.1),
        (130_000., 28_000., 1.0, 1_120_000., 1.5),
        (200_000., 40_000., 1.5, 1_500_000., 2.0),
    ]
    .into_iter()
    .enumerate()
    {
        let rank = (i + 1) as u8;
        let bridge = planetfall(&officers, rank, UNA, &[USH_YN, MBENGA], &[]);
        let below = planetfall(&officers, rank, UNA, &[], &[USH_YN, MBENGA]);
        let effects = |crew: &CrewConfiguration| {
            crew.seats
                .iter()
                .map(|s| {
                    assert_eq!(s.ability.timing, TimingWindow::CombatBegin);
                    assert!(s.ability.condition.is_some());
                    s.ability.effect
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            effects(&bridge),
            [
                AbilityEffect::PolaronMitigation(1_000_000.),
                AbilityEffect::InfusionCapacitors(una),
                AbilityEffect::InfusionCapacitors(ush_yn),
                AbilityEffect::InfusionCapacitorSpike(spike),
            ]
        );
        assert_eq!(
            effects(&below),
            [
                AbilityEffect::PolaronMitigation(200_000.),
                AbilityEffect::InfusionCapacitors(una),
                AbilityEffect::PolaronMitigation(flat),
                AbilityEffect::PolaronMitigationMultiplier(multiplier),
            ]
        );
    }
    let same_class = planetfall(&officers, 5, UNA, &["planetfall-kirk-0def07"], &[]);
    assert_eq!(
        same_class.seats[0].ability.effect,
        AbilityEffect::PolaronMitigation(300_000.)
    );
}

#[test]
fn squadron_officers_require_an_eligible_ship_and_the_specific_npc_family() {
    use OpponentFactionTag::{Borg, Federation, Klingon, Romulan, Unknown};
    let officers = index_lcars_officers_by_id(build_officer_model_default().unwrap());
    let bridge = planetfall(&officers, 5, UNA, &[USH_YN, MBENGA], &[]);
    let below = planetfall(&officers, 5, UNA, &[], &[USH_YN, MBENGA]);
    let mut target = squadron(SQUADRONS[0].0);
    let defense = defender_crew(&target);
    let defender = mock_defender(polaron_weapon(21_000.0, 1, 1));
    // Hold the enemy weapon and defenses fixed to isolate the officer gates.
    let run = |crew, ship, owner, faction, npc, target: &HostileRecord| {
        let cfg = SimulationConfig {
            rounds: 1,
            attacker_owner_faction: owner,
            defender_hostile_tag_mask: target.hostile_tag_mask(),
            engagement_enemy_types: target.engagement_enemy_types_for_combat(),
            ..Default::default()
        };
        let result = simulate_combat_with_defender_faction_and_defender_crew(
            &combatant(ship),
            &defender,
            &cfg,
            crew,
            faction,
            ShipType::Armada,
            ShipType::Explorer,
            npc,
            !npc,
            &defense,
        );
        (
            100_000. - result.defender_hull_remaining,
            1_000_000. - result.attacker_hull_remaining,
        )
    };
    for (id, faction) in SQUADRONS {
        let solo = squadron(id);
        for (ship, owner) in [
            ("uss_enterprise", Federation),
            ("d4", Klingon),
            ("augur", Romulan),
            ("uss_vengeance", Unknown),
        ] {
            // (200k + 40k) x 2.5 Infusion, 1M Polaron Mitigation.
            assert_eq!(
                run(&bridge, ship, owner, faction, true, &solo),
                (60_000., 1_000.)
            );
        }
    }
    let attack =
        |crew, h: &HostileRecord| run(crew, "uss_enterprise", Federation, Federation, true, h);
    // M'Benga's below-deck multiplier is Raid-only. Una + Ush'Yn give 1.7M flat on Solo.
    assert_eq!(attack(&below, &target), (20_000., 600.));
    let inactive = (0., 21_000.);
    assert_eq!(
        run(&bridge, "borg_cube", Borg, Federation, true, &target),
        inactive
    );
    assert_eq!(
        run(&bridge, "uss_enterprise", Federation, Borg, true, &target),
        inactive
    );
    assert_eq!(
        run(
            &bridge,
            "uss_enterprise",
            Federation,
            Federation,
            false,
            &target
        ),
        inactive
    );
    assert_eq!(attack(&bridge, &squadron(POLARON_PROTOTYPE)), inactive);
    // FKR faction and a Solo Armada engagement alone do not identify a Squadron.
    target.loca_id = Some(47_050);
    assert_eq!(attack(&bridge, &target), inactive);
    assert_eq!(attack(&below, &target), inactive);

    // The scrape has Raid translations but no Raid records. Use those exact ship_name
    // IDs with a synthetic target, including gaps that must not enable any effect.
    target.engagement_enemy_types = Some(EnemyType::GroupArmadas.into());
    for base in [97_200, 97_210, 97_220, 97_300] {
        for offset in 0..3 {
            target.loca_id = Some(base + offset);
            assert_eq!(attack(&bridge, &target), (24_000., 21_000.));
            let (outgoing, incoming) = attack(&below, &target);
            assert_eq!(outgoing, 20_000.);
            // Ush'Yn's 1.5M x 3 with M'Benga, no Una captain bonus.
            assert!((incoming - 21_000. / 91.).abs() < 1e-6);
        }
        target.loca_id = Some(base + 3);
        assert_eq!(attack(&bridge, &target), inactive);
        assert_eq!(attack(&below, &target), inactive);
    }
}
