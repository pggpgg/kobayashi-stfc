//! Officers whose modeled effect used to contradict their published ability text.
//!
//! Each test resolves the officer from the production catalog and reads the outcome of a fight, so
//! it covers the canonical row, the mapping, the compile rules and the engine together.

use std::collections::HashMap;
use std::sync::OnceLock;

use kobayashi::combat::{
    build_combat_setup, simulate_combat_from_setup, Ability, AbilityClass, AbilityEffect,
    AttackerStats, Combatant, CrewConfiguration, CrewSeat, CrewSeatContext, DefenderStats,
    EnemyType, EnemyTypes, HostileMitigationParams, OpponentFactionTag, ShipType, SimulationConfig,
    SimulationResult, TimingWindow, TraceMode, WeaponStats, WeaponType,
};
use kobayashi::lcars::{
    build_officer_model_file_default, index_lcars_officers_by_id, resolve_crew_to_buff_set,
    LcarsOfficer, ResolveOptions,
};

/// Every raw defense and piercing stat on both ships, before bonuses.
const RAW: f64 = 1000.0;

fn officers() -> &'static HashMap<String, LcarsOfficer> {
    static OFFICERS: OnceLock<HashMap<String, LcarsOfficer>> = OnceLock::new();
    OFFICERS.get_or_init(|| {
        index_lcars_officers_by_id(build_officer_model_file_default().unwrap().officers)
    })
}

fn resolve(captain: &str, bridge: &[&str], below: &[&str]) -> CrewConfiguration {
    let ids = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
    let crew = resolve_crew_to_buff_set(
        captain,
        &ids(bridge),
        &ids(below),
        officers(),
        &ResolveOptions {
            tier: Some(5),
            officer_tiers: None,
            officer_levels: None,
        },
    )
    .crew;
    assert!(!crew.seats.is_empty(), "no combat seat resolved");
    crew
}

/// Captain maneuver at its base value (no bridge, so no synergy).
fn captain(id: &str) -> CrewConfiguration {
    resolve(id, &[], &[])
}

/// Bridge ability at rank 5.
fn bridge(id: &str) -> CrewConfiguration {
    resolve("", &[id], &[])
}

fn seat(timing: TimingWindow, effect: AbilityEffect) -> CrewSeatContext {
    CrewSeatContext::legacy(
        CrewSeat::BelowDeck,
        Ability {
            name: "test_source".into(),
            class: AbilityClass::BelowDeck,
            timing,
            boostable: false,
            effect,
            condition: None,
            weapon_scope: Default::default(),
        },
        false,
    )
}

fn hull_breach(timing: TimingWindow) -> CrewSeatContext {
    seat(
        timing,
        AbilityEffect::HullBreach {
            chance: 1.0,
            duration_rounds: 20,
            requires_critical: false,
        },
    )
}

struct Scene {
    own_ship: ShipType,
    enemy_ship: ShipType,
    engagement: EnemyType,
    enemy_faction: i64,
    own_ship_id: &'static str,
    own_shield: f64,
    enemy_shield: f64,
    own_weapons: Vec<WeaponStats>,
    enemy_weapons: Vec<WeaponStats>,
    enemy_isolytic_damage: f64,
    enemy_crew: Vec<CrewSeatContext>,
    rounds: u32,
    seed: u64,
}

fn weapon(attack: f64) -> WeaponStats {
    WeaponStats {
        attack,
        shots: Some(1),
        ..Default::default()
    }
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            own_ship: ShipType::Explorer,
            enemy_ship: ShipType::Explorer,
            engagement: EnemyType::RedMovingSpace,
            enemy_faction: 0,
            own_ship_id: "test_ship",
            own_shield: 0.0,
            enemy_shield: 0.0,
            own_weapons: vec![weapon(100.0)],
            enemy_weapons: vec![weapon(100.0)],
            enemy_isolytic_damage: 0.0,
            enemy_crew: Vec::new(),
            rounds: 6,
            seed: 1,
        }
    }
}

impl Scene {
    fn ship(id: &str, shield: f64, weapons: &[WeaponStats], isolytic_damage: f64) -> Combatant {
        Combatant {
            id: id.into(),
            attack: 100.0,
            crit_multiplier: 1.5,
            hull_health: 1e9,
            shield_health: shield,
            weapons: weapons.to_vec(),
            isolytic_damage,
            hostile_mitigation_params: Some(HostileMitigationParams {
                round_native_defense_stats: false,
                defender_stats: DefenderStats {
                    armor: RAW,
                    shield_deflection: RAW,
                    dodge: RAW,
                },
                weapon_pierce_defender_stats: None,
                base_attacker_stats: AttackerStats {
                    armor_piercing: RAW,
                    shield_piercing: RAW,
                    accuracy: RAW,
                },
                profile_piercing_fractions: None,
                base_attacker_weapon_stats: Vec::new(),
                ship_type: ShipType::Explorer,
                mystery_mitigation_factor: 0.0,
                floor: 0.0,
                ceiling: 1.0,
            }),
            ..Default::default()
        }
    }

    fn fight(&self, crew: &CrewConfiguration) -> SimulationResult {
        let config = SimulationConfig {
            rounds: self.rounds,
            seed: self.seed,
            trace_mode: TraceMode::Events,
            defender_hull_faction_id: self.enemy_faction,
            engagement_enemy_types: EnemyTypes::single(self.engagement),
            defender_level: Some(50),
            ..Default::default()
        };
        let setup = build_combat_setup(
            &Self::ship(self.own_ship_id, self.own_shield, &self.own_weapons, 0.0),
            &Self::ship(
                "enemy",
                self.enemy_shield,
                &self.enemy_weapons,
                self.enemy_isolytic_damage,
            ),
            &config,
            crew,
            OpponentFactionTag::Unknown,
            self.enemy_ship,
            self.own_ship,
            true,
            false,
            &CrewConfiguration {
                seats: self.enemy_crew.clone(),
            },
        );
        simulate_combat_from_setup(&setup, self.seed)
    }
}

/// `key` of every matching event, as `(round, value)` in fight order.
fn values(result: &SimulationResult, event: &str, phase: &str, key: &str) -> Vec<(u32, f64)> {
    result
        .events
        .iter()
        .filter(|e| e.event_type == event && e.phase == phase)
        .filter_map(|e| Some((e.round_index, e.values.get(key)?.as_f64()?)))
        .collect()
}

/// Own raw stat seen by the enemy's shot, first shot of each round.
fn own_stat(result: &SimulationResult, key: &str) -> Vec<f64> {
    first_per_round(values(result, "mitigation_calc", "counter", key))
}

/// Own piercing stat (or enemy defense, inverted) seen by the first own shot of each round:
/// the trace has `enemy defense / own piercing`.
fn piercing_ratio(result: &SimulationResult, key: &str) -> Vec<f64> {
    first_per_round(values(result, "mitigation_calc", "defense", key))
}

fn first_per_round(rows: Vec<(u32, f64)>) -> Vec<f64> {
    let mut seen = 0;
    rows.into_iter()
        .filter(|&(round, _)| {
            let first = round > seen;
            seen = seen.max(round);
            first
        })
        .map(|(_, value)| value)
        .collect()
}

fn shots_per_round(result: &SimulationResult) -> Vec<usize> {
    (1..=result.rounds_simulated)
        .map(|round| {
            result
                .events
                .iter()
                .filter(|e| {
                    e.round_index == round
                        && e.event_type == "crit_resolution"
                        && e.phase == "attack"
                })
                .count()
        })
        .collect()
}

#[track_caller]
fn assert_close(actual: &[f64], expected: &[f64]) {
    assert_eq!(actual.len(), expected.len(), "{actual:?} vs {expected:?}");
    for (a, e) in actual.iter().zip(expected) {
        assert!((a - e).abs() < 1e-5, "{actual:?} vs {expected:?}");
    }
}

// ---- One raw stat, one shared percentage pool -------------------------------------------------

/// "Increases the Dodge of the ship by 40% if the ship is an Interceptor" raises raw Dodge. It used
/// to resolve to a negative dodge change.
#[test]
fn woteln_raises_raw_dodge_on_interceptors_only() {
    let woteln = bridge("woteln-c67650");
    for (own_ship, dodge) in [(ShipType::Interceptor, 1400.0), (ShipType::Battleship, RAW)] {
        let result = Scene {
            own_ship,
            rounds: 2,
            ..Default::default()
        }
        .fight(&woteln);
        assert_close(&own_stat(&result, "effective_dodge"), &[dodge; 2]);
        assert_close(&own_stat(&result, "effective_armor"), &[RAW; 2]);
    }
}

/// Javaid's percentages raise one raw stat each. The Armor bonus used to add 40 points of final
/// mitigation instead.
#[test]
fn javaid_raises_raw_shield_piercing_and_raw_armor() {
    let result = Scene::default().fight(&captain("javaid-fdff59"));
    assert_close(&piercing_ratio(&result, "shield_ratio"), &[1.0 / 1.2; 6]);
    assert_close(&piercing_ratio(&result, "armor_ratio"), &[1.0; 6]);

    let officer = bridge("javaid-fdff59");
    for (own_ship, armor) in [(ShipType::Battleship, 1400.0), (ShipType::Explorer, RAW)] {
        let result = Scene {
            own_ship,
            ..Default::default()
        }
        .fight(&officer);
        assert_close(&own_stat(&result, "effective_armor"), &[armor; 6]);
        assert_close(&own_stat(&result, "mitigation_additive_bonus"), &[0.0; 6]);
    }
}

/// Uhura "increases the Accuracy of the ship" once; Spock does so "at the start of each round".
#[test]
fn uhura_accuracy_is_constant_and_spock_accuracy_stacks() {
    let uhura = Scene::default().fight(&bridge("uhura-ea117c"));
    assert_close(&piercing_ratio(&uhura, "dodge_ratio"), &[1.0 / 1.8; 6]);

    let spock = Scene::default().fight(&captain("spock-c04738"));
    let expected: Vec<f64> = (1..=6).map(|n| 1.0 / (1.0 + 0.15 * n as f64)).collect();
    assert_close(&piercing_ratio(&spock, "dodge_ratio"), &expected);
}

/// Qa'Ug gains Accuracy at every round start on which the own ship has a Hull Breach.
#[test]
fn qa_ug_accuracy_stacks_only_while_own_ship_is_breached() {
    let qa_ug = bridge("qa-ug-a165bf");
    let healthy = Scene::default().fight(&qa_ug);
    assert_close(&piercing_ratio(&healthy, "dodge_ratio"), &[1.0; 6]);

    // The enemy's first volley opens the breach, so the first grant is at the start of round 2.
    let breached = Scene {
        enemy_crew: vec![hull_breach(TimingWindow::AttackPhase)],
        ..Default::default()
    }
    .fight(&qa_ug);
    let expected: Vec<f64> = (0..6).map(|n| 1.0 / (1.0 + 0.7 * n as f64)).collect();
    assert_close(&piercing_ratio(&breached, "dodge_ratio"), &expected);
}

/// Mara: "at the end of each round, if the opponent has a Hull Breach, decreases its Dodge".
#[test]
fn mara_removes_enemy_dodge_after_each_breached_round() {
    let mara = bridge("mara-bd3ca6");
    let dodge_over_accuracy = |crew: &CrewConfiguration, enemy_ship, engagement| {
        let result = Scene {
            enemy_ship,
            engagement,
            rounds: 4,
            ..Default::default()
        }
        .fight(crew);
        assert_close(&piercing_ratio(&result, "armor_ratio"), &[1.0; 4]);
        piercing_ratio(&result, "dodge_ratio")
    };
    let hostile = (ShipType::Explorer, EnemyType::RedMovingSpace);
    assert_close(&dodge_over_accuracy(&mara, hostile.0, hostile.1), &[1.0; 4]);

    let mut breaching = mara.clone();
    breaching.seats.push(hull_breach(TimingWindow::RoundStart));
    // Three grants of 40% would pass 100%; raw Dodge stops at zero.
    assert_close(
        &dodge_over_accuracy(&breaching, hostile.0, hostile.1),
        &[1.0, 0.6, 0.2, 0.0],
    );
    assert_close(
        &dodge_over_accuracy(&breaching, ShipType::Armada, EnemyType::GroupArmadas),
        &[1.0; 4],
    );
}

// ---- Shield breaks --------------------------------------------------------------------------

/// Damage dealt by own weapons in each round.
fn weapon_damage(result: &SimulationResult) -> Vec<f64> {
    (1..=result.rounds_simulated)
        .map(|round| {
            values(result, "damage_application", "damage", "damage_after_apex")
                .into_iter()
                .filter(|&(r, _)| r == round)
                .map(|(_, damage)| damage)
                .sum()
        })
        .collect()
}

/// Kerla: "when the shield is depleted, increases the Dodge" for the rest of the fight.
#[test]
fn kerla_dodge_starts_once_own_shields_are_depleted() {
    let kerla = captain("kerla-6cdf45");
    let dodge = |own_shield| {
        let result = Scene {
            own_shield,
            ..Default::default()
        }
        .fight(&kerla);
        own_stat(&result, "effective_dodge")
    };
    assert_close(&dodge(1e9), &[RAW; 6]);
    // One enemy volley empties a 1-point shield in round 1; the bonus is in place from round 2.
    assert_close(&dodge(1.0), &[RAW, 1500.0, 1500.0, 1500.0, 1500.0, 1500.0]);
}

/// Harry Mudd reacts to the own shields, Yan'Agh to the enemy's. Both used to grant nothing.
#[test]
fn shield_break_damage_bonuses_last_and_follow_the_right_ship() {
    let none = CrewConfiguration::default();
    for (crew, own_break_factor, enemy_break_factor) in [
        // +400% / +10% weapon damage
        (bridge("mudd-32546a"), 5.0, 1.0),
        (captain("yan-agh-dd8637"), 1.0, 1.1),
    ] {
        for (own_shield, enemy_shield, factor) in [
            (1.0, 1e9, own_break_factor),
            (1e9, 1.0, enemy_break_factor),
            (1e9, 1e9, 1.0),
        ] {
            let scene = Scene {
                own_shield,
                enemy_shield,
                ..Default::default()
            };
            let base = weapon_damage(&scene.fight(&none));
            let with = weapon_damage(&scene.fight(&crew));
            assert!(base.iter().all(|d| *d > 0.0), "{base:?}");
            let ratio: Vec<f64> = with.iter().zip(&base).map(|(w, b)| w / b).collect();
            assert_close(&ratio, &[1.0, factor, factor, factor, factor, factor]);
        }
    }
}

// ---- Morale lasts as many rounds as the text says ---------------------------------------------

/// Morale raises own Accuracy by 10%, which shows in the enemy-dodge ratio.
fn morale_active(result: &SimulationResult) -> Vec<bool> {
    piercing_ratio(result, "dodge_ratio")
        .into_iter()
        .map(|ratio| ratio < 0.95)
        .collect()
}

fn morale_rolls(result: &SimulationResult, phase: &str) -> Vec<(u32, bool)> {
    result
        .events
        .iter()
        .filter(|e| e.event_type == "morale_activation" && e.phase == phase)
        .map(|e| (e.round_index, e.values["triggered"].as_bool().unwrap()))
        .collect()
}

/// Kirk (2 rounds) and Alexander Marcus (3 rounds) roll every round; each success keeps Morale up
/// for its full duration even if the following rolls fail.
#[test]
fn round_start_morale_lasts_for_its_declared_rounds() {
    for (crew, lasts, enemy_weakened) in [
        (bridge("kirk-1323b6"), 2, false),
        (captain("marcus-073931"), 3, true),
    ] {
        let mut carried = 0;
        for seed in 0..200 {
            let mut scene = Scene {
                seed,
                ..Default::default()
            };
            if enemy_weakened {
                // Marcus needs the opponent under 80% hull, which takes a few volleys here.
                scene.own_weapons = vec![weapon(3e8)];
            }
            let result = scene.fight(&crew);
            let active = morale_active(&result);
            let rolls = morale_rolls(&result, "round_start");
            for (i, &is_active) in active.iter().enumerate() {
                let round = i as u32 + 1;
                let recent = |back: u32| {
                    round > back
                        && rolls
                            .iter()
                            .any(|&(r, triggered)| r == round - back && triggered)
                };
                assert_eq!(
                    is_active,
                    (0..lasts).any(recent),
                    "seed {seed} round {round}: {rolls:?} {active:?}"
                );
                carried += usize::from(is_active && !recent(0));
            }
        }
        assert!(carried > 0, "no seed carried Morale through a failed roll");
    }
}

/// Arkady rolls once, when the own shields are depleted, and Morale then lasts three rounds.
#[test]
fn arkady_morale_rolls_once_at_the_shield_break() {
    let arkady = captain("arkady-94c81b");
    let mut successes = 0;
    for seed in 0..200 {
        let result = Scene {
            own_shield: 1.0,
            seed,
            ..Default::default()
        }
        .fight(&arkady);
        assert!(morale_rolls(&result, "round_start").is_empty());
        let rolls = morale_rolls(&result, "self_shield_break");
        assert_eq!(rolls.len(), 1, "one roll per break");
        let (round, triggered) = rolls[0];
        assert_eq!(round, 1);
        // The shields fall to the enemy volley, after the own shots of round 1.
        let expected = [false, triggered, triggered, false, false, false];
        assert_eq!(morale_active(&result), expected);
        successes += u32::from(triggered);
    }
    assert!(
        (70..130).contains(&successes),
        "50% chance: {successes}/200"
    );
}

// ---- Weapon delays --------------------------------------------------------------------------

/// Rounds in which a triggered delay event was recorded, with its length.
fn delays(result: &SimulationResult, phase: &str) -> Vec<(u32, f64)> {
    result
        .events
        .iter()
        .filter(|e| e.event_type == "defender_fire_delay_trigger" && e.phase == phase)
        .filter(|e| e.values["triggered"].as_bool() == Some(true))
        .map(|e| (e.round_index, e.values["delay_rounds"].as_f64().unwrap()))
        .collect()
}

/// Vixis: "at the beginning of each round … delaying the opponent Weapon Fire by one round". The
/// delay used to last two rounds and could only happen in the first two.
#[test]
fn vixis_delays_by_one_round_in_any_round() {
    let vixis = captain("vixis-9eec06");
    let mut rounds = std::collections::BTreeSet::new();
    for seed in 0..400 {
        let result = Scene {
            seed,
            ..Default::default()
        }
        .fight(&vixis);
        for (round, length) in delays(&result, "round_start") {
            assert_eq!(length, 1.0);
            rounds.insert(round);
        }
    }
    assert_eq!(rounds.into_iter().collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
}

/// Chang: every critical hit on a breached target can delay it, not only those of round 1.
#[test]
fn chang_delays_breached_targets_in_any_round() {
    let mut chang = bridge("chang-ecc238");
    chang.seats.push(hull_breach(TimingWindow::RoundStart));
    chang.seats.push(seat(
        TimingWindow::CombatBegin,
        AbilityEffect::CritChanceBonus(1.0),
    ));
    let mut rounds = std::collections::BTreeSet::new();
    for seed in 0..100 {
        let result = Scene {
            seed,
            ..Default::default()
        }
        .fight(&chang);
        rounds.extend(
            delays(&result, "attack")
                .into_iter()
                .map(|(round, _)| round),
        );
    }
    assert_eq!(rounds.into_iter().collect::<Vec<_>>(), [1, 2, 3, 4, 5, 6]);
}

/// Uhura: "when the shield is depleted, … delaying the next opponent weapon fire by one Round".
#[test]
fn uhura_delays_one_round_when_own_shields_break() {
    let uhura = captain("uhura-ea117c");
    let mut successes = 0;
    for seed in 0..100 {
        let own_break = Scene {
            own_shield: 1.0,
            enemy_shield: 1e9,
            seed,
            ..Default::default()
        }
        .fight(&uhura);
        for (round, length) in delays(&own_break, "self_shield_break") {
            assert_eq!((round, length), (1, 1.0));
            let volleys: Vec<u32> = values(&own_break, "mitigation_calc", "counter", "mitigation")
                .into_iter()
                .map(|(round, _)| round)
                .collect();
            assert_eq!(volleys, [1, 3, 4, 5, 6], "round 2 volley is skipped");
            successes += 1;
        }
        let enemy_break = Scene {
            own_shield: 1e9,
            enemy_shield: 1.0,
            seed,
            ..Default::default()
        }
        .fight(&uhura);
        assert!(delays(&enemy_break, "shield_break").is_empty());
        assert!(delays(&enemy_break, "self_shield_break").is_empty());
    }
    assert!((30..70).contains(&successes), "50% chance: {successes}/100");
}

// ---- Shots ----------------------------------------------------------------------------------

/// Chakotay "increases the number of shots of your ship's weapons by 40% versus Armadas" with no
/// time limit; the bonus used to stop after round 2.
#[test]
fn chakotay_shots_last_the_whole_armada_fight() {
    let chakotay = captain("chakotay-a1f5df");
    let ten_shots = WeaponStats {
        shots: Some(10),
        ..weapon(100.0)
    };
    for (enemy_ship, engagement, shots) in [
        (ShipType::Armada, EnemyType::GroupArmadas, 14),
        (ShipType::Armada, EnemyType::SoloArmadas, 14),
        (ShipType::Explorer, EnemyType::RedMovingSpace, 10),
    ] {
        let result = Scene {
            enemy_ship,
            engagement,
            own_weapons: vec![ten_shots.clone()],
            ..Default::default()
        }
        .fight(&chakotay);
        assert_eq!(shots_per_round(&result), [shots; 6]);
    }
}

/// `ShotsPerAttack` with operation `Add` grants whole shots to every weapon. It used to be read as
/// a percentage, so a 3-shot weapon got +500% (15 shots) from Jaylah instead of +5.
#[test]
fn added_shots_are_whole_shots_per_weapon() {
    let weapons = vec![
        WeaponStats {
            shots: Some(3),
            ..weapon(100.0)
        },
        weapon(100.0),
    ];
    let jaylah = Scene {
        own_ship_id: "uss_franklin",
        enemy_faction: 2489857622, // Swarm
        own_weapons: weapons.clone(),
        ..Default::default()
    }
    .fight(&bridge("jaylah-857412"));
    assert_eq!(shots_per_round(&jaylah), [4 + 2 * 5; 6]);

    // Seven Of Eleven: 20% chance at combat start for +2 shots, kept for the whole fight.
    let seven = captain("seven-of-eleven-e45727");
    let mut successes = 0;
    for seed in 0..200 {
        let result = Scene {
            enemy_faction: 2943562711,
            own_weapons: weapons.clone(),
            seed,
            ..Default::default()
        }
        .fight(&seven);
        let shots = shots_per_round(&result);
        assert!(shots == [4; 6] || shots == [4 + 2 * 2; 6], "{shots:?}");
        successes += u32::from(shots[0] == 8);
    }
    assert!((20..65).contains(&successes), "20% chance: {successes}/200");
}

// ---- Conditions and stat names ---------------------------------------------------------------

/// Azetbur: "when hitting the enemy with a Kinetic weapon attack … Hull Breach for 2 rounds".
#[test]
fn azetbur_breaches_with_kinetic_weapons_only() {
    let azetbur = captain("azetbur-7eff22");
    for (weapon_type, can_breach) in [(WeaponType::Kinetic, true), (WeaponType::Energy, false)] {
        let breaches: usize = (0..60)
            .map(|seed| {
                Scene {
                    own_weapons: vec![WeaponStats {
                        weapon_type,
                        ..weapon(100.0)
                    }],
                    seed,
                    ..Default::default()
                }
                .fight(&azetbur)
                .events
                .iter()
                .filter(|e| {
                    e.event_type == "hull_breach_trigger"
                        && e.values["triggered"].as_bool() == Some(true)
                })
                .count()
            })
            .sum();
        assert_eq!(breaches > 0, can_breach, "{weapon_type:?}: {breaches}");
    }
}

fn seat_effects(crew: &CrewConfiguration) -> Vec<AbilityEffect> {
    crew.seats.iter().map(|s| s.ability.effect).collect()
}

/// These texts name Isolytic *Cascade* Damage, which multiplies total damage.
#[test]
fn cascade_texts_grant_cascade_damage() {
    for (id, value) in [("v-ger-ilia-25aa9f", 0.15), ("female-spock-c21a12", 30.0)] {
        assert_eq!(
            seat_effects(&bridge(id)),
            [AbilityEffect::IsolyticCascadeDamageBonus(value)],
            "{id}"
        );
    }
}

/// Zefram Cochrane's cascade bonus is "against Group Armadas"; solo armadas do not count.
#[test]
fn cochrane_cascade_needs_a_group_armada() {
    let cochrane = bridge("zefram-cochrane-f8a1c2");
    let damage = |engagement| {
        Scene {
            enemy_ship: ShipType::Armada,
            engagement,
            ..Default::default()
        }
        .fight(&cochrane)
        .total_damage
    };
    let solo = damage(EnemyType::SoloArmadas);
    let none = Scene {
        enemy_ship: ShipType::Armada,
        engagement: EnemyType::SoloArmadas,
        ..Default::default()
    }
    .fight(&CrewConfiguration::default())
    .total_damage;
    assert_eq!(solo, none);
    assert!(damage(EnemyType::GroupArmadas) > solo);
}

/// SNW Pelia "reduces Isolytic Damage received": 20 points off the enemy's isolytic percentage. She
/// used to add 0.2 to own Isolytic Defense, a division that hardly matters at this scale.
#[test]
fn snw_pelia_reduces_isolytic_damage_received() {
    let pelia = bridge("snw-pelia-9d33f1");
    let hull_lost = |crew: &CrewConfiguration, isolytic, enemy_ship, engagement| {
        1e9 - Scene {
            enemy_isolytic_damage: isolytic,
            enemy_ship,
            engagement,
            ..Default::default()
        }
        .fight(crew)
        .attacker_hull_remaining
    };
    let none = CrewConfiguration::default();
    let hostile = (ShipType::Explorer, EnemyType::RedMovingSpace);
    let armada = (ShipType::Armada, EnemyType::GroupArmadas);
    // 50% isolytic with Pelia equals 30% without.
    assert_close(
        &[hull_lost(&pelia, 0.5, hostile.0, hostile.1)],
        &[hull_lost(&none, 0.3, hostile.0, hostile.1)],
    );
    // A weaker source cannot go below zero.
    assert_close(
        &[hull_lost(&pelia, 0.1, hostile.0, hostile.1)],
        &[hull_lost(&none, 0.0, hostile.0, hostile.1)],
    );
    assert_close(
        &[hull_lost(&pelia, 0.5, armada.0, armada.1)],
        &[hull_lost(&none, 0.5, armada.0, armada.1)],
    );
}

/// Masriad Vael: "when hit by an Armada or Hostile, increases Critical Hit chance by 12% for 4
/// rounds", once per attack.
#[test]
fn masriad_vael_crit_chance_grows_with_each_hostile_attack() {
    let masriad = resolve("", &[], &["masriad-vael-50cf64"]);
    let crit_chance = |enemy_weapons: Vec<WeaponStats>| {
        let result = Scene {
            enemy_weapons,
            rounds: 7,
            ..Default::default()
        }
        .fight(&masriad);
        first_per_round(values(
            &result,
            "crit_resolution",
            "attack",
            "effective_crit_chance",
        ))
    };
    // One attack per round: grants of rounds 1-4 overlap in round 5, then the oldest expires.
    let one = crit_chance(vec![weapon(100.0)]);
    let step = 0.12;
    assert_close(&one[..4], &[0.0, step, 2.0 * step, 3.0 * step]);
    assert_close(&one[4..], &[one[4]; 3]);
    // A multi-shot weapon still counts once per attack.
    let burst = crit_chance(vec![WeaponStats {
        shots: Some(4),
        ..weapon(100.0)
    }]);
    assert_close(&burst, &one);
}
