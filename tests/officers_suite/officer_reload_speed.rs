//! AllReloadSpeed / AllLoadSpeed: enemy delay vs self-recharge (Uhura, Chang, Kuron, Vixis, Pon, Rom, Ortegas).

use std::collections::HashMap;
use std::sync::OnceLock;

use kobayashi::lcars::LcarsOfficer;

use kobayashi::combat::abilities::{
    Ability, AbilityClass, CrewSeat, CrewSeatContext, NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use kobayashi::combat::effect_spec_compile::compile_officer_combat_spec;
use kobayashi::combat::{
    active_effects_for_timing, build_combat_setup, simulate_combat_from_setup, AbilityCondition,
    AbilityEffect, Combatant, CrewConfiguration, ShipType, SimulationConfig, TimingWindow,
    TraceMode, WeaponStats,
};
use kobayashi::data::combat_effect_spec::AbilityModifierSpec;
use kobayashi::lcars::{
    build_officer_model_file_default, index_lcars_officers_by_id,
    lcars_effect_to_combat_effect_spec, resolve_crew_to_buff_set, ResolveOptions,
};

fn delay_events(events: &[kobayashi::combat::CombatEvent]) -> Vec<&kobayashi::combat::CombatEvent> {
    events
        .iter()
        .filter(|e| e.event_type == "defender_fire_delay_trigger")
        .collect()
}

fn shots_bonus_events(
    events: &[kobayashi::combat::CombatEvent],
) -> Vec<&kobayashi::combat::CombatEvent> {
    events
        .iter()
        .filter(|e| e.event_type == "shots_bonus_trigger")
        .collect()
}

fn event_bool(ev: &kobayashi::combat::CombatEvent, key: &str) -> bool {
    ev.values
        .get(key)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn event_phase(ev: &kobayashi::combat::CombatEvent) -> &str {
    ev.phase.as_str()
}

fn breaking_attacker(crit_chance: f64) -> Combatant {
    Combatant {
        id: "att".into(),
        attack: 800.0,
        mitigation: 0.0,
        armor: 0.0,
        shield_deflection: 0.0,
        dodge: 0.0,
        damage_reduction: 0.0,
        pierce: 0.9,
        crit_chance,
        crit_multiplier: 2.0,
        crit_damage_floor: 0.0,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: 50_000.0,
        shield_health: 5_000.0,
        shield_mitigation: 0.3,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![WeaponStats {
            attack: 2_500.0,
            shots: None,
            ..Default::default()
        }],
        hostile_mitigation_params: None,
    }
}

fn crew_with_defender_hull_breach(mut crew: CrewConfiguration) -> CrewConfiguration {
    crew.seats.push(CrewSeatContext {
        seat: CrewSeat::Captain,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "test_defender_hull_breach".into(),
            class: AbilityClass::CaptainManeuver,
            timing: TimingWindow::RoundStart,
            boostable: false,
            effect: AbilityEffect::HullBreach {
                chance: 1.0,
                duration_rounds: 10,
                requires_critical: false,
            },
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    });
    crew
}

fn shielded_defender() -> Combatant {
    Combatant {
        id: "def".into(),
        attack: 50.0,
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
        hull_health: 100_000.0,
        shield_health: 8_000.0,
        shield_mitigation: 0.5,
        apex_barrier: 0.0,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: 0.0,
        weapons: vec![kobayashi::combat::WeaponStats {
            attack: 50.0,
            shots: None,
            ..Default::default()
        }],
        hostile_mitigation_params: None,
    }
}

fn sim_config(seed: u64, rounds: u32) -> SimulationConfig {
    SimulationConfig {
        rounds,
        seed,
        trace_mode: TraceMode::Events,
        defender_level: Some(50),
        ..Default::default()
    }
}

fn lcars_officers_by_id() -> &'static HashMap<String, LcarsOfficer> {
    static OFFICERS: OnceLock<HashMap<String, LcarsOfficer>> = OnceLock::new();
    OFFICERS.get_or_init(|| {
        let file = build_officer_model_file_default().expect("build officer model");
        index_lcars_officers_by_id(file.officers)
    })
}

fn resolve_crew(captain: &str, bridge: &[String], tier: u8) -> CrewConfiguration {
    let officers = lcars_officers_by_id();
    let opts = ResolveOptions {
        tier: Some(tier),
        officer_tiers: None,
        officer_levels: None,
    };
    resolve_crew_to_buff_set(captain, bridge, &[], officers, &opts).crew
}

fn setup_fight(
    crew: &CrewConfiguration,
    seed: u64,
    rounds: u32,
    attacker_ship: ShipType,
    defender_is_npc: bool,
    defender_is_player: bool,
) -> kobayashi::combat::PreCombatSetup {
    setup_fight_with_defender(
        crew,
        seed,
        rounds,
        attacker_ship,
        defender_is_npc,
        defender_is_player,
        shielded_defender(),
    )
}

fn setup_fight_with_defender(
    crew: &CrewConfiguration,
    seed: u64,
    rounds: u32,
    attacker_ship: ShipType,
    defender_is_npc: bool,
    defender_is_player: bool,
    defender: Combatant,
) -> kobayashi::combat::PreCombatSetup {
    build_combat_setup(
        &breaking_attacker(0.0),
        &defender,
        &sim_config(seed, rounds),
        crew,
        kobayashi::combat::OpponentFactionTag::Unknown,
        ShipType::Battleship,
        attacker_ship,
        defender_is_npc,
        defender_is_player,
        &CrewConfiguration::default(),
    )
}

#[test]
fn kuron_captain_resolves_combat_begin_shots_bonus() {
    let crew = resolve_crew("kuron-15cda2", &[], 1);
    let effects = active_effects_for_timing(&crew, TimingWindow::CombatBegin);
    assert!(
        effects.iter().any(|e| {
            matches!(
                e.effect,
                AbilityEffect::ShotsBonus {
                    chance,
                    bonus_pct: 1.0,
                    ..
                } if chance > 0.0
            )
        }),
        "Kuron captain should resolve AttackerWeaponRecharge as CombatBegin ShotsBonus: {:?}",
        effects
            .iter()
            .map(|e| (e.ability_name.clone(), e.effect))
            .collect::<Vec<_>>()
    );
}

/// "When the shield is depleted" is the own shield (canonical `ShieldsDepleted`); this test used to
/// expect the enemy's. The fight itself is covered in `officer_text_corrections`.
#[test]
fn uhura_captain_emits_defender_fire_delay_on_own_shield_break() {
    let crew = resolve_crew("uhura-ea117c", &[], 1);
    assert!(active_effects_for_timing(&crew, TimingWindow::ShieldBreak).is_empty());
    let own_break = active_effects_for_timing(&crew, TimingWindow::SelfShieldBreak);
    assert!(
        matches!(
            own_break.as_slice(),
            [e] if matches!(e.effect, AbilityEffect::DefenderFireDelay { delay_rounds: 1, .. })
        ),
        "{own_break:?}"
    );
}

#[test]
fn chang_bridge_compiles_enemy_delay_with_requires_critical() {
    let Ok(file) = build_officer_model_file_default() else {
        return;
    };
    let chang = file
        .officers
        .into_iter()
        .find(|o| o.id == "chang-ecc238")
        .expect("chang");
    let bridge = chang.bridge_ability.expect("bridge");
    let effect = bridge
        .effects
        .iter()
        .find(|e| e.tag.as_deref().is_some_and(|t| t.contains("enemy_delay")))
        .expect("reload effect");
    assert_eq!(effect.trigger.as_deref(), Some("on_critical"));
    let spec = lcars_effect_to_combat_effect_spec(
        effect,
        "test:chang:reload",
        "chang-ecc238",
        &bridge.name,
        Some(5),
        None,
    )
    .expect("compile");
    assert_eq!(spec.modifier, AbilityModifierSpec::DefenderFireDelay);
    let (_, compiled, _) = compile_officer_combat_spec(&spec).expect("runtime compile");
    match compiled {
        AbilityEffect::DefenderFireDelay {
            requires_critical, ..
        } => assert!(requires_critical),
        other => panic!("expected DefenderFireDelay, got {other:?}"),
    }
}

#[test]
fn chang_bridge_delay_on_crit_when_defender_hull_breach_active() {
    let crew = crew_with_defender_hull_breach(resolve_crew(
        "kirk-1323b6",
        &["chang-ecc238".to_string()],
        5,
    ));
    let mut saw_delay = false;
    for seed in 0..500_u64 {
        let mut setup = setup_fight(&crew, seed, 6, ShipType::Battleship, true, false);
        setup.attacker.crit_chance = 1.0;
        let result = simulate_combat_from_setup(&setup, seed);
        if delay_events(&result.events).iter().any(|e| {
            event_bool(e, "triggered")
                && (event_phase(e) == "attack" || event_phase(e) == "shield_break")
        }) {
            saw_delay = true;
            break;
        }
    }
    assert!(
        saw_delay,
        "Chang should delay defender fire on crit vs breached target when it procs"
    );
}

#[test]
fn kuron_captain_combat_start_shots_bonus_increases_damage() {
    let baseline = resolve_crew("kirk-1323b6", &[], 1);
    let with_kuron = resolve_crew("kuron-15cda2", &[], 1);
    let kuron_setup = setup_fight(&with_kuron, 0, 2, ShipType::Battleship, true, false);
    assert!(
        kuron_setup
            .combat_begin_filtered
            .iter()
            .any(|e| { matches!(e.effect, AbilityEffect::ShotsBonus { .. }) }),
        "Kuron should be active at combat_begin after setup"
    );

    let mut seed = 0_u64;
    let mut saw_proc = false;
    while seed < 500 {
        let base_setup = setup_fight(&baseline, seed, 2, ShipType::Battleship, true, false);
        let kuron_setup = setup_fight(&with_kuron, seed, 2, ShipType::Battleship, true, false);
        let base = simulate_combat_from_setup(&base_setup, seed);
        let kuron = simulate_combat_from_setup(&kuron_setup, seed);
        if shots_bonus_events(&kuron.events)
            .iter()
            .any(|e| event_phase(e) == "combat_begin" && event_bool(e, "triggered"))
        {
            saw_proc = true;
            assert!(
                kuron.total_damage >= base.total_damage,
                "seed {seed}: Kuron recharge should not reduce damage (base={}, kuron={})",
                base.total_damage,
                kuron.total_damage
            );
            break;
        }
        seed += 1;
    }
    assert!(
        saw_proc,
        "expected at least one Kuron combat_begin shots_bonus proc in 500 seeds"
    );
}

#[test]
fn vixis_captain_round_start_can_delay_defender_fire() {
    let crew = resolve_crew("vixis-9eec06", &[], 1);
    let mut saw_delay = false;
    for seed in 0..500_u64 {
        let setup = setup_fight(&crew, seed, 12, ShipType::Battleship, true, false);
        let result = simulate_combat_from_setup(&setup, seed);
        if delay_events(&result.events)
            .iter()
            .any(|e| event_bool(e, "triggered") && event_phase(e) == "round_start")
        {
            saw_delay = true;
            break;
        }
    }
    assert!(
        saw_delay,
        "Vixis round-start reload delay should proc at least once in 12 rounds across seeds"
    );
}

#[test]
fn pon_captain_compiles_enemy_delay_at_combat_begin() {
    let Ok(file) = build_officer_model_file_default() else {
        return;
    };
    let pon = file
        .officers
        .into_iter()
        .find(|o| o.id == "pon-a2ddd4")
        .expect("pon");
    let cap = pon.captain_ability.expect("captain");
    let effect = cap
        .effects
        .iter()
        .find(|e| e.tag.as_deref().is_some_and(|t| t.contains("enemy_delay")))
        .expect("reload");
    let spec = lcars_effect_to_combat_effect_spec(
        effect,
        "test:pon",
        "pon-a2ddd4",
        &cap.name,
        Some(3),
        None,
    )
    .expect("compile");
    assert_eq!(spec.modifier, AbilityModifierSpec::DefenderFireDelay);
    let (_, compiled, _) = compile_officer_combat_spec(&spec).expect("runtime");
    match compiled {
        AbilityEffect::DefenderFireDelay { delay_rounds, .. } => assert_eq!(delay_rounds, 3),
        other => panic!("expected DefenderFireDelay, got {other:?}"),
    }
}

#[test]
fn pon_self_defending_gate_stays_inactive_on_attack_path_for_player_delay() {
    let crew = resolve_crew("pon-a2ddd4", &[], 3);
    let delay = crew
        .seats
        .iter()
        .find(|seat| matches!(seat.ability.effect, AbilityEffect::DefenderFireDelay { .. }))
        .expect("Pon delay remains independently compilable");
    fn contains_defending_gate(condition: &AbilityCondition) -> bool {
        match condition {
            AbilityCondition::AttackerIsDefending => true,
            AbilityCondition::And(children) | AbilityCondition::Or(children) => {
                children.iter().any(contains_defending_gate)
            }
            AbilityCondition::Not(child) => contains_defending_gate(child),
            _ => false,
        }
    }
    assert!(
        delay
            .ability
            .condition
            .as_ref()
            .is_some_and(contains_defending_gate),
        "canonical SelfDefending must compile to an explicit AttackerIsDefending gate"
    );

    for seed in 0..300_u64 {
        let setup = setup_fight(&crew, seed, 6, ShipType::Explorer, false, true);
        let result = simulate_combat_from_setup(&setup, seed);
        assert!(
            !delay_events(&result.events)
                .iter()
                .any(|e| event_bool(e, "triggered") && event_phase(e) == "combat_begin"),
            "SelfDefending gate must not activate Pon's combat-begin delay on the attack path (seed={seed})"
        );
    }
}

#[test]
fn rom_captain_inactive_vs_npc_hostile_attacker() {
    let crew = resolve_crew("rom-621ae3", &[], 1);
    let setup = setup_fight(&crew, 42, 4, ShipType::Battleship, true, false);
    let result = simulate_combat_from_setup(&setup, 42);
    assert!(
        delay_events(&result.events).is_empty(),
        "Rom station/sentinel gates (EnemySentinel literal_false) block delay on default hostile attack"
    );
}

#[test]
fn pon_captain_inactive_vs_npc_hostile_attacker() {
    let crew = resolve_crew("pon-a2ddd4", &[], 3);
    let setup = setup_fight(&crew, 12_345, 3, ShipType::Explorer, true, false);
    let result = simulate_combat_from_setup(&setup, 12_345);
    assert!(
        delay_events(&result.events).is_empty(),
        "Pon gates (SelfDefending, EnemyPlayer) should block delay in default hostile attack sim"
    );
}

#[test]
fn rom_captain_compiles_one_round_combat_begin_delay() {
    let Ok(file) = build_officer_model_file_default() else {
        return;
    };
    let rom = file
        .officers
        .into_iter()
        .find(|o| o.id == "rom-621ae3")
        .expect("rom");
    let cap = rom.captain_ability.expect("captain");
    let effect = cap
        .effects
        .iter()
        .find(|e| e.tag.as_deref().is_some_and(|t| t.contains("enemy_delay")))
        .expect("reload");
    let spec = lcars_effect_to_combat_effect_spec(
        effect,
        "test:rom",
        "rom-621ae3",
        &cap.name,
        Some(1),
        None,
    )
    .expect("compile");
    match compile_officer_combat_spec(&spec).expect("runtime").1 {
        AbilityEffect::DefenderFireDelay { delay_rounds, .. } => assert_eq!(delay_rounds, 1),
        other => panic!("expected DefenderFireDelay, got {other:?}"),
    }
}

#[test]
fn ortegas_bridge_compiles_round_start_enemy_delay_from_canonical() {
    let Ok(file) = build_officer_model_file_default() else {
        return;
    };
    let ortegas = file
        .officers
        .into_iter()
        .find(|o| o.id == "strike-team-ortegas-d9df30")
        .expect("ortegas");
    let bridge = ortegas.bridge_ability.expect("bridge");
    let effect = bridge
        .effects
        .iter()
        .find(|e| e.tag.as_deref().is_some_and(|t| t.contains("enemy_delay")))
        .expect("reload");
    assert_eq!(
        effect.trigger.as_deref(),
        Some("on_round_start"),
        "canonical RoundStart → on_round_start (not on_attack)"
    );
    let spec = lcars_effect_to_combat_effect_spec(
        effect,
        "test:ortegas:reload",
        "strike-team-ortegas-d9df30",
        &bridge.name,
        Some(5),
        None,
    )
    .expect("compile");
    assert_eq!(spec.modifier, AbilityModifierSpec::DefenderFireDelay);
    let (_, compiled, _) = compile_officer_combat_spec(&spec).expect("runtime");
    match compiled {
        AbilityEffect::DefenderFireDelay { delay_rounds, .. } => assert_eq!(delay_rounds, 1),
        other => panic!("expected DefenderFireDelay, got {other:?}"),
    }
}

#[test]
fn ortegas_bridge_round_start_delay_vs_player_defender() {
    let crew = resolve_crew(
        "kirk-1323b6",
        &["strike-team-ortegas-d9df30".to_string()],
        5,
    );
    let mut saw_delay = false;
    for seed in 0..200_u64 {
        let setup = setup_fight(&crew, seed, 8, ShipType::Battleship, false, true);
        let result = simulate_combat_from_setup(&setup, seed);
        if delay_events(&result.events)
            .iter()
            .any(|e| event_bool(e, "triggered") && event_phase(e) == "round_start")
        {
            saw_delay = true;
            break;
        }
    }
    assert!(
        saw_delay,
        "Ortegas bridge reload should proc vs player defender on BB in some seeds"
    );
}

// ── Weapon-type dimension (ModuleKinetic gate) ──

fn typed_attacker(types: &[kobayashi::combat::WeaponType]) -> Combatant {
    let mut a = breaking_attacker(0.0);
    a.weapons = types
        .iter()
        .map(|&weapon_type| WeaponStats {
            attack: 2_500.0,
            shots: Some(1),
            weapon_type,
            ..Default::default()
        })
        .collect();
    a
}

fn total_damage_for(attacker: &Combatant, crew: &CrewConfiguration, seed: u64) -> f64 {
    let setup = build_combat_setup(
        attacker,
        &shielded_defender(),
        &sim_config(seed, 2),
        crew,
        kobayashi::combat::OpponentFactionTag::Unknown,
        ShipType::Battleship,
        ShipType::Battleship,
        true,
        false,
        &CrewConfiguration::default(),
    );
    simulate_combat_from_setup(&setup, seed).total_damage
}

#[test]
fn kuron_resolves_kinetic_only_weapon_scope() {
    let crew = resolve_crew("kuron-15cda2", &[], 1);
    let scoped = crew
        .seats
        .iter()
        .find(|s| matches!(s.ability.effect, AbilityEffect::ShotsBonus { .. }));
    let scoped = scoped.expect("Kuron ShotsBonus seat");
    assert_eq!(
        scoped.ability.weapon_scope,
        kobayashi::combat::WeaponTypeScope::KineticOnly,
        "canonical ModuleKinetic condition should stamp KineticOnly weapon scope"
    );
}

#[test]
fn kuron_recharge_is_noop_on_all_energy_ship() {
    use kobayashi::combat::WeaponType;
    let with_kuron = resolve_crew("kuron-15cda2", &[], 1);
    let empty = CrewConfiguration::default();
    let attacker = typed_attacker(&[WeaponType::Energy, WeaponType::Energy]);
    // Deterministic damage: crit/proc chances are zero, so the extra RNG draw from the
    // shots-bonus trigger cannot change per-shot outcomes.
    for seed in 0..16_u64 {
        assert_eq!(
            total_damage_for(&attacker, &with_kuron, seed),
            total_damage_for(&attacker, &empty, seed),
            "seed {seed}: kinetic-gated recharge must not boost an all-energy ship"
        );
    }
}

#[test]
fn kuron_recharge_boosts_only_kinetic_weapon_on_mixed_ship() {
    use kobayashi::combat::WeaponType;
    let with_kuron = resolve_crew("kuron-15cda2", &[], 1);
    let empty = CrewConfiguration::default();
    let mixed = typed_attacker(&[WeaponType::Kinetic, WeaponType::Energy]);
    let all_kinetic = typed_attacker(&[WeaponType::Kinetic, WeaponType::Kinetic]);
    let mut saw_proc = false;
    for seed in 0..200_u64 {
        let mixed_kuron = total_damage_for(&mixed, &with_kuron, seed);
        let mixed_base = total_damage_for(&mixed, &empty, seed);
        if mixed_kuron > mixed_base {
            saw_proc = true;
            let all_kinetic_kuron = total_damage_for(&all_kinetic, &with_kuron, seed);
            assert!(
                all_kinetic_kuron > mixed_kuron,
                "seed {seed}: all-kinetic ship should gain more from Kuron than mixed \
                 (all_kinetic={all_kinetic_kuron}, mixed={mixed_kuron})"
            );
            break;
        }
    }
    assert!(
        saw_proc,
        "expected Kuron proc to boost the mixed ship in some seed"
    );
}

#[test]
fn kuron_recharge_boosts_all_weapons_on_untyped_ship() {
    use kobayashi::combat::WeaponType;
    let with_kuron = resolve_crew("kuron-15cda2", &[], 1);
    let untyped = typed_attacker(&[WeaponType::Unknown, WeaponType::Unknown]);
    let all_kinetic = typed_attacker(&[WeaponType::Kinetic, WeaponType::Kinetic]);
    // Lenient fallback: untyped weapons match every scope, so an untyped ship behaves
    // exactly like an all-kinetic ship (pre-weapon-typing behavior preserved).
    for seed in 0..16_u64 {
        assert_eq!(
            total_damage_for(&untyped, &with_kuron, seed),
            total_damage_for(&all_kinetic, &with_kuron, seed),
            "seed {seed}: untyped weapons must match the kinetic scope leniently"
        );
    }
}

#[test]
fn fcm_data_shots_fires_in_captain_seat_vs_group_armadas_not_bridge_or_solo() {
    use kobayashi::combat::{EnemyType, EnemyTypes};

    let captain_crew = resolve_crew("fcm-data-3b9e4d", &[], 1);
    assert!(
        captain_crew.seats.iter().any(|s| {
            s.seat == CrewSeat::Captain
                && matches!(
                    s.ability.effect,
                    AbilityEffect::ShotsBonus {
                        chance,
                        bonus_pct,
                        ..
                    } if (chance - 1.0).abs() < 1e-9 && (bonus_pct - 0.4).abs() < 1e-9
                )
        }),
        "FCM Data in captain seat must emit ShotsBonus (+40% base): {:?}",
        captain_crew
            .seats
            .iter()
            .map(|s| (s.seat, s.ability.name.clone(), s.ability.effect))
            .collect::<Vec<_>>()
    );

    let bridge_crew = resolve_crew("uhura-ea117c", &["fcm-data-3b9e4d".to_string()], 1);
    assert!(
        bridge_crew
            .seats
            .iter()
            .all(|s| !matches!(s.ability.effect, AbilityEffect::ShotsBonus { .. })),
        "FCM Data in bridge seat must NOT emit captain ShotsBonus: {:?}",
        bridge_crew
            .seats
            .iter()
            .map(|s| (s.seat, s.ability.name.clone(), s.ability.effect))
            .collect::<Vec<_>>()
    );

    let run_armada = |crew: &CrewConfiguration, enemy_type: EnemyType| {
        let mut attacker = breaking_attacker(0.0);
        attacker.weapons = vec![WeaponStats {
            attack: 1_000.0,
            shots: Some(5),
            ..Default::default()
        }];
        let mut defender = shielded_defender();
        defender.shield_health = 0.0;
        defender.mitigation = 0.0;
        let config = SimulationConfig {
            rounds: 2,
            seed: 42,
            trace_mode: TraceMode::Events,
            defender_level: Some(50),
            engagement_enemy_types: EnemyTypes(vec![enemy_type]),
            ..Default::default()
        };
        let setup = build_combat_setup(
            &attacker,
            &defender,
            &config,
            crew,
            kobayashi::combat::OpponentFactionTag::Unknown,
            ShipType::Armada,
            ShipType::Battleship,
            true,
            false,
            &CrewConfiguration::default(),
        );
        simulate_combat_from_setup(&setup, config.seed).total_damage
    };

    let base_group = run_armada(&CrewConfiguration::default(), EnemyType::GroupArmadas);
    let fcm_group = run_armada(&captain_crew, EnemyType::GroupArmadas);
    let fcm_solo = run_armada(&captain_crew, EnemyType::SoloArmadas);
    let fcm_bridge_group = run_armada(&bridge_crew, EnemyType::GroupArmadas);

    assert!(
        fcm_group > base_group,
        "FCM Data captain must increase shots damage vs Group Armadas (fcm={fcm_group}, base={base_group})"
    );
    assert_eq!(
        fcm_solo, base_group,
        "FCM Data captain must stay inert vs Solo Armadas (solo={fcm_solo}, base={base_group})"
    );
    assert_eq!(
        fcm_bridge_group, base_group,
        "FCM Data on bridge must not grant captain ShotsBonus vs Group Armadas"
    );
}

#[test]
fn chang_per_weapon_reload_delay_matches_live_academy_drone_schedule() {
    use kobayashi::combat::WeaponFiringSchedule;

    // Mirror Enterprise-D (3 weapons: wu1/cd2 x6, wu2/cd2 x6, wu2/cd3 x2) vs
    // Academy Training Drone (2 weapons: wu1/cd1 x3, wu1/cd1 x1) with guaranteed Chang proc.
    let mut attacker = breaking_attacker(1.0);
    attacker.hull_health = 1_000_000.0;
    attacker.shield_health = 0.0;
    attacker.weapons = vec![
        WeaponStats {
            attack: 10.0,
            shots: Some(6),
            firing_schedule: Some(WeaponFiringSchedule {
                first_round: 1,
                interval_rounds: 2,
            }),
            ..Default::default()
        },
        WeaponStats {
            attack: 10.0,
            shots: Some(6),
            firing_schedule: Some(WeaponFiringSchedule {
                first_round: 2,
                interval_rounds: 2,
            }),
            ..Default::default()
        },
        WeaponStats {
            attack: 10.0,
            shots: Some(2),
            firing_schedule: Some(WeaponFiringSchedule {
                first_round: 2,
                interval_rounds: 3,
            }),
            ..Default::default()
        },
    ];

    let mut defender = shielded_defender();
    defender.hull_health = 10_000_000.0;
    defender.shield_health = 0.0;
    defender.weapons = vec![
        WeaponStats {
            attack: 100.0,
            shots: Some(3),
            firing_schedule: Some(WeaponFiringSchedule {
                first_round: 1,
                interval_rounds: 1,
            }),
            ..Default::default()
        },
        WeaponStats {
            attack: 200.0,
            shots: Some(1),
            firing_schedule: Some(WeaponFiringSchedule {
                first_round: 1,
                interval_rounds: 1,
            }),
            ..Default::default()
        },
    ];

    let crew = CrewConfiguration {
        seats: vec![
            CrewSeatContext {
                seat: CrewSeat::BelowDeck,
                ability: Ability {
                    weapon_scope: Default::default(),
                    name: "test_hb".into(),
                    class: AbilityClass::BelowDeck,
                    timing: TimingWindow::RoundStart,
                    boostable: false,
                    effect: AbilityEffect::HullBreach {
                        chance: 1.0,
                        duration_rounds: 10,
                        requires_critical: false,
                    },
                    condition: None,
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            },
            CrewSeatContext {
                seat: CrewSeat::Bridge,
                ability: Ability {
                    weapon_scope: Default::default(),
                    name: "chang_guaranteed".into(),
                    class: AbilityClass::BridgeAbility,
                    timing: TimingWindow::AttackPhase,
                    boostable: false,
                    effect: AbilityEffect::DefenderFireDelay {
                        chance: 1.0,
                        delay_rounds: 1,
                        requires_critical: true,
                    },
                    condition: Some(AbilityCondition::DefenderHullBreach),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            },
        ],
    };

    let setup = build_combat_setup(
        &attacker,
        &defender,
        &sim_config(42, 8),
        &crew,
        kobayashi::combat::OpponentFactionTag::Unknown,
        ShipType::Interceptor,
        ShipType::Explorer,
        true,
        false,
        &CrewConfiguration::default(),
    );
    let result = simulate_combat_from_setup(&setup, 42);

    // At most 1 Chang proc per attacker weapon volley (11 volleys across 8 rounds:
    // p1: R1,R3,R5,R7; p2: R2,R4,R6,R8; p3: R2,R5,R8 -> 11 total, not 52).
    let triggered_delays: Vec<u32> = delay_events(&result.events)
        .into_iter()
        .filter(|e| event_bool(e, "triggered"))
        .map(|e| e.round_index)
        .collect();
    assert_eq!(
        triggered_delays,
        vec![1, 2, 2, 3, 4, 5, 5, 6, 7, 8, 8],
        "expected exactly one Chang trigger per firing attacker weapon volley"
    );

    // Exact firing rounds per defender weapon verified against live Academy Training Drone logs:
    // w0 (3 shots): fires R1, R2, R3, R5, R6, R8 (skips R4, R7 -> 18 shots)
    // w1 (1 shot):  fires R1, R3, R6, R8 (skips R2, R4, R5, R7 -> 4 shots)
    let mut w0_rounds = std::collections::BTreeSet::new();
    let mut w1_rounds = std::collections::BTreeSet::new();
    let mut total_counter_shots = 0_usize;
    for ev in &result.events {
        if ev.event_type == "mitigation_calc" && ev.phase == "counter" {
            total_counter_shots += 1;
            match ev.weapon_index {
                Some(0) => {
                    w0_rounds.insert(ev.round_index);
                }
                Some(1) => {
                    w1_rounds.insert(ev.round_index);
                }
                other => panic!("unexpected counter weapon_index: {other:?}"),
            }
        }
    }
    assert_eq!(
        w0_rounds.into_iter().collect::<Vec<_>>(),
        vec![1, 2, 3, 5, 6, 8]
    );
    assert_eq!(w1_rounds.into_iter().collect::<Vec<_>>(), vec![1, 3, 6, 8]);
    assert_eq!(total_counter_shots, 22);
}

#[test]
fn pike_scales_chang_defender_fire_delay_chance() {
    let mut crew = resolve_crew("pike-1e7d0d", &["chang-ecc238".to_string()], 5);
    // Rank-5 Chang has 0.50 chance; Pike +40% bridge effectiveness boosts to 0.70.
    kobayashi::combat::abilities::scale_crew_bridge_ability_effects(&mut crew, 0.4);
    let chang_chance = crew
        .seats
        .iter()
        .find_map(|s| match s.ability.effect {
            AbilityEffect::DefenderFireDelay { chance, .. } => Some(chance),
            _ => None,
        })
        .expect("Chang DefenderFireDelay seat");
    assert!(
        (chang_chance - 0.70).abs() < 1e-9,
        "expected Pike +40% to scale Chang chance 0.50 -> 0.70, got {chang_chance}"
    );
}
