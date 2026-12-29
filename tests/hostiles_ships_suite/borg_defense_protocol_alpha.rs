//! Q-Continuum Borg **Defense Protocol α / β / γ** and **S.S. Revenant** (`Laid to Rest` +
//! `Collective's Bane`) integration tests.
//!
//! Covers all 46 Q-Continuum Borg armadas:
//! - Borg Type 03.0 (`3797564109`, loca 73050, 5 hostiles) & Borg Polygon 1.0 (`750815541`,
//!   loca 73054, 5 hostiles): Defense Protocol α (Cutting Beam lethal + weapon slot 2).
//! - Borg Type 03.1 (`733487420`, loca 73052, 9 hostiles) & Borg Polygon 1.1 (`208522102`,
//!   loca 73056, 9 hostiles): Defense Protocol α + β (+30,000 Apex Barrier).
//! - Borg Type 03.2 (`324656870`, loca 73053, 9 hostiles) & Borg Polygon 1.2 (`1130321352`,
//!   loca 73057, 9 hostiles): Defense Protocol α + β (+30,000 Apex Barrier) + γ (+400% Weapon Shots).
//!
//! And S.S. Revenant hull abilities:
//! - `Laid to Rest` (`974800413`, loca 73000): component-base weapon damage bonus scaling by ship
//!   level (`800,000` at L1 → `3,250,000` at L50 → `4,500,000` at L75), gated on `q_continuum`
//!   NPC hostiles.
//! - `Collective's Bane` (`2302150828`, loca 73002): `BorgCuttingBeamSuppression`, suppressing
//!   both Defense Protocol α's round-end lethal hook and its weapon slot 1 (2nd weapon) Cutting Beam.

use kobayashi::combat::hostile_tags::{
    hostile_tag_mask_for_slug, mask_from_native_faction, HOSTILE_TAG_MASK_Q_CONTINUUM,
};
use kobayashi::combat::{
    hostile_apex_barrier_bonus_from_defender_crew,
    simulate_combat_with_defender_faction_and_defender_crew, AbilityEffect, Combatant,
    CrewConfiguration, OpponentFactionTag, ShipType, SimulationConfig, TraceMode, WeaponStats,
    WeaponType,
};
use kobayashi::data::data_registry::DataRegistry;
use kobayashi::data::hostile::Q_CONTINUUM_FACTION_ID;
use kobayashi::data::hostile_ability_resolve::{
    hostile_abilities_to_defender_crew, hostile_ability_catalog_for_default_path,
};
use kobayashi::data::loader::{resolve_hostile, resolve_ship_with_tier_level};
use kobayashi::data::ship_ability_resolve::ship_abilities_to_crew_seat_contexts;

/// Borg Type 03.0 (level 44) and Borg Polygon 1.0 carriers, one per α-only ability id.
const Q_TRIALS_BORG: [(&str, &str); 2] =
    [("1098304183", "3797564109"), ("1366188504", "750815541")];

/// Representative carriers across all six Defense Protocol α / β / γ ability ids.
const ALL_SIX_DEFENSE_PROTOCOLS: [(&str, &str, bool, bool); 6] = [
    ("709781707", "3797564109", false, false), // Borg Type 03.0 L42 (α)
    ("1366188504", "750815541", false, false), // Borg Polygon 1.0 L42 (α)
    ("125194787", "733487420", true, false),   // Borg Type 03.1 L44 (α + β)
    ("349605756", "208522102", true, false),   // Borg Polygon 1.1 L44 (α + β)
    ("970413135", "324656870", true, true),    // Borg Type 03.2 L54 (α + β + γ)
    ("1063917329", "1130321352", true, true),  // Borg Polygon 1.2 L66 (α + β + γ)
];

fn combatant(id: &str, hull: f64, attack: f64) -> Combatant {
    Combatant {
        id: id.into(),
        attack: 0.0,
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
        shield_health: 0.0,
        shield_mitigation: 0.0,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![WeaponStats {
            attack,
            shots: Some(1),
            ..Default::default()
        }],
        hostile_mitigation_params: None,
    }
}

fn pve_config(rounds: u32, seed: u64) -> SimulationConfig {
    SimulationConfig {
        rounds,
        seed,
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
    }
}

fn run(
    attacker: &Combatant,
    defender: &Combatant,
    cfg: &SimulationConfig,
    defender_crew: &CrewConfiguration,
) -> kobayashi::combat::SimulationResult {
    simulate_combat_with_defender_faction_and_defender_crew(
        attacker,
        defender,
        cfg,
        &CrewConfiguration { seats: vec![] },
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Explorer,
        true,
        false,
        defender_crew,
    )
}

fn defender_crew_for(hostile_id: &str) -> CrewConfiguration {
    let rec = resolve_hostile(hostile_id).expect("defense protocol carrier");
    hostile_abilities_to_defender_crew(
        &rec.ability,
        hostile_ability_catalog_for_default_path(),
        rec.level,
    )
}

#[test]
fn defense_protocol_alpha_resolves_an_every_round_lethal_seat() {
    for (hostile_id, ability_id, expect_beta, expect_gamma) in ALL_SIX_DEFENSE_PROTOCOLS {
        let crew = defender_crew_for(hostile_id);
        assert!(
            crew.seats.iter().any(|s| matches!(
                s.ability.effect,
                AbilityEffect::HostileLethalEndOfRound {
                    round_interval: 1,
                    prevent_when_cutting_beam_suppressed: true,
                    ..
                }
            )),
            "{hostile_id} (ability {ability_id}): expected an interval-1 suppressible lethal seat"
        );
        let has_beta = crew.seats.iter().any(|s| {
            matches!(
                s.ability.effect,
                AbilityEffect::ApexBarrierBonus(v) if (v - 30_000.0).abs() < 1e-6
            )
        });
        assert_eq!(
            has_beta, expect_beta,
            "{hostile_id} (ability {ability_id}): Defense Protocol β (+30k Apex Barrier) mismatch"
        );
        let has_gamma = crew.seats.iter().any(|s| {
            matches!(
                s.ability.effect,
                AbilityEffect::ShotsBonus {
                    chance,
                    bonus_pct,
                    duration_rounds: 100,
                } if (chance - 1.0).abs() < 1e-9 && (bonus_pct - 4.0).abs() < 1e-9
            )
        });
        assert_eq!(
            has_gamma, expect_gamma,
            "{hostile_id} (ability {ability_id}): Defense Protocol γ (+400% Weapon Shots) mismatch"
        );
    }
}

#[test]
fn defense_protocol_alpha_kills_an_attacker_that_cannot_win_in_one_round() {
    for (hostile_id, _) in Q_TRIALS_BORG {
        let crew = defender_crew_for(hostile_id);
        // The real hostile's HHP is in the trillions; nothing survives round 1 against it.
        let attacker = combatant("att", 1_000_000.0, 1_000.0);
        let defender = combatant(hostile_id, 50_000_000.0, 0.0);
        let result = run(&attacker, &defender, &pve_config(12, 5), &crew);
        assert!(
            !result.attacker_won,
            "{hostile_id}: the Cutting Beam must end the fight as a loss"
        );
        assert_eq!(
            result.rounds_simulated, 1,
            "{hostile_id}: an every-round beam fires at the end of round 1"
        );
        assert_eq!(result.attacker_hull_remaining, 0.0);
    }
}

#[test]
fn defense_protocol_alpha_does_not_deny_a_round_one_kill() {
    // The gate this modeling depends on: destroy the hostile inside round 1 and the beam that was
    // scheduled for the end of that same round does not fire.
    for (hostile_id, _) in Q_TRIALS_BORG {
        let crew = defender_crew_for(hostile_id);
        let attacker = combatant("att", 1_000_000.0, 100_000_000.0);
        let defender = combatant(hostile_id, 10_000_000.0, 0.0);
        let result = run(&attacker, &defender, &pve_config(12, 5), &crew);
        assert!(
            result.attacker_won,
            "{hostile_id}: a hostile destroyed in round 1 cannot fire its round-1 beam"
        );
        assert_eq!(result.rounds_simulated, 1);
        assert!(result.attacker_hull_remaining > 0.0);
    }
}

#[test]
fn all_97_q_continuum_hostiles_carry_q_continuum_tag_and_46_borg_armadas_carry_protocols() {
    assert_eq!(
        hostile_tag_mask_for_slug("q_continuum"),
        Some(HOSTILE_TAG_MASK_Q_CONTINUUM)
    );
    assert_eq!(
        mask_from_native_faction(Q_CONTINUUM_FACTION_ID),
        HOSTILE_TAG_MASK_Q_CONTINUUM
    );

    let registry = DataRegistry::load().expect("DataRegistry::load");
    let catalog = hostile_ability_catalog_for_default_path().expect("hostile ability catalog");
    let index = registry.hostile_index().expect("hostile index");

    let mut qc_count = 0usize;
    let mut alpha_count = 0usize;
    let mut beta_count = 0usize;
    let mut gamma_count = 0usize;

    for entry in &index.hostiles {
        let rec = registry.resolve_hostile(&entry.id).expect("hostile record");
        let is_qc = rec
            .faction
            .as_ref()
            .is_some_and(|f| f.id == Q_CONTINUUM_FACTION_ID);
        if is_qc {
            qc_count += 1;
            assert_ne!(
                rec.hostile_tag_mask() & HOSTILE_TAG_MASK_Q_CONTINUUM,
                0,
                "Q-Continuum hostile {} ({}) must carry HOSTILE_TAG_MASK_Q_CONTINUUM",
                rec.id,
                rec.hostile_name
            );
            assert!(
                rec.effective_hostile_tags()
                    .iter()
                    .any(|t| t == "q_continuum"),
                "Q-Continuum hostile {} must emit q_continuum in effective_hostile_tags",
                rec.id
            );

            if rec.hostile_name.starts_with("Borg Type 03")
                || rec.hostile_name.starts_with("Borg Polygon")
            {
                let crew =
                    hostile_abilities_to_defender_crew(&rec.ability, Some(catalog), rec.level);
                if crew.seats.iter().any(|s| {
                    matches!(
                        s.ability.effect,
                        AbilityEffect::HostileLethalEndOfRound {
                            round_interval: 1,
                            prevent_when_cutting_beam_suppressed: true,
                            ..
                        }
                    )
                }) {
                    alpha_count += 1;
                }
                if crew.seats.iter().any(|s| {
                    matches!(
                        s.ability.effect,
                        AbilityEffect::ApexBarrierBonus(v) if (v - 30_000.0).abs() < 1e-6
                    )
                }) {
                    beta_count += 1;
                }
                if crew.seats.iter().any(|s| {
                    matches!(
                        s.ability.effect,
                        AbilityEffect::ShotsBonus {
                            bonus_pct,
                            duration_rounds: 100,
                            ..
                        } if (bonus_pct - 4.0).abs() < 1e-9
                    )
                }) {
                    gamma_count += 1;
                }
            }
        } else {
            assert_eq!(
                rec.hostile_tag_mask() & HOSTILE_TAG_MASK_Q_CONTINUUM,
                0,
                "Non-Q-Continuum hostile {} ({}) must not carry q_continuum tag",
                rec.id,
                rec.hostile_name
            );
        }
    }

    assert_eq!(qc_count, 97, "expected 97 Q-Continuum hostiles");
    assert_eq!(
        alpha_count, 46,
        "all 46 Borg Type 03 + Polygon armadas have Defense Protocol α"
    );
    assert_eq!(
        beta_count, 36,
        "all 36 Type 03.1/03.2 + Polygon 1.1/1.2 have Defense Protocol β"
    );
    assert_eq!(
        gamma_count, 18,
        "all 18 Type 03.2 + Polygon 1.2 have Defense Protocol γ"
    );
}

#[test]
fn ss_revenant_abilities_scale_by_level_suppress_cutting_beam_and_stay_gated_to_q_continuum() {
    let rev_l1 =
        resolve_ship_with_tier_level("ss_revenant", Some(1), Some(1)).expect("ss_revenant T1 L1");
    let rev_l50 = resolve_ship_with_tier_level("ss_revenant", Some(10), Some(50))
        .expect("ss_revenant T10 L50");
    let rev_l75 = resolve_ship_with_tier_level("ss_revenant", Some(15), Some(75))
        .expect("ss_revenant T15 L75");

    for (label, ship, expected_dmg) in [
        ("L1", &rev_l1, 800_000.0),
        ("L50", &rev_l50, 3_250_000.0),
        ("L75", &rev_l75, 4_500_000.0),
    ] {
        let seats = ship_abilities_to_crew_seat_contexts(
            ship.abilities.as_deref().expect("ss_revenant abilities"),
        );
        assert!(
            seats.iter().any(|s| matches!(
                s.ability.effect,
                AbilityEffect::ComponentBaseWeaponDamageBonus(v) if (v - expected_dmg).abs() < 1e-3
            )),
            "SS Revenant {label}: expected Laid to Rest ComponentBaseWeaponDamageBonus({expected_dmg}), seats={seats:?}"
        );
        assert!(
            seats
                .iter()
                .any(|s| matches!(s.ability.effect, AbilityEffect::BorgCuttingBeamSuppression)),
            "SS Revenant {label}: expected Collective's Bane BorgCuttingBeamSuppression"
        );
    }

    let rev_crew = CrewConfiguration {
        seats: ship_abilities_to_crew_seat_contexts(
            rev_l50.abilities.as_deref().expect("ss_revenant abilities"),
        ),
    };
    let borg_030 = resolve_hostile("709781707").expect("Borg Type 03.0 L42");
    let borg_crew = defender_crew_for("709781707");

    // 1. Collective's Bane suppresses both the interval-1 lethal hook AND weapon slot 1 (Cutting Beam)
    //    while weapon slot 0 still fires normally.
    let mut attacker = combatant("ss_revenant", 10_000_000.0, 100.0);
    attacker.weapons = vec![WeaponStats {
        attack: 100.0,
        component_base_attack: Some(1.0),
        shots: Some(1),
        crit_chance: Some(0.0),
        crit_multiplier: Some(1.0),
        weapon_type: WeaponType::Kinetic,
        ..Default::default()
    }];
    let mut defender = combatant("709781707", 1_000_000_000_000.0, 0.0);
    defender.weapons = vec![
        WeaponStats {
            attack: 50_000.0,
            shots: Some(2),
            crit_chance: Some(0.0),
            crit_multiplier: Some(1.0),
            weapon_type: WeaponType::Energy,
            ..Default::default()
        },
        WeaponStats {
            attack: 2_000_000.0,
            shots: Some(4),
            crit_chance: Some(0.0),
            crit_multiplier: Some(1.0),
            weapon_type: WeaponType::Kinetic,
            ..Default::default()
        },
    ];
    let mut qc_cfg = pve_config(3, 7);
    qc_cfg.defender_hostile_tag_mask = borg_030.hostile_tag_mask();
    qc_cfg.defender_hull_faction_id = Q_CONTINUUM_FACTION_ID;

    let rev_res = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &qc_cfg,
        &rev_crew,
        OpponentFactionTag::Unknown,
        ShipType::Armada,
        ShipType::Interceptor,
        true,
        false,
        &borg_crew,
    );
    assert_eq!(
        rev_res.rounds_simulated, 3,
        "Collective's Bane must let S.S. Revenant survive past round 1"
    );
    // Slot 0 deals 2 × 50,000 = 100,000/round × 3 rounds = 300,000; slot 1 (2M × 4 = 8M/round) is skipped.
    let taken = attacker.hull_health - rev_res.attacker_hull_remaining;
    assert!(
        (taken - 300_000.0).abs() < 1.0,
        "Cutting Beam weapon slot 1 must be disabled while slot 0 still deals 300,000 (got {taken})"
    );
    // Outbound damage includes Laid to Rest (+3,250,000 × 1.0 component base = 3,250,100/round × 3).
    assert!(
        (rev_res.total_damage - 3.0 * 3_250_100.0).abs() < 10.0,
        "Laid to Rest must add component_base * 3,250,000 per shot (got {})",
        rev_res.total_damage
    );

    // 2. Counterexample: against a non-Q-Continuum hostile (Species 8472 Energy Focused Beam,
    //    no q_continuum tag and non-Cutting-Beam lethal), neither Laid to Rest nor Collective's Bane activates.
    let non_qc_cfg = pve_config(10, 7);
    let species_8472_crew = defender_crew_for("1892438128");
    let non_qc_res = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &combatant("1892438128", 1_000_000_000.0, 0.0),
        &non_qc_cfg,
        &rev_crew,
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Interceptor,
        true,
        false,
        &species_8472_crew,
    );
    assert!(
        !non_qc_res.attacker_won && non_qc_res.rounds_simulated == 8,
        "Collective's Bane must not suppress non-Cutting-Beam lethals (Species 8472 R8 beam)"
    );
    assert!(
        (non_qc_res.total_damage - 800.0).abs() < 1.0,
        "Laid to Rest must stay inert outside Q-Continuum hostiles (got {})",
        non_qc_res.total_damage
    );
}

#[test]
fn defense_protocol_beta_and_gamma_apply_apex_barrier_and_combat_begin_shots_bonus() {
    let rev_l50 = resolve_ship_with_tier_level("ss_revenant", Some(10), Some(50))
        .expect("ss_revenant T10 L50");
    let rev_crew = CrewConfiguration {
        seats: ship_abilities_to_crew_seat_contexts(
            rev_l50.abilities.as_deref().expect("ss_revenant abilities"),
        ),
    };

    // Synthetic Borg Type 03.2 defender: Defense Protocol α + β (+30k Apex Barrier) + γ (+400% Shots).
    let rec_032 = resolve_hostile("970413135").expect("Borg Type 03.2 L54");
    let crew_032 = defender_crew_for("970413135");
    // Same defender with only α (Borg Type 03.0) as baseline.
    let crew_030 = defender_crew_for("709781707");

    let mut attacker = combatant("ss_revenant", 100_000_000.0, 100.0);
    attacker.weapons = vec![WeaponStats {
        attack: 100.0,
        component_base_attack: Some(1.0),
        shots: Some(1),
        crit_chance: Some(0.0),
        crit_multiplier: Some(1.0),
        weapon_type: WeaponType::Kinetic,
        ..Default::default()
    }];
    let mut defender = combatant("970413135", 1_000_000_000_000.0, 0.0);
    defender.weapons = vec![
        WeaponStats {
            attack: 10_000.0,
            shots: Some(2),
            crit_chance: Some(0.0),
            crit_multiplier: Some(1.0),
            weapon_type: WeaponType::Energy,
            ..Default::default()
        },
        WeaponStats {
            attack: 2_000_000.0,
            shots: Some(4),
            crit_chance: Some(0.0),
            crit_multiplier: Some(1.0),
            weapon_type: WeaponType::Kinetic,
            ..Default::default()
        },
    ];
    let mut cfg = pve_config(3, 19);
    cfg.defender_hostile_tag_mask = rec_032.hostile_tag_mask();
    cfg.defender_hull_faction_id = Q_CONTINUUM_FACTION_ID;

    let beta_apex_barrier = hostile_apex_barrier_bonus_from_defender_crew(&crew_032);
    assert!(
        (beta_apex_barrier - 30_000.0).abs() < 1e-6,
        "Defense Protocol β must resolve +30,000 Apex Barrier (got {beta_apex_barrier})"
    );
    let mut defender_032 = defender.clone();
    defender_032.apex_barrier += beta_apex_barrier;

    let res_alpha = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg,
        &rev_crew,
        OpponentFactionTag::Unknown,
        ShipType::Armada,
        ShipType::Interceptor,
        true,
        false,
        &crew_030,
    );
    let res_gamma = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender_032,
        &cfg,
        &rev_crew,
        OpponentFactionTag::Unknown,
        ShipType::Armada,
        ShipType::Interceptor,
        true,
        false,
        &crew_032,
    );

    // β (+30,000 Apex Barrier, 0 shred) scales outbound damage by 10,000 / 40,000 = 0.25×.
    let dmg_ratio = res_gamma.total_damage / res_alpha.total_damage;
    assert!(
        (dmg_ratio - 0.25).abs() < 1e-6,
        "Defense Protocol β (+30k Apex Barrier) must scale outbound damage to 0.25× (got {dmg_ratio})"
    );

    // γ (+400% Weapon Shots) scales slot-0 counter shots from 2 → 10 per round (5× damage over 3 rounds).
    let taken_alpha = attacker.hull_health - res_alpha.attacker_hull_remaining;
    let taken_gamma = attacker.hull_health - res_gamma.attacker_hull_remaining;
    assert!(
        (taken_alpha - 60_000.0).abs() < 1.0,
        "α baseline slot-0 counter damage over 3 rounds should be 60,000 (got {taken_alpha})"
    );
    assert!(
        (taken_gamma - 300_000.0).abs() < 1.0,
        "γ (+400% shots) slot-0 counter damage over 3 rounds should be 300,000 (5×, got {taken_gamma})"
    );
}

#[test]
fn ss_revenant_t10_l50_defeats_real_borg_type_03_0_l42_without_officers_and_matches_traced_parity()
{
    let ship = resolve_ship_with_tier_level("ss_revenant", Some(10), Some(50))
        .expect("ss_revenant T10 L50");
    let hostile = resolve_hostile("709781707").expect("Borg Type 03.0 L42");
    let attacker = Combatant {
        id: ship.id.clone(),
        attack: ship.attack,
        hull_health: ship.hull_health,
        shield_health: ship.shield_health,
        shield_mitigation: ship.shield_mitigation.unwrap_or(0.8),
        armor: ship.armor,
        shield_deflection: ship.shield_deflection,
        dodge: ship.dodge,
        crit_chance: ship.crit_chance,
        crit_multiplier: ship.crit_damage,
        weapons: ship.to_weapons(),
        ..Default::default()
    };
    let defender = Combatant {
        id: hostile.id.clone(),
        attack: hostile.dpr,
        hull_health: hostile.hull_health,
        shield_health: hostile.shield_health,
        shield_mitigation: hostile.shield_mitigation.unwrap_or(0.8),
        armor: hostile.armor,
        shield_deflection: hostile.shield_deflection,
        dodge: hostile.dodge,
        crit_chance: hostile.crit_chance,
        crit_multiplier: hostile.crit_damage,
        weapons: hostile
            .weapons_for_counter_attack(ShipType::Interceptor, ship.to_defender_stats()),
        ..Default::default()
    };
    let rev_crew = CrewConfiguration {
        seats: ship_abilities_to_crew_seat_contexts(
            ship.abilities.as_deref().expect("ss_revenant abilities"),
        ),
    };
    let borg_crew = defender_crew_for("709781707");

    let mut cfg = pve_config(100, 42);
    cfg.defender_hostile_tag_mask = hostile.hostile_tag_mask();
    cfg.defender_hull_faction_id = Q_CONTINUUM_FACTION_ID;
    cfg.engagement_enemy_types = hostile.engagement_enemy_types_for_combat();
    cfg.defender_level = Some(hostile.level);

    let plain = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg,
        &rev_crew,
        OpponentFactionTag::Unknown,
        hostile.ship_type_for_combat(),
        ShipType::Interceptor,
        true,
        false,
        &borg_crew,
    );
    let mut traced_cfg = cfg.clone();
    traced_cfg.trace_mode = TraceMode::Events;
    let traced = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &traced_cfg,
        &rev_crew,
        OpponentFactionTag::Unknown,
        hostile.ship_type_for_combat(),
        ShipType::Interceptor,
        true,
        false,
        &borg_crew,
    );

    assert!(
        plain.attacker_won,
        "S.S. Revenant T10 L50 (no officers) must defeat Borg Type 03.0 L42 (rounds={}, def_hull={})",
        plain.rounds_simulated,
        plain.defender_hull_remaining
    );
    assert_eq!(plain.attacker_won, traced.attacker_won);
    assert_eq!(plain.rounds_simulated, traced.rounds_simulated);
    assert_eq!(plain.total_damage, traced.total_damage);
    assert_eq!(
        plain.attacker_hull_remaining,
        traced.attacker_hull_remaining
    );
    assert_eq!(
        plain.defender_hull_remaining,
        traced.defender_hull_remaining
    );
}

#[test]
fn revenant_mark_ii_flat_shots_stack_with_dajash_tolra_and_toli_reduces_mitigation() {
    use kobayashi::combat::{
        Ability, AbilityClass, AttackerStats, CrewSeat, CrewSeatContext, DefenderStats,
        HostileMitigationParams, TimingWindow, NO_EXPLICIT_CONTRIBUTION_BATCH,
    };

    // S.S. Revenant weapon shot counts: 4, 2, 2, 4.
    let mut attacker = combatant("ss_revenant", 10_000_000.0, 0.0);
    attacker.weapons = [4u32, 2, 2, 4]
        .into_iter()
        .map(|shots| WeaponStats {
            attack: 1_000.0,
            shots: Some(shots),
            crit_chance: Some(0.0),
            crit_multiplier: Some(1.0),
            weapon_type: WeaponType::Kinetic,
            ..Default::default()
        })
        .collect();

    let mut defender = combatant("212998357", 1_000_000_000.0, 0.0);
    defender.armor = 6_000_000.0;
    defender.shield_deflection = 6_000_000.0;
    defender.dodge = 6_000_000.0;
    defender.hostile_mitigation_params = Some(HostileMitigationParams {
        round_native_defense_stats: false,
        defender_stats: DefenderStats {
            armor: 6_000_000.0,
            shield_deflection: 6_000_000.0,
            dodge: 6_000_000.0,
        },
        weapon_pierce_defender_stats: None,
        base_attacker_stats: AttackerStats {
            armor_piercing: 2_000_000.0,
            shield_piercing: 200_000.0,
            accuracy: 300_000.0,
        },
        profile_piercing_fractions: None,
        base_attacker_weapon_stats: Vec::new(),
        ship_type: ShipType::Armada,
        mystery_mitigation_factor: 0.0,
        floor: 0.16,
        ceiling: 0.72,
    });

    let seat = |timing: TimingWindow, effect: AbilityEffect| CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            name: "test".into(),
            class: AbilityClass::ShipAbility,
            timing,
            boostable: false,
            effect,
            condition: None,
            weapon_scope: Default::default(),
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    };

    let count_shots_r1 = |crew: &CrewConfiguration| -> [usize; 4] {
        let mut cfg = pve_config(1, 7);
        cfg.trace_mode = TraceMode::Events;
        let res = simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &defender,
            &cfg,
            crew,
            OpponentFactionTag::Unknown,
            ShipType::Armada,
            ShipType::Interceptor,
            true,
            false,
            &CrewConfiguration::default(),
        );
        let mut counts = [0usize; 4];
        for ev in &res.events {
            if ev.round_index == 1 && ev.event_type == "attack_roll" && ev.phase == "attack" {
                if let Some(w) = ev.weapon_index {
                    counts[w as usize] += 1;
                }
            }
        }
        counts
    };

    // Mark II alone (+10 flat shots): 4/2/2/4 -> 14/12/12/14.
    let mk2_only = CrewConfiguration {
        seats: vec![seat(
            TimingWindow::CombatBegin,
            AbilityEffect::FlatShotsBonus(10.0),
        )],
    };
    assert_eq!(count_shots_r1(&mk2_only), [14, 12, 12, 14]);

    // Mark II (+10 flat) + Dajash Tolra (+100% base shots): round(base * 2 + 10) -> 18/14/14/18.
    let mk2_plus_dajash = CrewConfiguration {
        seats: vec![
            seat(
                TimingWindow::CombatBegin,
                AbilityEffect::FlatShotsBonus(10.0),
            ),
            seat(
                TimingWindow::CombatBegin,
                AbilityEffect::ShotsBonus {
                    chance: 1.0,
                    bonus_pct: 1.0,
                    duration_rounds: 100,
                },
            ),
        ],
    };
    assert_eq!(count_shots_r1(&mk2_plus_dajash), [18, 14, 14, 18]);

    // Cumulative RoundStart HostileAllDefensesFlatSub (Toli) strictly lowers outbound mitigation each round.
    let toli_crew = CrewConfiguration {
        seats: vec![seat(
            TimingWindow::RoundStart,
            AbilityEffect::HostileAllDefensesFlatSub {
                amount: 500_000.0,
                cumulative: true,
            },
        )],
    };
    let mut cfg3 = pve_config(3, 7);
    cfg3.trace_mode = TraceMode::Events;
    let res3 = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg3,
        &toli_crew,
        OpponentFactionTag::Unknown,
        ShipType::Armada,
        ShipType::Interceptor,
        true,
        false,
        &CrewConfiguration::default(),
    );
    let mit_for_round = |r: u32| -> f64 {
        res3.events
            .iter()
            .find(|ev| {
                ev.round_index == r
                    && ev.event_type == "mitigation_calc"
                    && ev.phase == "defense"
                    && ev.weapon_index == Some(0)
            })
            .and_then(|ev| ev.values.get("mitigation"))
            .and_then(|v| v.as_f64())
            .expect("round mitigation")
    };
    let (m1, m2, m3) = (mit_for_round(1), mit_for_round(2), mit_for_round(3));
    assert!(
        m1 > m2 && m2 > m3,
        "cumulative HostileAllDefensesFlatSub must decrease outbound mitigation each round: R1={m1}, R2={m2}, R3={m3}"
    );
}
