//! End-to-end tests for the Academy Drones loop (Starfleet Academy Space + Duo Wave Defense):
//!
//! 1. `HOSTILE_TAG_MASK_ACADEMY` derived from Starfleet Academy `[ACAD]` faction `2074216339`.
//! 2. Starfleet Academy Remote Campus (`building_87`, `buff_341625291`) Critical Mitigation rating
//!    applied after `crit_damage_floor` (`50.0` from `Critical Training`) and Hull Breach,
//!    and gated strictly to `[ACAD]` hostiles.
//! 3. Interceptor `Academy Training Drone` (`Apex Offense`) resolving `ApexShredBonus` (+0.5 L61-70,
//!    +1.0 L71-82) onto `defender.apex_shred` and piercing player `apex_barrier`.
//! 4. Survey `Academy Training Drone ⇔` (`Critical Defense`) resolving `CritMitigationRating(50_000)`
//!    onto defender crew and halving player outbound crit damage past `crit_damage_floor`.

use std::collections::HashMap;
use std::path::Path;

use kobayashi::combat::hostile_tags::{
    hostile_tag_mask_for_slug, mask_from_native_faction, HOSTILE_TAG_MASK_ACADEMY,
};
use kobayashi::combat::{
    simulate_combat_with_defender_faction_and_defender_crew, Ability, AbilityClass,
    AbilityCondition, AbilityEffect, Combatant, CrewConfiguration, CrewSeat, CrewSeatContext,
    OpponentFactionTag, ShipType, SimulationConfig, TimingWindow, WeaponStats, WeaponType,
    NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use kobayashi::data::building::{
    BuildingBonusContext, BuildingDefenderOpponent, BuildingIndex, BuildingIndexEntry, BuildingMode,
};
use kobayashi::data::data_registry::DataRegistry;
use kobayashi::data::hostile_ability_resolve::{
    hostile_abilities_to_defender_crew, hostile_ability_catalog_for_default_path,
};
use kobayashi::data::import::BuildingEntry;
use kobayashi::data::profile::{merge_building_bonuses_into_profile, PlayerProfile};

fn simple_combatant(id: &str, attack: f64, hull: f64, shield: f64) -> Combatant {
    Combatant {
        id: id.to_string(),
        attack,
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
        hull_health: hull,
        shield_health: shield,
        shield_mitigation: 0.8,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![WeaponStats {
            attack,
            shots: Some(1),
            pierce: Some(0.0),
            crit_chance: Some(0.0),
            crit_multiplier: Some(1.0),
            proc_chance: Some(0.0),
            proc_multiplier: Some(1.0),
            weapon_type: WeaponType::Energy,
            ..Default::default()
        }],
        hostile_mitigation_params: None,
    }
}

#[test]
fn academy_hostiles_carry_academy_tag_and_non_academy_do_not() {
    assert_eq!(
        hostile_tag_mask_for_slug("academy_hostile"),
        Some(HOSTILE_TAG_MASK_ACADEMY)
    );
    assert_eq!(
        hostile_tag_mask_for_slug("academy"),
        Some(HOSTILE_TAG_MASK_ACADEMY)
    );
    assert_eq!(
        mask_from_native_faction(2_074_216_339),
        HOSTILE_TAG_MASK_ACADEMY
    );

    let registry = DataRegistry::load().expect("DataRegistry::load");

    // Representative Academy Drones: Battleship, Explorer, Interceptor, Survey ⇔, Combat Drone
    for id in [
        "119702050",
        "2036079893",
        "355733745",
        "2741147226",
        "592346452",
    ] {
        let rec = registry
            .resolve_hostile(id)
            .unwrap_or_else(|| panic!("Academy hostile {id} must resolve"));
        assert_ne!(
            rec.hostile_tag_mask() & HOSTILE_TAG_MASK_ACADEMY,
            0,
            "Academy hostile {} ({}) must carry HOSTILE_TAG_MASK_ACADEMY",
            rec.id,
            rec.hostile_name
        );
        assert!(
            rec.effective_hostile_tags()
                .iter()
                .any(|t| t == "academy_hostile"),
            "Academy hostile {} must include academy_hostile in effective_hostile_tags",
            rec.id
        );
    }

    // Non-Academy hostile (e.g. L40 Acrocanth / Gorn Hunter) must not carry Academy tag.
    let index = registry.hostile_index().expect("hostile index");
    let non_academy = index
        .hostiles
        .iter()
        .find(|h| !h.hostile_name.contains("Academy") && !h.hostile_name.contains("Repair Drone"))
        .expect("non-academy hostile in index");
    let non_acad_rec = registry
        .resolve_hostile(&non_academy.id)
        .expect("non-academy hostile record");
    assert_eq!(
        non_acad_rec.hostile_tag_mask() & HOSTILE_TAG_MASK_ACADEMY,
        0,
        "non-Academy hostile {} ({}) must not carry HOSTILE_TAG_MASK_ACADEMY",
        non_acad_rec.id,
        non_acad_rec.hostile_name
    );
}

#[test]
fn remote_campus_crit_mitigation_cuts_drone_crits_past_crit_floor_and_gates_on_academy() {
    let data_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/buildings");
    let mut bid_to_id = HashMap::new();
    bid_to_id.insert(87i64, "building_87".to_string());
    let building_index = BuildingIndex {
        data_version: None,
        source_note: None,
        buildings: vec![BuildingIndexEntry {
            id: "building_87".to_string(),
            building_name: "Starfleet Academy: Remote Campus".to_string(),
            file: Some("87_starfleet_academy_remote_campus".to_string()),
            bid: Some(87),
        }],
    };
    let imported = vec![BuildingEntry { bid: 87, level: 30 }];
    let pve_ctx = BuildingBonusContext {
        mode: BuildingMode::ShipCombat,
        defender_opponent: BuildingDefenderOpponent::NpcHostile,
        ..BuildingBonusContext::default()
    };
    let mut profile = PlayerProfile::default();
    merge_building_bonuses_into_profile(
        &mut profile,
        &imported,
        &bid_to_id,
        &building_index,
        data_dir.as_path(),
        &pve_ctx,
    );
    let cm_rating = profile
        .bonuses
        .get("academy_crit_mitigation_rating")
        .copied()
        .expect("L30 Remote Campus must populate academy_crit_mitigation_rating");
    assert_eq!(cm_rating, 150_000.0);

    // Academy Training Drone counter-fire: Critical Training (+1000% crit chance, +5000% crit
    // damage, +5000% crit damage floor = 50.0).
    let mut attacker = simple_combatant("player", 0.0, 100_000.0, 0.0);
    attacker.weapons.clear();
    let mut drone = simple_combatant("academy_drone", 100.0, 1_000_000.0, 0.0);
    drone.crit_chance = 1.0 + 10.0;
    drone.crit_multiplier = 1.5 + 50.0;
    drone.crit_damage_floor = 50.0;
    drone.weapons[0].crit_chance = Some(11.0);
    drone.weapons[0].crit_multiplier = Some(51.5);

    let academy_seat = CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "profile_academy_crit_mitigation_rating".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::CombatBegin,
            boostable: false,
            effect: AbilityEffect::CritMitigationRating(cm_rating),
            condition: Some(AbilityCondition::And(vec![
                AbilityCondition::DefenderIsNpcHostile,
                AbilityCondition::DefenderHostileTagsAllPresent {
                    required_mask: HOSTILE_TAG_MASK_ACADEMY,
                },
            ])),
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    };

    // Conventional 80% CDR alone is blocked by the 50.0 crit_damage_floor (100 * 50.0 = 5,000 dmg).
    let conventional_cdr_seat = CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "conventional_cdr".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::CombatBegin,
            boostable: false,
            effect: AbilityEffect::HostileCritDamageReduction {
                reduction: 0.80,
                duration_rounds: 100,
                additive_percentage_points: false,
                stacks: false,
            },
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    };

    let mut acad_cfg = SimulationConfig {
        rounds: 1,
        seed: 42,
        defender_hostile_tag_mask: HOSTILE_TAG_MASK_ACADEMY,
        ..Default::default()
    };

    let baseline_res = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &drone,
        &acad_cfg,
        &CrewConfiguration::default(),
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Battleship,
        true,
        false,
        &CrewConfiguration::default(),
    );
    let baseline_taken = attacker.hull_health - baseline_res.attacker_hull_remaining;
    assert!(
        (baseline_taken - 5_150.0).abs() < 1e-6,
        "expected unmitigated 100 * 51.5 = 5150 damage, got {baseline_taken}"
    );

    let cdr_only_res = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &drone,
        &acad_cfg,
        &CrewConfiguration {
            seats: vec![conventional_cdr_seat],
        },
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Battleship,
        true,
        false,
        &CrewConfiguration::default(),
    );
    let cdr_only_taken = attacker.hull_health - cdr_only_res.attacker_hull_remaining;
    assert!(
        (cdr_only_taken - 5_000.0).abs() < 1e-6,
        "conventional CDR must clamp at 50.0 crit_damage_floor (5000 dmg), got {cdr_only_taken}"
    );

    // Remote Campus L30 (150k rating -> 150k / 200k = 75% reduction) applies AFTER the floor:
    // 5,150 * (1 - 0.75) = 1,287.5 damage.
    let acad_cm_res = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &drone,
        &acad_cfg,
        &CrewConfiguration {
            seats: vec![academy_seat.clone()],
        },
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Battleship,
        true,
        false,
        &CrewConfiguration::default(),
    );
    let acad_cm_taken = attacker.hull_health - acad_cm_res.attacker_hull_remaining;
    assert!(
        (acad_cm_taken - 1_287.5).abs() < 1e-6,
        "Remote Campus 150k Critical Mitigation must cut 5150 dmg by 75% -> 1287.5, got {acad_cm_taken}"
    );

    // Non-Academy hostile (tag mask 0): Remote Campus Critical Mitigation must stay inert.
    acad_cfg.defender_hostile_tag_mask = 0;
    let non_acad_res = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &drone,
        &acad_cfg,
        &CrewConfiguration {
            seats: vec![academy_seat],
        },
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Battleship,
        true,
        false,
        &CrewConfiguration::default(),
    );
    let non_acad_taken = attacker.hull_health - non_acad_res.attacker_hull_remaining;
    assert!(
        (non_acad_taken - 5_150.0).abs() < 1e-6,
        "Remote Campus Critical Mitigation must stay inert against non-Academy hostiles, got {non_acad_taken}"
    );
}

#[test]
fn interceptor_drone_apex_offense_resolves_apex_shred_and_increases_counter_damage() {
    let registry = DataRegistry::load().expect("DataRegistry::load");
    let catalog = hostile_ability_catalog_for_default_path().expect("hostile ability catalog");

    // L61 Interceptor Academy Training Drone (`355733745`) -> +50% Apex Shred (0.5).
    let l61 = registry
        .resolve_hostile("355733745")
        .expect("L61 interceptor drone");
    let l61_crew = hostile_abilities_to_defender_crew(&l61.ability, Some(catalog), l61.level);
    assert!(
        l61_crew.seats.iter().any(|s| matches!(
            s.ability.effect,
            AbilityEffect::ApexShredBonus(v) if (v - 0.5).abs() < 1e-6
        )),
        "L61 Interceptor Academy Training Drone must resolve ApexShredBonus(0.5)"
    );

    // L71+ Interceptor Academy Training Drone -> +100% Apex Shred (1.0).
    let index = registry.hostile_index().expect("hostile index");
    let l75_entry = index
        .hostiles
        .iter()
        .find(|h| {
            h.hostile_name == "Academy Training Drone"
                && h.ship_class == "interceptor"
                && h.level == 75
        })
        .expect("L75 interceptor drone in index");
    let l75 = registry
        .resolve_hostile(&l75_entry.id)
        .expect("L75 interceptor drone");
    let l75_crew = hostile_abilities_to_defender_crew(&l75.ability, Some(catalog), l75.level);
    assert!(
        l75_crew.seats.iter().any(|s| matches!(
            s.ability.effect,
            AbilityEffect::ApexShredBonus(v) if (v - 1.0).abs() < 1e-6
        )),
        "L75 Interceptor Academy Training Drone must resolve ApexShredBonus(1.0)"
    );

    // Verify `hostile_abilities_to_defender_crew` + `simulate_combat_with_defender_faction_and_defender_crew`
    // counter-fire damage increases when defender has Apex Shred = 0.5 vs barrier = 10,000.
    let mut player = simple_combatant("player", 0.0, 100_000.0, 0.0);
    player.weapons.clear();
    player.apex_barrier = 10_000.0;

    let drone_no_shred = simple_combatant("drone_0", 1_000.0, 100_000.0, 0.0);
    let mut drone_with_shred = drone_no_shred.clone();
    drone_with_shred.apex_shred = 0.5;

    let cfg = SimulationConfig {
        rounds: 1,
        seed: 1,
        ..Default::default()
    };
    let res_no_shred = simulate_combat_with_defender_faction_and_defender_crew(
        &player,
        &drone_no_shred,
        &cfg,
        &CrewConfiguration::default(),
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Interceptor,
        true,
        false,
        &CrewConfiguration::default(),
    );
    let res_with_shred = simulate_combat_with_defender_faction_and_defender_crew(
        &player,
        &drone_with_shred,
        &cfg,
        &CrewConfiguration::default(),
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Interceptor,
        true,
        false,
        &CrewConfiguration::default(),
    );
    let dmg_no_shred = player.hull_health - res_no_shred.attacker_hull_remaining;
    let dmg_with_shred = player.hull_health - res_with_shred.attacker_hull_remaining;
    assert!(
        dmg_with_shred > dmg_no_shred,
        "Apex Shred 0.5 must increase counter-fire damage through 10k Apex Barrier ({dmg_with_shred} vs {dmg_no_shred})"
    );
}

#[test]
fn survey_drone_critical_defense_halves_player_outbound_crit_damage_past_floor() {
    let registry = DataRegistry::load().expect("DataRegistry::load");
    let catalog = hostile_ability_catalog_for_default_path().expect("hostile ability catalog");

    // L61 Survey Academy Training Drone ⇔ (`2741147226`, ability `1896851005`) -> 50,000 Crit Mit.
    let survey = registry
        .resolve_hostile("2741147226")
        .expect("L61 survey drone");
    let def_crew = hostile_abilities_to_defender_crew(&survey.ability, Some(catalog), survey.level);
    assert!(
        def_crew.seats.iter().any(|s| matches!(
            s.ability.effect,
            AbilityEffect::CritMitigationRating(v) if (v - 50_000.0).abs() < 1e-6
        )),
        "Survey Academy Training Drone must resolve CritMitigationRating(50_000.0)"
    );

    let mut player = simple_combatant("player", 1_000.0, 100_000.0, 0.0);
    player.crit_chance = 1.0;
    player.crit_multiplier = 4.0;
    player.crit_damage_floor = 2.0;
    player.weapons[0].crit_chance = Some(1.0);
    player.weapons[0].crit_multiplier = Some(4.0);

    let mut target = simple_combatant("survey_drone", 0.0, 100_000.0, 0.0);
    target.weapons.clear();

    let cfg = SimulationConfig {
        rounds: 1,
        seed: 5,
        ..Default::default()
    };
    let res_without_cm = simulate_combat_with_defender_faction_and_defender_crew(
        &player,
        &target,
        &cfg,
        &CrewConfiguration::default(),
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Survey,
        true,
        false,
        &CrewConfiguration::default(),
    );
    let res_with_cm = simulate_combat_with_defender_faction_and_defender_crew(
        &player,
        &target,
        &cfg,
        &CrewConfiguration::default(),
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Survey,
        true,
        false,
        &def_crew,
    );
    assert!(
        (res_without_cm.total_damage - 4_000.0).abs() < 1e-6,
        "expected unmitigated 4000 outbound crit damage, got {}",
        res_without_cm.total_damage
    );
    // 50,000 CM rating -> 50% reduction applied AFTER crit_damage_floor (2.0): 4000 * 0.5 = 2000.
    assert!(
        (res_with_cm.total_damage - 2_000.0).abs() < 1e-6,
        "Survey 50k Critical Defense must halve 4000 crit damage to 2000, got {}",
        res_with_cm.total_damage
    );
}
