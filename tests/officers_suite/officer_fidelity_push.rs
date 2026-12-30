use std::collections::HashMap;

use kobayashi::combat::{
    simulate_combat, simulate_combat_with_defender_faction_and_defender_crew, Ability,
    AbilityClass, AbilityCondition, AbilityEffect, AttackerStats, Combatant, CrewConfiguration,
    CrewSeat, CrewSeatContext, DefenderStats, HostileMitigationParams, OpponentFactionTag,
    ShipType, SimulationConfig, TimingWindow, TraceMode, WeaponStats,
    NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use kobayashi::lcars::{
    build_officer_model_file_default, index_lcars_officers_by_id, resolve_crew_to_buff_set,
    ResolveOptions,
};

fn raw_defense_ship(id: &str) -> Combatant {
    Combatant {
        id: id.into(),
        hull_health: 50_000.0,
        weapons: vec![WeaponStats {
            attack: 100.0,
            shots: Some(1),
            ..Default::default()
        }],
        hostile_mitigation_params: Some(HostileMitigationParams {
            round_native_defense_stats: false,
            defender_stats: DefenderStats {
                armor: 1_000.0,
                shield_deflection: 1_000.0,
                dodge: 1_000.0,
            },
            weapon_pierce_defender_stats: None,
            base_attacker_stats: AttackerStats {
                armor_piercing: 1_000.0,
                shield_piercing: 1_000.0,
                accuracy: 1_000.0,
            },
            profile_piercing_fractions: None,
            base_attacker_weapon_stats: Vec::new(),
            ship_type: ShipType::Battleship,
            mystery_mitigation_factor: 0.0,
            floor: 0.16,
            ceiling: 0.72,
        }),
        ..Default::default()
    }
}

fn counter_effective_armor_by_round(res: &kobayashi::combat::SimulationResult) -> Vec<f64> {
    res.events
        .iter()
        .filter(|e| e.event_type == "mitigation_calc" && e.phase == "counter")
        .map(|e| e.values["effective_armor"].as_f64().unwrap())
        .collect()
}

fn outbound_mitigation_by_round(res: &kobayashi::combat::SimulationResult) -> Vec<f64> {
    res.events
        .iter()
        .filter(|e| e.event_type == "mitigation_calc" && e.phase == "defense")
        .map(|e| e.values["mitigation"].as_f64().unwrap())
        .collect()
}

fn crit_chances(res: &kobayashi::combat::SimulationResult, phase: &str) -> Vec<f64> {
    res.events
        .iter()
        .filter(|e| e.event_type == "crit_resolution" && e.phase == phase)
        .map(|e| e.values["effective_crit_chance"].as_f64().unwrap())
        .collect()
}

#[test]
fn self_all_defenses_officers_scale_raw_mitigation_stats_and_respect_gates() {
    let officers = index_lcars_officers_by_id(build_officer_model_file_default().unwrap().officers);
    let attacker = raw_defense_ship("player");
    let defender = Combatant {
        id: "hostile".into(),
        hull_health: 50_000.0,
        weapons: vec![WeaponStats {
            attack: 100.0,
            shots: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let empty = CrewConfiguration::default();

    // Brad Boimler BD R5 (+1.30): effective armor = 1000 * (1 + 1.30) = 2300.
    let boimler = resolve_crew_to_buff_set(
        "",
        &[],
        &["brad-boimler-ee5262".into()],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    let cfg = SimulationConfig {
        rounds: 2,
        seed: 1,
        defender_level: Some(40),
        trace_mode: TraceMode::Events,
        ..Default::default()
    };
    let res_boimler = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg,
        &boimler,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        true,
        false,
        &empty,
    );
    assert_eq!(
        counter_effective_armor_by_round(&res_boimler),
        vec![2300.0, 2300.0]
    );

    // Sam Rutherford bridge R5 (+0.50) boosted by Pike T1 (+40% bridge -> +0.70 => 1700 armor).
    let pike_rutherford = resolve_crew_to_buff_set(
        "pike-1e7d0d",
        &["sam-rutherford-927c93".into()],
        &[],
        &officers,
        &ResolveOptions {
            officer_tiers: Some(
                [
                    ("pike-1e7d0d".to_string(), 1),
                    ("sam-rutherford-927c93".to_string(), 5),
                ]
                .into(),
            ),
            ..Default::default()
        },
    )
    .crew;
    let res_rutherford = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg,
        &pike_rutherford,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        true,
        false,
        &empty,
    );
    assert_eq!(
        counter_effective_armor_by_round(&res_rutherford),
        vec![1700.0, 1700.0]
    );

    // Chen captain (+0.20 vs Hostile <= L51): active at L51 (1200), inactive at L52 (1000).
    let chen = resolve_crew_to_buff_set(
        "chen-cdb1ca",
        &[],
        &[],
        &officers,
        &ResolveOptions::default(),
    )
    .crew;
    let res_chen_51 = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &SimulationConfig {
            defender_level: Some(51),
            ..cfg.clone()
        },
        &chen,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        true,
        false,
        &empty,
    );
    let res_chen_52 = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &SimulationConfig {
            defender_level: Some(52),
            ..cfg.clone()
        },
        &chen,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        true,
        false,
        &empty,
    );
    assert_eq!(
        counter_effective_armor_by_round(&res_chen_51),
        vec![1200.0, 1200.0]
    );
    assert_eq!(
        counter_effective_armor_by_round(&res_chen_52),
        vec![1000.0, 1000.0]
    );

    // Kumak bridge R5 (+1.00 at RoundStart while enemy Burning, num_rounds=1): re-arms on both
    // rounds while Burning holds (2000, 2000 — not clipped to round 1!).
    let mut kumak = resolve_crew_to_buff_set(
        "",
        &["kumak-c5b0db".into()],
        &[],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    kumak.seats.push(CrewSeatContext {
        seat: CrewSeat::Captain,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "Guaranteed Burn".into(),
            class: AbilityClass::CaptainManeuver,
            timing: TimingWindow::RoundStart,
            boostable: false,
            effect: AbilityEffect::Burning {
                chance: 1.0,
                duration_rounds: 3,
            },
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    });
    let res_kumak = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg,
        &kumak,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        true,
        false,
        &empty,
    );
    assert_eq!(
        counter_effective_armor_by_round(&res_kumak),
        vec![2000.0, 2000.0]
    );

    // Hendorff captain (+0.20 at RoundStart when hull < 50% of fight-start hull):
    // Heavy hostile hits drop player below 50% in R1 -> inactive in R1 (1000), active in R2 (1200).
    let hendorff = resolve_crew_to_buff_set(
        "hendorff-549c65",
        &[],
        &[],
        &officers,
        &ResolveOptions::default(),
    )
    .crew;
    let heavy_defender = Combatant {
        id: "heavy".into(),
        hull_health: 50_000.0,
        weapons: vec![WeaponStats {
            attack: 60_000.0,
            shots: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let res_hendorff = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &heavy_defender,
        &cfg,
        &hendorff,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        true,
        false,
        &empty,
    );
    assert_eq!(
        counter_effective_armor_by_round(&res_hendorff),
        vec![1000.0, 1200.0]
    );

    // Gossa BD R5 (+3.00 cumulative per round vs Assimilated Player): R1=4000, R2=7000, R3=10000.
    let gossa = resolve_crew_to_buff_set(
        "",
        &[],
        &["gossa-dafefb".into()],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    // Assimilate targets the opposing (player) ship, so the attacker side applies it to the
    // PvP defender; that opens the defender-assimilated gate.
    let assim_seat = CrewSeatContext {
        seat: CrewSeat::Bridge,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "Assimilate".into(),
            class: AbilityClass::BridgeAbility,
            timing: TimingWindow::RoundStart,
            boostable: false,
            effect: AbilityEffect::Assimilated {
                chance: 1.0,
                duration_rounds: 5,
            },
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    };
    let mut gossa_crew = gossa.clone();
    gossa_crew.seats.push(assim_seat);
    let res_gossa = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &SimulationConfig { rounds: 3, ..cfg },
        &gossa_crew,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        false,
        true,
        &empty,
    );
    assert_eq!(
        counter_effective_armor_by_round(&res_gossa),
        vec![4000.0, 7000.0, 10000.0]
    );
}

#[test]
fn badgey_all_defenses_reduction_and_self_all_piercing_scale_outbound_mitigation() {
    let officers = index_lcars_officers_by_id(build_officer_model_file_default().unwrap().officers);
    let attacker = Combatant {
        id: "player".into(),
        hull_health: 50_000.0,
        weapons: vec![WeaponStats {
            attack: 1_000.0,
            shots: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    // Defender with hostile_mitigation_params so outbound mitigation is computed dynamically.
    let defender = Combatant {
        id: "hostile".into(),
        hull_health: 50_000.0,
        weapons: vec![WeaponStats {
            attack: 10.0,
            shots: Some(1),
            ..Default::default()
        }],
        hostile_mitigation_params: Some(HostileMitigationParams {
            round_native_defense_stats: false,
            defender_stats: DefenderStats {
                armor: 2_000.0,
                shield_deflection: 2_000.0,
                dodge: 2_000.0,
            },
            weapon_pierce_defender_stats: None,
            base_attacker_stats: AttackerStats {
                armor_piercing: 1_000.0,
                shield_piercing: 1_000.0,
                accuracy: 1_000.0,
            },
            profile_piercing_fractions: None,
            base_attacker_weapon_stats: Vec::new(),
            ship_type: ShipType::Battleship,
            mystery_mitigation_factor: 0.0,
            floor: 0.16,
            ceiling: 0.72,
        }),
        ..Default::default()
    };
    let empty = CrewConfiguration::default();
    let cfg = SimulationConfig {
        rounds: 1,
        seed: 1,
        trace_mode: TraceMode::Events,
        ..Default::default()
    };
    let base_res = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg,
        &empty,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        true,
        false,
        &empty,
    );
    let base_mit = outbound_mitigation_by_round(&base_res)[0];

    // Badgey bridge R5 (-20% enemy raw defenses) lowers hostile mitigation vs non-Armada.
    let badgey_bridge = resolve_crew_to_buff_set(
        "",
        &["badgey-13df33".into()],
        &[],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    let res_badgey = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg,
        &badgey_bridge,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        true,
        false,
        &empty,
    );
    let badgey_mit = outbound_mitigation_by_round(&res_badgey)[0];
    assert!(
        badgey_mit < base_mit - 0.01,
        "Badgey bridge should lower defender mitigation: badgey={badgey_mit}, base={base_mit}"
    );
    // Inactive vs Armada (TargetNotArmada).
    let res_badgey_armada = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &cfg,
        &badgey_bridge,
        OpponentFactionTag::Unknown,
        ShipType::Armada,
        ShipType::Battleship,
        true,
        false,
        &empty,
    );
    assert!((outbound_mitigation_by_round(&res_badgey_armada)[0] - base_mit).abs() < 1e-6);

    // Brad Boimler bridge R5 (+50% AllPiercing) and Badgey BD R5 (+65% AllPiercing) lower mitigation.
    let boimler_bridge = resolve_crew_to_buff_set(
        "",
        &["brad-boimler-ee5262".into()],
        &[],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    let badgey_bd = resolve_crew_to_buff_set(
        "",
        &[],
        &["badgey-13df33".into()],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    let boimler_mit =
        outbound_mitigation_by_round(&simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &defender,
            &cfg,
            &boimler_bridge,
            OpponentFactionTag::Unknown,
            ShipType::Battleship,
            ShipType::Battleship,
            true,
            false,
            &empty,
        ))[0];
    let badgey_bd_mit =
        outbound_mitigation_by_round(&simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &defender,
            &cfg,
            &badgey_bd,
            OpponentFactionTag::Unknown,
            ShipType::Battleship,
            ShipType::Battleship,
            true,
            false,
            &empty,
        ))[0];
    assert!(boimler_mit < base_mit - 0.01);
    assert!(badgey_bd_mit < boimler_mit);

    // Native MultVal pool dilution check for Badgey BD R5 (+65% AllPiercing):
    // With profile_piercing_fractions = 1.0 (base_attacker_stats already 2x raw), adding +0.65
    // scales by (2+0.65)/2 = 1.325x, giving a HIGHER mitigation than undiluted 1.65x!
    let mut high_def = defender.clone();
    high_def
        .hostile_mitigation_params
        .as_mut()
        .unwrap()
        .defender_stats = DefenderStats {
        armor: 2_200.0,
        shield_deflection: 2_200.0,
        dodge: 2_200.0,
    };
    let undiluted_badgey_mit =
        outbound_mitigation_by_round(&simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &high_def,
            &cfg,
            &badgey_bd,
            OpponentFactionTag::Unknown,
            ShipType::Battleship,
            ShipType::Battleship,
            true,
            false,
            &empty,
        ))[0];
    let mut high_def_diluted = high_def.clone();
    high_def_diluted
        .hostile_mitigation_params
        .as_mut()
        .unwrap()
        .profile_piercing_fractions = Some(AttackerStats {
        armor_piercing: 1.0,
        shield_piercing: 1.0,
        accuracy: 1.0,
    });
    let diluted_badgey_mit =
        outbound_mitigation_by_round(&simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &high_def_diluted,
            &cfg,
            &badgey_bd,
            OpponentFactionTag::Unknown,
            ShipType::Battleship,
            ShipType::Battleship,
            true,
            false,
            &empty,
        ))[0];
    assert!(
        diluted_badgey_mit > undiluted_badgey_mit + 0.01,
        "Profile piercing pool should dilute Badgey BD's +65% bonus: diluted={diluted_badgey_mit}, undiluted={undiluted_badgey_mit}"
    );

    // Data bridge R5 (+300% AllPiercing) and Worf bridge R5 (+100% AllDefenses) compile with
    // their exact CombatBattleTypeAny([2, 3, 5, 6, 7, 8, 9]) gate intact.
    let data_bridge = resolve_crew_to_buff_set(
        "",
        &["data-d20ef8".into()],
        &[],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    assert!(data_bridge.seats.iter().any(|s| {
        matches!(s.ability.effect, AbilityEffect::BasePiercingStatsBonus(v) if (v - 3.0).abs() < 1e-12)
            && s.ability.condition
                == Some(kobayashi::combat::AbilityCondition::CombatBattleTypeAny(
                    vec![2, 3, 5, 6, 7, 8, 9],
                ))
    }));
    let worf_bridge = resolve_crew_to_buff_set(
        "",
        &["worf-c55d58".into()],
        &[],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    assert!(worf_bridge.seats.iter().any(|s| {
        matches!(s.ability.effect, AbilityEffect::BaseMitigationStatsBonus(v) if (v - 1.0).abs() < 1e-12)
            && s.ability.condition
                == Some(kobayashi::combat::AbilityCondition::CombatBattleTypeAny(
                    vec![2, 3, 5, 6, 7, 8, 9],
                ))
    }));

    // Borg Queen BD R5 (+500% cumulative AllPiercing per round vs Assimilated Player):
    let borg_queen_bd = resolve_crew_to_buff_set(
        "",
        &[],
        &["borg-queen-c8e67d".into()],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    // Assimilate targets the opposing (player) ship, so the attacker side applies it to the
    // PvP defender; that opens the defender-assimilated gate.
    let assim_seat = CrewSeatContext {
        seat: CrewSeat::Bridge,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "Assimilate".into(),
            class: AbilityClass::BridgeAbility,
            timing: TimingWindow::RoundStart,
            boostable: false,
            effect: AbilityEffect::Assimilated {
                chance: 1.0,
                duration_rounds: 5,
            },
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    };
    let mut bq_crew = borg_queen_bd.clone();
    bq_crew.seats.push(assim_seat);
    let mut very_high_def = defender.clone();
    very_high_def
        .hostile_mitigation_params
        .as_mut()
        .unwrap()
        .defender_stats = DefenderStats {
        armor: 20_000.0,
        shield_deflection: 20_000.0,
        dodge: 20_000.0,
    };
    let bq_mits =
        outbound_mitigation_by_round(&simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &very_high_def,
            &SimulationConfig {
                rounds: 3,
                ..cfg.clone()
            },
            &bq_crew,
            OpponentFactionTag::Unknown,
            ShipType::Battleship,
            ShipType::Battleship,
            false,
            true,
            &CrewConfiguration::default(),
        ));
    assert_eq!(bq_mits.len(), 3);
    assert!(
        bq_mits[1] < bq_mits[0] && bq_mits[2] < bq_mits[1],
        "Borg Queen BD should cumulatively lower defender mitigation each round: {bq_mits:?}"
    );

    // Tiza bridge (chance-gated self AllDefenses) and Ahvix bridge (chance-gated hostile
    // AllDefenses reduction) now compile to ChanceBaseMitigationStatsBonus and
    // ChanceHostileBaseDefenseStatsReduction.
    let tiza = resolve_crew_to_buff_set(
        "",
        &["tiza-9d38f9".into()],
        &[],
        &officers,
        &ResolveOptions::default(),
    )
    .crew;
    assert!(
        tiza.seats.iter().any(|s| matches!(
            s.ability.effect,
            AbilityEffect::ChanceBaseMitigationStatsBonus { bonus, chance }
                if (bonus - 1.0).abs() < 1e-12 && (chance - 0.35).abs() < 1e-12
        )),
        "expected Tiza bridge to compile to ChanceBaseMitigationStatsBonus(1.0, 0.35): {:?}",
        tiza.seats
    );
    let ahvix = resolve_crew_to_buff_set(
        "",
        &["ahvix-f90184".into()],
        &[],
        &officers,
        &ResolveOptions::default(),
    )
    .crew;
    assert!(
        ahvix.seats.iter().any(|s| matches!(
            s.ability.effect,
            AbilityEffect::ChanceHostileBaseDefenseStatsReduction { reduction, chance }
                if (reduction - 0.4).abs() < 1e-12 && (chance - 0.25).abs() < 1e-12
        )),
        "expected Ahvix bridge to compile to ChanceHostileBaseDefenseStatsReduction(0.4, 0.25): {:?}",
        ahvix.seats
    );

    // Qa'Ug captain (4197012360) now compiles to CumulativeHostileBaseDefenseStatsReduction
    // at RoundStart (verified 2026-12-29 N8a/b captures #47-#49 vs Mirror Universe hostiles).
    let qaug = resolve_crew_to_buff_set(
        "qa-ug-a165bf",
        &[],
        &[],
        &officers,
        &ResolveOptions::default(),
    )
    .crew;
    assert!(
        qaug.seats.iter().any(|s| {
            s.ability.timing == TimingWindow::RoundStart
                && matches!(
                    s.ability.effect,
                    AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(v)
                        if (v - 0.35).abs() < 1e-12
                )
        }),
        "expected Qa'Ug captain to compile to CumulativeHostileBaseDefenseStatsReduction(0.35): {:?}",
        qaug.seats
    );

    // Remaining quarantined AllDefenses rows (Joachim captain, Khan captain)
    // must remain UnsupportedOfficerEffect.
    for (cap, br) in [("joachim-03587e", vec![]), ("khan-3f1d1e", vec![])] {
        let crew =
            resolve_crew_to_buff_set(cap, &br, &[], &officers, &ResolveOptions::default()).crew;
        assert!(
            crew.seats.iter().any(|s| matches!(
                s.ability.effect,
                AbilityEffect::UnsupportedOfficerEffect { .. }
            )),
            "expected quarantined UnsupportedOfficerEffect for cap={cap:?} br={br:?}"
        );
    }
}

#[test]
fn extended_enemy_crit_chance_reductions_respect_duration_cumulative_and_on_hit() {
    let officers = index_lcars_officers_by_id(build_officer_model_file_default().unwrap().officers);
    let player = Combatant {
        id: "player".into(),
        hull_health: 50_000.0,
        weapons: vec![WeaponStats {
            attack: 10.0,
            shots: Some(1),
            crit_chance: Some(1.0),
            crit_multiplier: Some(2.0),
            ..Default::default()
        }],
        ..Default::default()
    };
    let opp = Combatant {
        id: "opp".into(),
        ..player.clone()
    };
    let empty = CrewConfiguration::default();

    // VIL Gul Dukat BD R5 (-0.50 CombatStart EnemyAllShips num_rounds=4 vs Player):
    // Rounds 1..=4 => 0.50; Round 5 => 1.00.
    let dukat = resolve_crew_to_buff_set(
        "",
        &[],
        &["vil-gul-dukat-c46cb8".into()],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    let res_dukat = simulate_combat_with_defender_faction_and_defender_crew(
        &player,
        &opp,
        &SimulationConfig {
            rounds: 5,
            seed: 1,
            trace_mode: TraceMode::Events,
            ..Default::default()
        },
        &dukat,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        false,
        true,
        &empty,
    );
    let dukat_ch = crit_chances(&res_dukat, "counter");
    assert_eq!(dukat_ch, vec![0.5, 0.5, 0.5, 0.5, 1.0]);

    // PvP symmetry: VIL Gul Dukat on defender_crew reduces attacker outbound crit chance in R1..=4.
    let res_dukat_def = simulate_combat_with_defender_faction_and_defender_crew(
        &player,
        &opp,
        &SimulationConfig {
            rounds: 5,
            seed: 1,
            trace_mode: TraceMode::Events,
            ..Default::default()
        },
        &empty,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        false,
        true,
        &dukat,
    );
    assert_eq!(
        crit_chances(&res_dukat_def, "attack"),
        vec![0.5, 0.5, 0.5, 0.5, 1.0]
    );

    // Nog bridge R5 (-0.70 RoundStart TargetStateAny num_rounds=2 vs Player):
    // Burn applied on R1 only (duration 1 round) -> Nog fires at R1 start (expires R2),
    // so R1=0.30, R2=0.30 (still active without Burn!), R3=1.00 (expired!).
    let mut nog = resolve_crew_to_buff_set(
        "",
        &["nog-0c9672".into()],
        &[],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    nog.seats.push(CrewSeatContext {
        seat: CrewSeat::Captain,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "R1 Burn".into(),
            class: AbilityClass::CaptainManeuver,
            timing: TimingWindow::RoundStart,
            boostable: false,
            effect: AbilityEffect::Burning {
                chance: 1.0,
                duration_rounds: 1,
            },
            condition: Some(kobayashi::combat::AbilityCondition::RoundRange { min: 1, max: 1 }),
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    });
    let res_nog = simulate_combat_with_defender_faction_and_defender_crew(
        &player,
        &opp,
        &SimulationConfig {
            rounds: 3,
            seed: 1,
            trace_mode: TraceMode::Events,
            ..Default::default()
        },
        &nog,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        false,
        true,
        &empty,
    );
    let nog_ch = crit_chances(&res_nog, "counter");
    for (a, e) in nog_ch.iter().zip([0.3, 0.3, 1.0]) {
        assert!((a - e).abs() < 1e-6, "Nog crit chances: {nog_ch:?}");
    }

    // Changeling Kira captain (-0.02 cumulative per round vs Cardassian Armada faction 3536012672):
    let kira = resolve_crew_to_buff_set(
        "changeling-kira-666ebe",
        &[],
        &[],
        &officers,
        &ResolveOptions::default(),
    )
    .crew;
    let res_kira = simulate_combat_with_defender_faction_and_defender_crew(
        &player,
        &opp,
        &SimulationConfig {
            rounds: 3,
            seed: 1,
            defender_hull_faction_id: 3_536_012_672,
            trace_mode: TraceMode::Events,
            ..Default::default()
        },
        &kira,
        OpponentFactionTag::Unknown,
        ShipType::Armada,
        ShipType::Battleship,
        true,
        false,
        &empty,
    );
    let kira_ch = crit_chances(&res_kira, "counter");
    for (a, e) in kira_ch.iter().zip([0.98, 0.96, 0.94]) {
        assert!(
            (a - e).abs() < 1e-6,
            "Changeling Kira crit chances: {kira_ch:?}"
        );
    }

    // Sela bridge R5 (-0.06 cumulative per EnemyTakesHit vs Player):
    // 2-weapon ships: R1 w0 counter=1.0, attacker w0 hits -> R1 w1 counter=0.94, attacker w1 hits
    // -> R2 w0 counter=0.88, attacker w0 hits -> R2 w1 counter=0.82.
    let sela = resolve_crew_to_buff_set(
        "",
        &["sela-bd6e1b".into()],
        &[],
        &officers,
        &ResolveOptions {
            tier: Some(5),
            ..Default::default()
        },
    )
    .crew;
    let two_weapon = Combatant {
        id: "two_weapon".into(),
        hull_health: 50_000.0,
        weapons: vec![
            WeaponStats {
                attack: 10.0,
                shots: Some(1),
                crit_chance: Some(1.0),
                crit_multiplier: Some(2.0),
                ..Default::default()
            };
            2
        ],
        ..Default::default()
    };
    let res_sela = simulate_combat_with_defender_faction_and_defender_crew(
        &two_weapon,
        &two_weapon,
        &SimulationConfig {
            rounds: 2,
            seed: 1,
            trace_mode: TraceMode::Events,
            ..Default::default()
        },
        &sela,
        OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        false,
        true,
        &empty,
    );
    let sela_ch = crit_chances(&res_sela, "counter");
    for (a, e) in sela_ch.iter().zip([1.0, 0.94, 0.88, 0.82]) {
        assert!((a - e).abs() < 1e-6, "Sela crit chances: {sela_ch:?}");
    }
}

/// Live-capture verification (2026-12-29 Stella + Changeling Kira vs L40 Exchange High Security
/// Vault): `OnHitHostileAllDefensesFlatSub` accumulates once per outbound weapon attack (not per
/// shot) and takes effect starting on the next sub-round weapon attack.
#[test]
fn changeling_kira_on_hit_all_defenses_steps_once_per_weapon_attack() {
    let attacker = Combatant {
        id: "stella".into(),
        hull_health: 500_000.0,
        weapons: vec![
            WeaponStats {
                attack: 100.0,
                shots: Some(4),
                ..Default::default()
            },
            WeaponStats {
                attack: 100.0,
                shots: Some(2),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let defender = Combatant {
        id: "exchange_vault".into(),
        hull_health: 5_000_000.0,
        armor: 220_000.0,
        shield_deflection: 220_000.0,
        dodge: 220_000.0,
        weapons: vec![WeaponStats {
            attack: 1.0,
            shots: Some(1),
            ..Default::default()
        }],
        hostile_mitigation_params: Some(HostileMitigationParams {
            round_native_defense_stats: false,
            defender_stats: DefenderStats {
                armor: 220_000.0,
                shield_deflection: 220_000.0,
                dodge: 220_000.0,
            },
            weapon_pierce_defender_stats: None,
            base_attacker_stats: AttackerStats {
                armor_piercing: 400_000.0,
                shield_piercing: 400_000.0,
                accuracy: 400_000.0,
            },
            profile_piercing_fractions: None,
            base_attacker_weapon_stats: Vec::new(),
            ship_type: ShipType::Explorer,
            mystery_mitigation_factor: 0.0,
            floor: 0.16,
            ceiling: 0.72,
        }),
        ..Default::default()
    };
    let kira_crew = CrewConfiguration {
        seats: vec![CrewSeatContext {
            seat: CrewSeat::Bridge,
            ability: Ability {
                name: "changeling_kira_bridge".into(),
                class: AbilityClass::BridgeAbility,
                timing: TimingWindow::AttackPhase,
                boostable: false,
                effect: AbilityEffect::OnHitHostileAllDefensesFlatSub(25_945.0),
                condition: None,
                weapon_scope: Default::default(),
            },
            boosted: false,
            officer_id: Some("changeling-kira-666ebe".into()),
            contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
        }],
    };
    let res = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &SimulationConfig {
            rounds: 2,
            seed: 7,
            trace_mode: TraceMode::Events,
            ..Default::default()
        },
        &kira_crew,
        OpponentFactionTag::Unknown,
        ShipType::Interceptor,
        ShipType::Armada,
        false,
        false,
        &CrewConfiguration::default(),
    );
    let mits = outbound_mitigation_by_round(&res);
    // 2 rounds * (4 shots on W0 + 2 shots on W1) = 12 shot mitigation events.
    assert_eq!(
        mits.len(),
        12,
        "expected 12 shot mitigation events: {mits:?}"
    );
    let r1_w0 = mits[0];
    let r1_w1 = mits[4];
    let r2_w0 = mits[6];
    let r2_w1 = mits[10];
    // Every shot within the same weapon attack sees identical mitigation (proving per-attack, not per-shot).
    assert!(
        mits[0..4].iter().all(|&m| (m - r1_w0).abs() < 1e-12),
        "{mits:?}"
    );
    assert!(
        mits[4..6].iter().all(|&m| (m - r1_w1).abs() < 1e-12),
        "{mits:?}"
    );
    assert!(
        mits[6..10].iter().all(|&m| (m - r2_w0).abs() < 1e-12),
        "{mits:?}"
    );
    assert!(
        mits[10..12].iter().all(|&m| (m - r2_w1).abs() < 1e-12),
        "{mits:?}"
    );
    assert!(
        r1_w0 > r1_w1 && r1_w1 > r2_w0 && r2_w0 > r2_w1,
        "expected strict step-down after every weapon attack: {mits:?}"
    );
    // Verify the step after a 4-shot weapon matches the step after a 2-shot weapon (~same ~0.015 drop).
    let delta_01 = r1_w0 - r1_w1;
    let delta_12 = r1_w1 - r2_w0;
    assert!(
        (delta_01 - delta_12).abs() / delta_01 < 0.05,
        "step after 4-shot weapon ({delta_01:.6}) must match step after 2-shot weapon ({delta_12:.6}), proving per-attack not per-shot"
    );
}

/// Live-capture verification (2026-12-29 Realta Georgiou + Tal vs L38 Freebooter Interceptor,
/// `max_hp = 9,607,680`): `DefenderHullMaxDrainPerRound(0.05)` reduces effective max hull AND
/// current hull by `0.05 * base_max_hp = 480,384.0` each RoundStart while Burning is active, and
/// RoundEnd Burning ticks `0.01 * effective_max_hull`. Also verifies Severus `AttackerBurning`
/// gating and lethal drain termination.
#[test]
fn tal_and_severus_hull_max_drain_matches_2026_12_29_realta_capture() {
    let base_max_hp = 9_607_680.0;
    let zero_attacker = Combatant {
        id: "realta".into(),
        hull_health: 1_000_000.0,
        weapons: vec![WeaponStats {
            attack: 0.0,
            shots: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let freebooter = Combatant {
        id: "freebooter_l38".into(),
        hull_health: base_max_hp,
        weapons: vec![WeaponStats {
            attack: 0.0,
            shots: Some(1),
            ..Default::default()
        }],
        ..Default::default()
    };
    let tal_crew = CrewConfiguration {
        seats: vec![
            CrewSeatContext {
                seat: CrewSeat::Bridge,
                ability: Ability {
                    name: "georgiou_burn".into(),
                    class: AbilityClass::BridgeAbility,
                    timing: TimingWindow::RoundStart,
                    boostable: false,
                    effect: AbilityEffect::Burning {
                        chance: 1.0,
                        duration_rounds: 10,
                    },
                    condition: None,
                    weapon_scope: Default::default(),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            },
            CrewSeatContext {
                seat: CrewSeat::Bridge,
                ability: Ability {
                    name: "tal_hull_drain".into(),
                    class: AbilityClass::BridgeAbility,
                    timing: TimingWindow::RoundStart,
                    boostable: false,
                    effect: AbilityEffect::DefenderHullMaxDrainPerRound(0.05),
                    condition: Some(AbilityCondition::DefenderBurning),
                    weapon_scope: Default::default(),
                },
                boosted: false,
                officer_id: Some("tal-c3e4eb".into()),
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            },
        ],
    };

    // Simulate 6 active burning rounds (matching R2..R7 of capture #39 where Georgiou missed R1):
    // Round k (1..=6): effective_max = base * (1 - 0.05*k), drain = 0.05 * base,
    // RoundEnd Burning = 0.01 * effective_max.
    // Total hull removed across 6 active rounds:
    //   6 * 480,384.0 + 0.01 * base * (0.95 + 0.90 + 0.85 + 0.80 + 0.75 + 0.70)
    //   = 2,882,304.0 + 475,580.16 = 3,357,884.16.
    let res = simulate_combat_with_defender_faction_and_defender_crew(
        &zero_attacker,
        &freebooter,
        &SimulationConfig {
            rounds: 6,
            seed: 1,
            trace_mode: TraceMode::Off,
            ..Default::default()
        },
        &tal_crew,
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Interceptor,
        false,
        false,
        &CrewConfiguration::default(),
    );
    let expected_removed = base_max_hp * (0.30 + 0.01 * (0.95 + 0.90 + 0.85 + 0.80 + 0.75 + 0.70));
    assert!(
        (res.total_damage - expected_removed).abs() < 1e-4,
        "expected exact 6-round Tal+Burning damage {expected_removed:.2}, got {:.2}",
        res.total_damage
    );
    assert!(
        ((base_max_hp - res.defender_hull_remaining) - expected_removed).abs() < 1e-4,
        "remaining hull must reflect exact max-hull drain + scaled Burning ticks"
    );

    // Lethal drain termination: 60% per round finishes at Round 2.
    let lethal_crew = CrewConfiguration {
        seats: vec![CrewSeatContext {
            seat: CrewSeat::Captain,
            ability: Ability {
                name: "lethal_drain".into(),
                class: AbilityClass::CaptainManeuver,
                timing: TimingWindow::RoundStart,
                boostable: false,
                effect: AbilityEffect::DefenderHullMaxDrainPerRound(0.60),
                condition: None,
                weapon_scope: Default::default(),
            },
            boosted: false,
            officer_id: None,
            contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
        }],
    };
    let res_lethal = simulate_combat_with_defender_faction_and_defender_crew(
        &zero_attacker,
        &freebooter,
        &SimulationConfig {
            rounds: 5,
            seed: 1,
            trace_mode: TraceMode::Off,
            ..Default::default()
        },
        &lethal_crew,
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Interceptor,
        false,
        false,
        &CrewConfiguration::default(),
    );
    assert_eq!(res_lethal.rounds_simulated, 2);
    assert_eq!(res_lethal.defender_hull_remaining, 0.0);
    assert!(res_lethal.attacker_won);

    // Severus (`AttackerBurning` gate): inert unless attacker is burning.
    let severus_crew = CrewConfiguration {
        seats: vec![CrewSeatContext {
            seat: CrewSeat::Captain,
            ability: Ability {
                name: "severus_drain".into(),
                class: AbilityClass::CaptainManeuver,
                timing: TimingWindow::RoundStart,
                boostable: false,
                effect: AbilityEffect::DefenderHullMaxDrainPerRound(0.10),
                condition: Some(AbilityCondition::AttackerBurning),
                weapon_scope: Default::default(),
            },
            boosted: false,
            officer_id: Some("severus-93daaf".into()),
            contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
        }],
    };
    let res_no_burn = simulate_combat_with_defender_faction_and_defender_crew(
        &zero_attacker,
        &freebooter,
        &SimulationConfig {
            rounds: 2,
            seed: 1,
            trace_mode: TraceMode::Off,
            ..Default::default()
        },
        &severus_crew,
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Interceptor,
        false,
        false,
        &CrewConfiguration::default(),
    );
    assert_eq!(res_no_burn.total_damage, 0.0);
    let defender_burner = CrewConfiguration {
        seats: vec![CrewSeatContext {
            seat: CrewSeat::Bridge,
            ability: Ability {
                name: "enemy_burn".into(),
                class: AbilityClass::BridgeAbility,
                timing: TimingWindow::CombatBegin,
                boostable: false,
                effect: AbilityEffect::Burning {
                    chance: 1.0,
                    duration_rounds: 5,
                },
                condition: None,
                weapon_scope: Default::default(),
            },
            boosted: false,
            officer_id: None,
            contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
        }],
    };
    let res_with_burn = simulate_combat_with_defender_faction_and_defender_crew(
        &zero_attacker,
        &freebooter,
        &SimulationConfig {
            rounds: 2,
            seed: 1,
            trace_mode: TraceMode::Off,
            ..Default::default()
        },
        &severus_crew,
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Interceptor,
        false,
        false,
        &defender_burner,
    );
    // Defender applies burning at CombatBegin, so Severus procs at RoundStart on both R1 and R2
    // for 2 * 0.10 * base_max_hp exact.
    assert!(
        (res_with_burn.total_damage - base_max_hp * 0.20).abs() < 1e-4,
        "expected exact 2-round Severus drain {}, got {}",
        base_max_hp * 0.20,
        res_with_burn.total_damage
    );
}

#[test]
fn chance_base_mitigation_and_hostile_defense_reduction_roll_once_at_combat_begin() {
    let attacker = raw_defense_ship("player");
    let defender = raw_defense_ship("hostile");
    let empty = CrewConfiguration::default();

    let run = |crew: &CrewConfiguration, seed: u64| {
        simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &defender,
            &SimulationConfig {
                rounds: 2,
                seed,
                trace_mode: TraceMode::Events,
                ..Default::default()
            },
            crew,
            OpponentFactionTag::Unknown,
            ShipType::Battleship,
            ShipType::Battleship,
            false,
            false,
            &empty,
        )
    };

    let make_seat = |name: &str, effect: AbilityEffect| CrewConfiguration {
        seats: vec![CrewSeatContext {
            seat: CrewSeat::Bridge,
            ability: Ability {
                name: name.into(),
                class: AbilityClass::BridgeAbility,
                timing: TimingWindow::CombatBegin,
                boostable: false,
                effect,
                condition: None,
                weapon_scope: Default::default(),
            },
            boosted: false,
            officer_id: None,
            contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
        }],
    };

    let base_res = run(&empty, 42);
    let base_armor = counter_effective_armor_by_round(&base_res)[0];
    let base_mit = outbound_mitigation_by_round(&base_res)[0];

    // Self chance bonus (Tiza family): chance=1.0 doubles armor to 2000; chance=0.0 matches base.
    let self_100 = make_seat(
        "tiza_100",
        AbilityEffect::ChanceBaseMitigationStatsBonus {
            bonus: 1.0,
            chance: 1.0,
        },
    );
    let self_0 = make_seat(
        "tiza_0",
        AbilityEffect::ChanceBaseMitigationStatsBonus {
            bonus: 1.0,
            chance: 0.0,
        },
    );
    assert!((counter_effective_armor_by_round(&run(&self_100, 42))[0] - 2_000.0).abs() < 1e-6);
    assert!((counter_effective_armor_by_round(&run(&self_0, 42))[0] - base_armor).abs() < 1e-6);

    // Fractional chance (0.35 across 200 seeds): deterministic and procs strictly between 0 and 200.
    let self_35 = make_seat(
        "tiza_35",
        AbilityEffect::ChanceBaseMitigationStatsBonus {
            bonus: 1.0,
            chance: 0.35,
        },
    );
    let mut self_procs = 0usize;
    for seed in 1..=200 {
        let a = counter_effective_armor_by_round(&run(&self_35, seed));
        // Must be constant across both rounds (rolled once at CombatBegin).
        assert!((a[0] - a[1]).abs() < 1e-9);
        if (a[0] - 2_000.0).abs() < 1e-6 {
            self_procs += 1;
        } else {
            assert!((a[0] - base_armor).abs() < 1e-6);
        }
    }
    assert!(
        (40..=100).contains(&self_procs),
        "expected ~70/200 procs for 35% chance, got {self_procs}"
    );

    // Hostile chance reduction (Ahvix family): chance=1.0 lowers outbound mitigation; chance=0.0 matches base.
    let opp_100 = make_seat(
        "ahvix_100",
        AbilityEffect::ChanceHostileBaseDefenseStatsReduction {
            reduction: 0.4,
            chance: 1.0,
        },
    );
    let opp_0 = make_seat(
        "ahvix_0",
        AbilityEffect::ChanceHostileBaseDefenseStatsReduction {
            reduction: 0.4,
            chance: 0.0,
        },
    );
    let mit_100 = outbound_mitigation_by_round(&run(&opp_100, 42))[0];
    assert!(
        mit_100 < base_mit,
        "expected lower outbound mitigation: {mit_100} vs {base_mit}"
    );
    assert!((outbound_mitigation_by_round(&run(&opp_0, 42))[0] - base_mit).abs() < 1e-9);

    let opp_25 = make_seat(
        "ahvix_25",
        AbilityEffect::ChanceHostileBaseDefenseStatsReduction {
            reduction: 0.4,
            chance: 0.25,
        },
    );
    let mut opp_procs = 0usize;
    for seed in 1..=200 {
        let m = outbound_mitigation_by_round(&run(&opp_25, seed));
        assert!((m[0] - m[1]).abs() < 1e-9);
        if (m[0] - mit_100).abs() < 1e-9 {
            opp_procs += 1;
        } else {
            assert!((m[0] - base_mit).abs() < 1e-9);
        }
    }
    assert!(
        (25..=80).contains(&opp_procs),
        "expected ~50/200 procs for 25% chance, got {opp_procs}"
    );
}

#[test]
fn burning_bypasses_defender_apex_barrier() {
    // Live Borg Type 03.2 Solo Armada logs (#2, #3, #29-#32, Apex Barrier 27,273-30,000) confirm
    // Burning removes exact 1.000% of effective max hull per round with zero Apex reduction.
    let attacker = Combatant {
        id: "attacker".into(),
        hull_health: 100_000.0,
        shield_health: 0.0,
        weapons: vec![WeaponStats {
            attack: 0.0,
            shots: Some(1),
            crit_chance: Some(0.0),
            ..Default::default()
        }],
        ..Default::default()
    };
    let defender = Combatant {
        id: "borg_032".into(),
        attack: 0.0,
        hull_health: 100_000.0,
        shield_health: 0.0,
        apex_barrier: 30_000.0, // round_end_apex_factor = 0.25 if wrongly applied
        ..Default::default()
    };
    let crew = CrewConfiguration {
        seats: vec![CrewSeatContext {
            seat: CrewSeat::BelowDeck,
            ability: Ability {
                name: "burning".into(),
                class: AbilityClass::BelowDeck,
                timing: TimingWindow::RoundStart,
                boostable: false,
                effect: AbilityEffect::Burning {
                    chance: 1.0,
                    duration_rounds: 3,
                },
                condition: None,
                weapon_scope: Default::default(),
            },
            boosted: false,
            officer_id: None,
            contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
        }],
    };
    let config = SimulationConfig {
        rounds: 3,
        seed: 7,
        trace_mode: TraceMode::Events,
        ..Default::default()
    };
    let res = simulate_combat(&attacker, &defender, &config, &crew);
    assert!(
        (res.defender_hull_remaining - 97_000.0).abs() < 1e-6,
        "expected exact 3 * 1% = 3,000 burn hull damage bypassing 30,000 Apex Barrier, got rem={}",
        res.defender_hull_remaining
    );
}

#[test]
fn byr_ch_kelrer_and_tom_paris_hit_taken_crit_damage_stack_per_volley() {
    let officers = index_lcars_officers_by_id(build_officer_model_file_default().unwrap().officers);
    let byr = resolve_crew_to_buff_set(
        "",
        &["byr-ch-kelrer-090eff".into()],
        &[],
        &officers,
        &ResolveOptions {
            tier: Some(1),
            ..Default::default()
        },
    )
    .crew;
    let byr_seat = byr
        .seats
        .iter()
        .find(|s| {
            s.ability.timing == TimingWindow::DefensePhase
                && matches!(
                    s.ability.effect,
                    AbilityEffect::DamageTakenCritStack {
                        duration_rounds: 4,
                        reduce_opponent: false,
                        ..
                    }
                )
        })
        .expect("Byr Ch'Kelrer bridge must resolve to 4-round DamageTakenCritStack");
    assert!(matches!(
        byr_seat.ability.effect,
        AbilityEffect::DamageTakenCritStack { amount, .. } if (amount - 0.05).abs() < 1e-12
    ));

    let paris = resolve_crew_to_buff_set(
        "",
        &["tom-paris-3640cc".into()],
        &[],
        &officers,
        &ResolveOptions {
            tier: Some(1),
            ..Default::default()
        },
    )
    .crew;
    assert!(
        paris.seats.iter().any(|s| {
            s.ability.timing == TimingWindow::DefensePhase
                && matches!(
                    s.ability.effect,
                    AbilityEffect::DamageTakenCritStack {
                        duration_rounds: 1,
                        reduce_opponent: false,
                        ..
                    }
                )
        }),
        "Tom Paris officer ability must resolve to 1-round DamageTakenCritStack: {:?}",
        paris.seats
    );

    // 2-weapon attacker (guaranteed crit, 2.0x base) vs 2-weapon enemy:
    // Each enemy volley adds +0.05 crit damage lasting 4 rounds (inclusive of granting round):
    //   R1: sub0=2.00 (0), sub1=2.05 (1)
    //   R2: sub0=2.10 (2), sub1=2.15 (3)
    //   R3: sub0=2.20 (4), sub1=2.25 (5)
    //   R4: sub0=2.30 (6), sub1=2.35 (7)
    //   R5: R1's 2 stacks expire -> plateau at sub0=2.30 (6), sub1=2.35 (7)
    let attacker = Combatant {
        id: "revenant".into(),
        hull_health: 1_000_000.0,
        shield_health: 0.0,
        crit_chance: 1.0,
        crit_multiplier: 2.0,
        weapons: vec![
            WeaponStats {
                attack: 100.0,
                shots: Some(1),
                crit_chance: Some(1.0),
                crit_multiplier: Some(2.0),
                ..Default::default()
            };
            2
        ],
        ..Default::default()
    };
    let defender = Combatant {
        id: "armada".into(),
        hull_health: 1_000_000.0,
        shield_health: 0.0,
        mitigation: 0.0,
        weapons: vec![
            WeaponStats {
                attack: 10.0,
                shots: Some(1),
                crit_chance: Some(0.0),
                ..Default::default()
            };
            2
        ],
        ..Default::default()
    };
    let config = SimulationConfig {
        rounds: 5,
        seed: 11,
        trace_mode: TraceMode::Events,
        ..Default::default()
    };
    let res = simulate_combat(&attacker, &defender, &config, &byr);
    let mults: Vec<f64> = res
        .events
        .iter()
        .filter(|e| e.event_type == "crit_resolution" && e.phase == "attack")
        .map(|e| e.values["multiplier"].as_f64().unwrap())
        .collect();
    let expected: [f64; 10] = [2.0, 2.05, 2.10, 2.15, 2.20, 2.25, 2.30, 2.35, 2.30, 2.35];
    assert_eq!(mults.len(), expected.len(), "mults={mults:?}");
    for (idx, (got, want)) in mults.iter().zip(expected.iter()).enumerate() {
        assert!(
            (got - want).abs() < 1e-6,
            "shot {}: expected {want}, got {got} (all={mults:?})",
            idx + 1
        );
    }
}

#[test]
fn harcourt_fenton_mudd_synergy_chance_and_two_round_shield_mitigation() {
    let officers = index_lcars_officers_by_id(build_officer_model_file_default().unwrap().officers);
    let mudd_chance = |bridge: &[&str]| -> (f64, f64, u32) {
        let br: Vec<String> = bridge.iter().map(|s| (*s).to_string()).collect();
        let buff = resolve_crew_to_buff_set(
            "harry-mudd-374d5f",
            &br,
            &[],
            &officers,
            &ResolveOptions::default(),
        );
        buff.crew
            .seats
            .iter()
            .find_map(|s| match s.ability.effect {
                AbilityEffect::ChanceAttackerShieldMitigationBonus {
                    bonus,
                    chance,
                    duration_rounds,
                } => Some((bonus, chance, duration_rounds)),
                _ => None,
            })
            .expect("Mudd captain must produce ChanceAttackerShieldMitigationBonus")
    };
    let (b0, c0, d0) = mudd_chance(&[]);
    let (_, c1_same, _) = mudd_chance(&["sesha-631428"]);
    let (_, c1_diff, _) = mudd_chance(&["mudd-32546a"]);
    let (_, c2_diff, _) = mudd_chance(&["mudd-32546a", "eurydice-18b643"]);
    assert!((b0 - 0.18).abs() < 1e-12 && d0 == 2);
    assert!((c0 - 0.40).abs() < 1e-12, "solo chance={c0}");
    assert!((c1_same - 0.50).abs() < 1e-12, "+1 same-class={c1_same}");
    assert!((c1_diff - 0.60).abs() < 1e-12, "+1 diff-class={c1_diff}");
    assert!((c2_diff - 0.80).abs() < 1e-12, "+2 diff-class={c2_diff}");

    // Combat check: deterministic +0.18 shield mitigation (0.80 -> 0.98) for R1-R2, 0.80 in R3,
    // gated on defender_level <= 70.
    let attacker = Combatant {
        id: "player".into(),
        hull_health: 100_000.0,
        shield_health: 100_000.0,
        shield_mitigation: 0.80,
        weapons: vec![WeaponStats {
            attack: 1.0,
            shots: Some(1),
            crit_chance: Some(0.0),
            ..Default::default()
        }],
        ..Default::default()
    };
    let defender = Combatant {
        id: "hostile".into(),
        attack: 1_000.0,
        hull_health: 100_000.0,
        shield_health: 0.0,
        mitigation: 0.0,
        ..Default::default()
    };
    let seat = CrewSeatContext::legacy(
        CrewSeat::Captain,
        Ability {
            name: "mudd_cap".into(),
            class: AbilityClass::CaptainManeuver,
            timing: TimingWindow::CombatBegin,
            boostable: false,
            effect: AbilityEffect::ChanceAttackerShieldMitigationBonus {
                bonus: 0.18,
                chance: 1.0,
                duration_rounds: 2,
            },
            condition: Some(AbilityCondition::DefenderLevelAtMost(70)),
            weapon_scope: Default::default(),
        },
        false,
    );
    let crew = CrewConfiguration { seats: vec![seat] };
    // L60 hostile: R1 & R2 hull damage = 20 each (98% to shield); R3 hull damage = 200 (80% to shield).
    let res_l60 = simulate_combat(
        &attacker,
        &defender,
        &SimulationConfig {
            rounds: 3,
            seed: 5,
            defender_level: Some(60),
            ..Default::default()
        },
        &crew,
    );
    assert!(
        (res_l60.attacker_hull_remaining - (100_000.0 - 240.0)).abs() < 1e-6,
        "expected 20 + 20 + 200 = 240 hull loss, got {}",
        100_000.0 - res_l60.attacker_hull_remaining
    );
    // L71 hostile: gate fails -> 200 * 3 = 600 hull loss.
    let res_l71 = simulate_combat(
        &attacker,
        &defender,
        &SimulationConfig {
            rounds: 3,
            seed: 5,
            defender_level: Some(71),
            ..Default::default()
        },
        &crew,
    );
    assert!(
        (res_l71.attacker_hull_remaining - (100_000.0 - 600.0)).abs() < 1e-6,
        "expected 600 hull loss vs L71, got {}",
        100_000.0 - res_l71.attacker_hull_remaining
    );
}

#[test]
fn arix_chance_synergy_and_energy_only_per_shot_burning() {
    let officers = index_lcars_officers_by_id(build_officer_model_file_default().unwrap().officers);
    let arix_chance = |bridge: &[&str]| -> f64 {
        let br: Vec<String> = bridge.iter().map(|s| (*s).to_string()).collect();
        let buff = resolve_crew_to_buff_set(
            "arix-b3d602",
            &br,
            &[],
            &officers,
            &ResolveOptions::default(),
        );
        buff.crew
            .seats
            .iter()
            .find_map(|s| match s.ability.effect {
                AbilityEffect::Burning {
                    chance,
                    duration_rounds: 1,
                } if s.ability.class == AbilityClass::CaptainManeuver
                    && s.ability.weapon_scope == kobayashi::combat::WeaponTypeScope::EnergyOnly =>
                {
                    Some(chance)
                }
                _ => None,
            })
            .expect("Arix captain must resolve to EnergyOnly 1R Burning")
    };
    assert!((arix_chance(&[]) - 0.10).abs() < 1e-12);
    assert!((arix_chance(&["vemet-00a218"]) - 0.12).abs() < 1e-12);
    assert!((arix_chance(&["kumak-c5b0db"]) - 0.15).abs() < 1e-12);
    assert!((arix_chance(&["kumak-c5b0db", "nero-1aeca9"]) - 0.20).abs() < 1e-12);

    // Per-shot empirical proc rate on a 6-shot Energy weapon at p=0.20:
    // P(at least 1 proc in 6 shots) = 1 - 0.8^6 = 0.7379 (vs 0.20 if rolled once per attack).
    let buff = resolve_crew_to_buff_set(
        "arix-b3d602",
        &["kumak-c5b0db".into(), "nero-1aeca9".into()],
        &[],
        &officers,
        &ResolveOptions::default(),
    );
    let cap_seat = buff
        .crew
        .seats
        .into_iter()
        .find(|s| s.ability.class == AbilityClass::CaptainManeuver)
        .unwrap();
    let crew = CrewConfiguration {
        seats: vec![cap_seat],
    };
    let energy_att = Combatant {
        id: "energy".into(),
        hull_health: 100_000.0,
        weapons: vec![WeaponStats {
            attack: 10.0,
            shots: Some(6),
            crit_chance: Some(0.0),
            weapon_type: kobayashi::combat::WeaponType::Energy,
            ..Default::default()
        }],
        ..Default::default()
    };
    let defender = Combatant {
        id: "target".into(),
        hull_health: 100_000.0,
        ..Default::default()
    };
    let mut burned_trials = 0usize;
    for seed in 1..=200 {
        let res = simulate_combat(
            &energy_att,
            &defender,
            &SimulationConfig {
                rounds: 1,
                seed,
                ..Default::default()
            },
            &crew,
        );
        // 60 weapon damage; +1,000 burn damage if Burning triggered.
        if (defender.hull_health - res.defender_hull_remaining) > 500.0 {
            burned_trials += 1;
        }
    }
    assert!(
        (120..=175).contains(&burned_trials),
        "expected ~148/200 (73.8%) per-shot Burning procs on 6-shot Energy weapon, got {burned_trials}"
    );
}

#[test]
fn bones_oa_dynamically_scales_six_of_eleven_shield_drain_exact_n5() {
    // Reproduces live N5 capture #43: Six of Eleven L15 (585.2) + Bones T5 L30 (658.17) +
    // Stonn L30 (585.04) => raw_bridge_defense = 1,828.41; Bones tier 5 (0.30) adds
    // +548.523 Defense per enemy weapon attack -> Six of Eleven (0.20) drains
    // +109.7046 extra SHP per accumulated Bones stack:
    //   R1 (0 stacks): 29,179.20
    //   R2 (2 stacks after 2 enemy weapons in R1): 29,398.61
    //   R3 (3 stacks after 1 enemy weapon in R2): 29,508.31
    let officers = index_lcars_officers_by_id(build_officer_model_file_default().unwrap().officers);
    let buff = resolve_crew_to_buff_set(
        "six-of-eleven-20cbe8",
        &["bones-ddc8a9".into()],
        &[],
        &officers,
        &ResolveOptions {
            officer_tiers: Some(HashMap::from([
                ("six-of-eleven-20cbe8".into(), 1),
                ("bones-ddc8a9".into(), 5),
            ])),
            ..Default::default()
        },
    );
    assert!(
        buff.crew.seats.iter().any(|s| {
            s.ability.timing == TimingWindow::DefensePhase
                && matches!(
                    s.ability.effect,
                    AbilityEffect::CrewStatScaledDeferred {
                        target: kobayashi::combat::CrewStatScaledTarget::BridgeOfficerDefense,
                        coefficient,
                        ..
                    } if (coefficient - 0.30).abs() < 1e-12
                )
        }),
        "Bones tier 5 must compile to BridgeOfficerDefense(0.30): {:?}",
        buff.crew.seats
    );

    let raw_bridge_def = 1_828.41_f64;
    let bones_delta_per_hit = 0.30 * raw_bridge_def; // 548.523
    let base_drain = 29_179.20_f64;
    let attacker = Combatant {
        id: "player".into(),
        hull_health: 1_000_000.0,
        shield_health: 0.0,
        weapons: vec![WeaponStats {
            attack: 0.0,
            shots: Some(1),
            crit_chance: Some(0.0),
            ..Default::default()
        }],
        ..Default::default()
    };
    // Enemy fires 2 weapons in R1 (w0 every round, w1 every 2 rounds starting R1) ->
    // 2 incoming volleys in R1, 1 incoming volley in R2.
    let defender = Combatant {
        id: "hostile".into(),
        hull_health: 1_000_000.0,
        shield_health: 200_000.0,
        weapons: vec![
            WeaponStats {
                attack: 10.0,
                shots: Some(1),
                crit_chance: Some(0.0),
                ..Default::default()
            },
            WeaponStats {
                attack: 10.0,
                shots: Some(1),
                crit_chance: Some(0.0),
                firing_schedule: Some(kobayashi::combat::WeaponFiringSchedule {
                    first_round: 1,
                    interval_rounds: 2,
                }),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let crew = CrewConfiguration {
        seats: vec![
            CrewSeatContext::legacy(
                CrewSeat::Captain,
                Ability {
                    name: "six_drain".into(),
                    class: AbilityClass::CaptainManeuver,
                    timing: TimingWindow::AttackPhase,
                    boostable: false,
                    effect: AbilityEffect::OnHitDefenderShieldDrainFlat(base_drain),
                    condition: None,
                    weapon_scope: Default::default(),
                },
                false,
            ),
            CrewSeatContext::legacy(
                CrewSeat::Captain,
                Ability {
                    name: "six_drain_reactive_defense_delta".into(),
                    class: AbilityClass::CaptainManeuver,
                    timing: TimingWindow::AttackPhase,
                    boostable: false,
                    effect: AbilityEffect::ReactiveDefenseDelta {
                        target: kobayashi::combat::CrewStatScaledTarget::DefenderShieldDrainFlat,
                        coefficient: 0.20,
                        cumulative: false,
                        on_hit: true,
                    },
                    condition: None,
                    weapon_scope: Default::default(),
                },
                false,
            ),
            CrewSeatContext::legacy(
                CrewSeat::Bridge,
                Ability {
                    name: "bones_def".into(),
                    class: AbilityClass::BridgeAbility,
                    timing: TimingWindow::DefensePhase,
                    boostable: false,
                    effect: AbilityEffect::ReactiveDamageTaken {
                        trigger: kobayashi::combat::DamageTakenTrigger::AnyDamage,
                        kind: kobayashi::combat::ReactiveDamageTakenKind::BridgeOfficerDefenseFlat(
                            bones_delta_per_hit,
                        ),
                        chance: 1.0,
                        duration_rounds: 0,
                    },
                    condition: Some(AbilityCondition::DefenderLevelAtMost(70)),
                    weapon_scope: Default::default(),
                },
                false,
            ),
        ],
    };
    let res = simulate_combat(
        &attacker,
        &defender,
        &SimulationConfig {
            rounds: 3,
            seed: 13,
            defender_level: Some(36),
            ..Default::default()
        },
        &crew,
    );
    let expected_total_drain = base_drain
        + (base_drain + 0.20 * 2.0 * bones_delta_per_hit)
        + (base_drain + 0.20 * 3.0 * bones_delta_per_hit);
    let actual_total_drain = defender.shield_health - res.defender_shield_remaining;
    assert!(
        (actual_total_drain - expected_total_drain).abs() < 0.01,
        "expected exact N5 drain {expected_total_drain:.4}, got {actual_total_drain:.4}"
    );
}

#[test]
fn qaug_captain_cumulatively_reduces_hostile_defenses_while_self_hull_breached() {
    let officers = index_lcars_officers_by_id(build_officer_model_file_default().unwrap().officers);
    let qaug_crew = resolve_crew_to_buff_set(
        "qa-ug-a165bf",
        &[],
        &[],
        &officers,
        &ResolveOptions::default(),
    )
    .crew;
    let attacker = Combatant {
        id: "player".into(),
        hull_health: 500_000.0,
        shield_health: 0.0,
        weapons: vec![WeaponStats {
            attack: 100.0,
            shots: Some(1),
            crit_chance: Some(0.0),
            ..Default::default()
        }],
        ..Default::default()
    };
    let defender = Combatant {
        id: "mu_hostile".into(),
        attack: 10.0,
        hull_health: 500_000.0,
        shield_health: 0.0,
        hostile_mitigation_params: Some(HostileMitigationParams {
            defender_stats: DefenderStats {
                armor: 2_000.0,
                shield_deflection: 2_000.0,
                dodge: 2_000.0,
            },
            weapon_pierce_defender_stats: None,
            base_attacker_stats: AttackerStats {
                armor_piercing: 500.0,
                shield_piercing: 500.0,
                accuracy: 500.0,
            },
            profile_piercing_fractions: None,
            base_attacker_weapon_stats: Vec::new(),
            ship_type: ShipType::Explorer,
            mystery_mitigation_factor: 0.0,
            floor: 0.16,
            ceiling: 0.712,
            round_native_defense_stats: false,
        }),
        ..Default::default()
    };
    let mu_breach_defender_crew = CrewConfiguration {
        seats: vec![CrewSeatContext::legacy(
            CrewSeat::Ship,
            Ability {
                name: "deadlock_hull_breach".into(),
                class: AbilityClass::ShipAbility,
                timing: TimingWindow::CombatBegin,
                boostable: false,
                effect: AbilityEffect::HullBreach {
                    chance: 1.0,
                    duration_rounds: 10,
                    requires_critical: false,
                },
                condition: None,
                weapon_scope: Default::default(),
            },
            false,
        )],
    };
    let config = SimulationConfig {
        rounds: 3,
        seed: 19,
        trace_mode: TraceMode::Events,
        ..Default::default()
    };
    // With self Hull Breach (N8a): mitigation drops cumulatively R1 -> R2 -> R3.
    let res_breached = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &config,
        &qaug_crew,
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Battleship,
        true,
        false,
        &mu_breach_defender_crew,
    );
    let mits_breached = outbound_mitigation_by_round(&res_breached);
    // Without Hull Breach (N8b control): Qa'Ug must not fire -> mitigation stays constant.
    let res_control = simulate_combat_with_defender_faction_and_defender_crew(
        &attacker,
        &defender,
        &config,
        &qaug_crew,
        OpponentFactionTag::Unknown,
        ShipType::Explorer,
        ShipType::Battleship,
        true,
        false,
        &CrewConfiguration::default(),
    );
    let mits_control = outbound_mitigation_by_round(&res_control);
    assert!(
        (mits_control[0] - mits_control[1]).abs() < 1e-9
            && (mits_control[1] - mits_control[2]).abs() < 1e-9,
        "Qa'Ug must stay inert without SelfHasHullBreach: {mits_control:?}"
    );
    assert!(
        mits_breached[0] < mits_control[0] && mits_breached[1] < mits_breached[0],
        "Qa'Ug must cumulatively reduce enemy defenses across rounds while self Hull Breached: breached={mits_breached:?} control={mits_control:?}"
    );
}

#[test]
fn borg_nanoplating_tier_gated_curves_and_solo_armada_gate() {
    use kobayashi::combat::EnemyType;
    use kobayashi::data::forbidden_chaos::{
        load_forbidden_chaos, BORG_NANOPLATING_FORBIDDEN_TECH_FID, DEFAULT_FORBIDDEN_CHAOS_PATH,
    };
    use kobayashi::data::import::ForbiddenTechEntry;
    use kobayashi::data::profile::{
        borg_nanoplating_forbidden_tech_seats, merge_tech_fids_into_profile_with_level_tier,
        PlayerProfile,
    };

    let catalog = load_forbidden_chaos(DEFAULT_FORBIDDEN_CHAOS_PATH)
        .expect("load data/forbidden_chaos_tech.json");

    // Must never merge flat into unconditional PlayerProfile bonuses.
    let t2_l10 = vec![ForbiddenTechEntry {
        fid: BORG_NANOPLATING_FORBIDDEN_TECH_FID,
        tier: 2,
        level: 10,
        shard_count: 0,
    }];
    let mut profile = PlayerProfile::default();
    merge_tech_fids_into_profile_with_level_tier(
        &mut profile,
        &[BORG_NANOPLATING_FORBIDDEN_TECH_FID],
        &t2_l10,
        &catalog,
        false,
    );
    assert!(
        profile.bonuses.is_empty(),
        "Borg Nanoplating must not merge flat into PlayerProfile::bonuses: {:?}",
        profile.bonuses
    );

    // Tier 2 Level 10 (live Revenant logs #29-#32): ONLY +14% crit chance unlocked.
    let seats_t2_l10 = borg_nanoplating_forbidden_tech_seats(
        &t2_l10,
        &[BORG_NANOPLATING_FORBIDDEN_TECH_FID],
        &catalog,
    );
    assert_eq!(seats_t2_l10.len(), 1, "seats={seats_t2_l10:?}");
    assert!(matches!(
        seats_t2_l10[0].ability.effect,
        AbilityEffect::CritChanceBonus(v) if (v - 0.14).abs() < 1e-12
    ));
    assert_eq!(
        seats_t2_l10[0].ability.condition,
        Some(AbilityCondition::And(vec![
            AbilityCondition::DefenderIsNpcHostile,
            AbilityCondition::EngagementIncludes(EnemyType::SoloArmadas),
        ]))
    );

    // Tier 3 Level 10: unlocks +100% (1.0) All Piercing alongside +14% crit chance.
    let t3_l10 = vec![ForbiddenTechEntry {
        fid: BORG_NANOPLATING_FORBIDDEN_TECH_FID,
        tier: 3,
        level: 10,
        shard_count: 0,
    }];
    let seats_t3_l10 = borg_nanoplating_forbidden_tech_seats(
        &t3_l10,
        &[BORG_NANOPLATING_FORBIDDEN_TECH_FID],
        &catalog,
    );
    assert_eq!(seats_t3_l10.len(), 2, "seats={seats_t3_l10:?}");
    assert!(seats_t3_l10
        .iter()
        .any(|s| matches!(s.ability.effect, AbilityEffect::BasePiercingStatsBonus(v) if (v - 1.0).abs() < 1e-12)));

    // Tier 12 Level 60: all 4 Solo Armada buffs at max (0.25, 14.0, 18.0, 2.65).
    let t12_l60 = vec![ForbiddenTechEntry {
        fid: BORG_NANOPLATING_FORBIDDEN_TECH_FID,
        tier: 12,
        level: 60,
        shard_count: 0,
    }];
    let seats_max = borg_nanoplating_forbidden_tech_seats(
        &t12_l60,
        &[BORG_NANOPLATING_FORBIDDEN_TECH_FID],
        &catalog,
    );
    assert_eq!(seats_max.len(), 4, "seats={seats_max:?}");
    assert!(seats_max
        .iter()
        .any(|s| matches!(s.ability.effect, AbilityEffect::CritChanceBonus(v) if (v - 0.25).abs() < 1e-12)));
    assert!(seats_max
        .iter()
        .any(|s| matches!(s.ability.effect, AbilityEffect::BasePiercingStatsBonus(v) if (v - 14.0).abs() < 1e-12)));
    assert!(seats_max
        .iter()
        .any(|s| matches!(s.ability.effect, AbilityEffect::BaseMitigationStatsBonus(v) if (v - 18.0).abs() < 1e-12)));
    assert!(seats_max
        .iter()
        .any(|s| matches!(s.ability.effect, AbilityEffect::BaseCritDamageBonus(v) if (v - 2.65).abs() < 1e-12)));
}
