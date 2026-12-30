//! Serene Squall ship, research and target gates. See docs/TRANSOGEN.md.
//! Black Flag is a post-fight reward. Transogen Haul only affects mining.
use std::collections::HashMap;
use std::sync::LazyLock;

use crate::combat::{
    Ability, AbilityClass, AbilityEffect, CombatGameContext, CrewSeat, CrewSeatContext, EnemyType,
    OpponentKind, TimingWindow, NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use crate::data::hostile::HostileRecord;
use crate::data::import::{GlobalBuffEntry, ResearchEntry};
use crate::data::officer_eligibility::ResolvedCombatContext;
use crate::data::ship::ShipRecord;

pub(crate) const SQUALL: &str = "serene_squall";
const AUTOMATED_DEFENSES: &str = "squall_automated_defenses";
const MANIPULATOR: u64 = 2_810_892_605;

// Both percent-formatted curves are fractions of base. Apex is a flat rating.
// The research files have padded levels beyond each project's 18 ranks.
fn curve(raw: &str, key: &str, id: i64, percent: bool, ranks: usize) -> Vec<f64> {
    let parse = || {
        let source: serde_json::Value = serde_json::from_str(raw).ok()?;
        let row = source[key]
            .as_array()?
            .iter()
            .find(|r| r["id"] == id && r["show_percentage"] == percent)?;
        row["values"]
            .as_array()?
            .get(..ranks)?
            .iter()
            .map(|v| {
                let value = v["value"].as_f64()?;
                (v["chance"].as_f64()? == 1.0 && value.is_finite() && value >= 0.0).then_some(value)
            })
            .collect::<Option<Vec<_>>>()
    };
    parse().unwrap_or_else(|| {
        tracing::warn!(id, "Skipping unsupported Serene Squall curve");
        Vec::new()
    })
}

static BLACK_FLAG: LazyLock<Vec<f64>> = LazyLock::new(|| {
    curve(
        include_str!("../../data/upstream/data-stfc-space/ships/697653604.json"),
        "ability",
        2_520_552_521,
        true,
        90,
    )
});

pub(super) fn black_flag(
    ship: Option<&ShipRecord>,
    level: Option<u32>,
    target: Option<&HostileRecord>,
) -> f64 {
    if ship.is_none_or(|s| s.id != SQUALL)
        || !target.is_some_and(|h| h.is_transogen_chaser() && h.loca_id == Some(80_103))
    {
        return 0.0;
    }
    level
        .unwrap_or(1)
        .checked_sub(1)
        .and_then(|i| BLACK_FLAG.get(i as usize))
        .copied()
        .unwrap_or_default()
}

/// Keep unrelated cargo at its own multiplier even for mixed drop tables.
pub(super) fn loot_bonuses(
    bonus: f64,
    hostile: &HostileRecord,
    primary: u64,
    other_base: f64,
    sources: &mut Vec<String>,
) -> (f64, f64) {
    if bonus <= 0.0 {
        return (0.0, 0.0);
    }
    let manipulators: f64 = hostile
        .resources
        .iter()
        .filter(|r| r.resource_id == MANIPULATOR)
        .map(|r| (r.min.max(0) as f64 + r.max.max(0) as f64) * 0.5)
        .sum();
    if manipulators <= 0.0 {
        return (0.0, 0.0);
    }
    sources.push(format!(
        "Black Flag (+{:.0}% Transogen Manipulators)",
        bonus * 100.0
    ));
    if primary == MANIPULATOR {
        (bonus, 0.0)
    } else if other_base > 0.0 {
        (0.0, bonus * manipulators / other_base)
    } else {
        (0.0, 0.0)
    }
}

struct Research {
    rid: i64,
    bid: i64,
    values: Vec<f64>,
}

impl Research {
    fn new(rid: i64, bid: i64, raw: &str, percent: bool) -> Self {
        Self {
            rid,
            bid,
            values: curve(raw, "buffs", bid, percent, 18),
        }
    }

    // The research project and the synced buff are two views of one upgrade.
    fn owned(&self, research: &[ResearchEntry], buffs: &[GlobalBuffEntry], now: i64) -> f64 {
        research
            .iter()
            .filter(|r| r.rid == self.rid && r.level > 0)
            .map(|r| r.level)
            .max()
            .or_else(|| {
                buffs
                    .iter()
                    .filter(|b| {
                        b.bid == self.bid
                            && b.level > 0
                            && b.expiry_time.is_none_or(|expiry| expiry > now)
                    })
                    .map(|b| b.level)
                    .max()
            })
            .and_then(|level| self.values.get(level as usize - 1))
            .copied()
            .unwrap_or_default()
    }
}

static CRIT: LazyLock<Research> = LazyLock::new(|| {
    Research::new(
        2_299_152_101,
        1_565_158,
        include_str!("../../data/upstream/data-stfc-space/research/2299152101.json"),
        true,
    )
});
static ISO: LazyLock<Research> = LazyLock::new(|| {
    Research::new(
        875_080_799,
        888_837_465,
        include_str!("../../data/upstream/data-stfc-space/research/875080799.json"),
        true,
    )
});
static BARRIER: LazyLock<Research> = LazyLock::new(|| {
    Research::new(
        2_659_367_229,
        2_600_848_580,
        include_str!("../../data/upstream/data-stfc-space/research/2659367229.json"),
        false,
    )
});

/// These level curves aren't part of the normalized ship or research catalogs.
pub(crate) fn catalog_digest() -> u64 {
    let curves = [&*BLACK_FLAG, &BARRIER.values, &ISO.values, &CRIT.values];
    crate::data::optimize_observations::stable_text_hash(
        &serde_json::to_string(&curves).expect("finite Squall curves"),
    )
}

/// translations-hud 81001. The active percentages refer to base damage and
/// isolytic defense, not final damage or shield HP. Live N7 captures (#45–#46)
/// verify the `+5,000%` SHP repair triggers uncapped at `RoundStart` (`+50 × max_shield_hp`);
/// emitted as a `RoundStart` `ShieldRegenMaxFraction(50.0)` combat seat via [`combat_seats`].
pub(crate) fn apply_chaser_defenses(stats: &mut HashMap<String, f64>) {
    *stats
        .entry("weapon_damage_additive_pool".into())
        .or_default() += 1500.0;
    *stats.entry("apex_barrier".into()).or_default() += 4000.0;
    *stats.entry("isolytic_defense".into()).or_default() += 40.0;
}

fn is_transogen_chaser_defense(
    ship: Option<&ShipRecord>,
    target: Option<&HostileRecord>,
    context: &ResolvedCombatContext,
) -> bool {
    ship.is_some_and(|s| s.id == SQUALL)
        && context.attacker_is_defending
        && !context.attacker_at_station
        && context.combat_game_context != CombatGameContext::Station
        && context.opponent_kind == OpponentKind::NpcHostile
        && !context.defender_is_armada_hostile
        && context.primary_enemy_type == EnemyType::RedMovingSpace
        && context.combat_battle_type_id == Some(2)
        && target.is_some_and(HostileRecord::is_transogen_chaser)
}

/// Active combat seats for Serene Squall Automated Defenses (mining vs Transogen Chasers):
/// `+5,000%` of base max SHP (`ShieldRegenMaxFraction(50.0)`) restored uncapped at `RoundStart`
/// (verified in live N7 captures `#45`–`#46`: `+822,779,000` SHP on `16,455,580` base max SHP).
pub(super) fn combat_seats(
    ship: Option<&ShipRecord>,
    target: Option<&HostileRecord>,
    context: &ResolvedCombatContext,
    selected: &[String],
) -> Vec<CrewSeatContext> {
    if !is_transogen_chaser_defense(ship, target, context)
        || context.combat_game_context != CombatGameContext::MiningNode
        || !selected.iter().any(|id| id == AUTOMATED_DEFENSES)
    {
        return Vec::new();
    }
    vec![CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "squall_automated_defenses_shield_repair".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::RoundStart,
            boostable: false,
            effect: AbilityEffect::ShieldRegenMaxFraction(50.0),
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    }]
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_combat_bonuses(
    stats: &mut HashMap<String, f64>,
    ship: Option<&ShipRecord>,
    target: Option<&HostileRecord>,
    context: &ResolvedCombatContext,
    selected: &[String],
    research: &[ResearchEntry],
    buffs: &[GlobalBuffEntry],
    now: i64,
) {
    if ship.is_none_or(|s| s.id != SQUALL)
        || !context.attacker_is_defending
        || context.attacker_at_station
        || context.combat_game_context == CombatGameContext::Station
    {
        return;
    }
    let chaser = context.opponent_kind == OpponentKind::NpcHostile
        && !context.defender_is_armada_hostile
        && context.primary_enemy_type == EnemyType::RedMovingSpace
        && context.combat_battle_type_id == Some(2)
        && target.is_some_and(HostileRecord::is_transogen_chaser);
    // Native 81001/14/137/17. Neither project requires the ASA to be active.
    if chaser {
        *stats.entry("apex_barrier".into()).or_default() += BARRIER.owned(research, buffs, now);
        *stats.entry("isolytic_damage".into()).or_default() += ISO.owned(research, buffs, now);
    }
    if context.combat_game_context != CombatGameContext::MiningNode
        || !selected.iter().any(|id| id == AUTOMATED_DEFENSES)
    {
        return;
    }
    if chaser {
        apply_chaser_defenses(stats);
    } else if context.opponent_kind == OpponentKind::PlayerShip {
        *stats
            .entry("weapon_damage_additive_pool".into())
            .or_default() += 2500.0;
        *stats.entry("apex_barrier".into()).or_default() += 400_000.0;
    } else {
        return;
    }
    *stats.entry("crit_chance".into()).or_default() += CRIT.owned(research, buffs, now);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::{AbilityEffect, TraceMode};
    use crate::data::data_registry::DataRegistry;
    use crate::data::hostile_ability_resolve::{
        hostile_abilities_to_defender_crew, hostile_ability_catalog_for_default_path,
    };
    use crate::data::support_buffs::SupportBuffScenarioRequest;
    use crate::optimizer::crew_generator::CrewCandidate;
    use crate::optimizer::loot::resolve_crew_loot_profile;
    use crate::optimizer::monte_carlo::scenario::{
        build_shared_scenario_data_from_registry_with_context,
        scenario_to_combat_input_from_shared, DefenderOpponent, ScenarioEngagementOverride,
        SharedScenarioData,
    };
    use crate::optimizer::monte_carlo::PreparedTrials;

    const CRUISER: &str = "52312852";
    const RUNNER: &str = "219903355";
    const TRANSPORT: &str = "418534043";

    fn scenario(
        registry: &DataRegistry,
        ship: &str,
        level: u32,
        target: &str,
        active: bool,
    ) -> SharedScenarioData {
        profile_scenario(registry, ship, level, target, active, "demo")
    }

    fn profile_scenario(
        registry: &DataRegistry,
        ship: &str,
        level: u32,
        target: &str,
        active: bool,
        profile: &str,
    ) -> SharedScenarioData {
        let ids = [AUTOMATED_DEFENSES.to_string()];
        build_shared_scenario_data_from_registry_with_context(
            registry,
            ship,
            target,
            Some(level.div_ceil(5)),
            Some(level),
            Some(profile),
            SupportBuffScenarioRequest::attacker_only(active.then_some(&ids)),
            DefenderOpponent::Hostile,
            None,
            None,
            ScenarioEngagementOverride {
                game_context: CombatGameContext::MiningNode,
                attacker_is_defending: true,
                ..Default::default()
            },
        )
    }

    fn crew() -> CrewCandidate {
        CrewCandidate {
            captain: "Pike".into(),
            bridge: vec![],
            below_decks: vec![],
        }
    }

    #[test]
    fn transogen_catalog_matches_all_three_revenge_families_and_their_level_curves() {
        let registry = DataRegistry::load().unwrap();
        let mut counts = [0; 3];
        let catalog = hostile_ability_catalog_for_default_path();
        for entry in &registry.hostile_index().unwrap().hostiles {
            let tagged = entry
                .hostile_tags
                .iter()
                .any(|tag| tag == "transogen_chaser");
            assert_eq!(tagged, matches!(entry.loca_id, Some(80_101..=80_103)));
            if !tagged {
                continue;
            }
            let h = registry.resolve_hostile(&entry.id).unwrap();
            assert!(h.is_transogen_chaser() && !h.systems.is_empty());
            let family = (h.loca_id.unwrap() - 80_101) as usize;
            counts[family] += 1;
            assert_eq!(h.ship_class, "battleship");
            let drop = &h.resources[0];
            assert!(drop.min > 0 && drop.max >= drop.min);
            assert_eq!(h.resources.len(), 1);
            let grade = (h.level - 1) as usize / 10;
            assert_eq!(
                drop.resource_id,
                match family {
                    0 => [91_067_070, 1_027_812_989, 1_195_252_182, 867_909_299][grade - 3],
                    1 => [1_799_081_474, 2_977_991_751, 1_373_277_058][grade - 4],
                    _ => MANIPULATOR,
                }
            );
            let crew = hostile_abilities_to_defender_crew(&h.ability, catalog, h.level);
            assert_eq!(crew.seats.len(), 2);
            let value = |i: usize| {
                h.ability[i]["values"][h.level as usize - 1]["value"]
                    .as_f64()
                    .unwrap()
            };
            assert!(
                matches!(crew.seats[0].ability.effect, AbilityEffect::ApexBarrierBonus(v) if v == value(0))
            );
            assert!(
                matches!(crew.seats[1].ability.effect, AbilityEffect::IsolyticDamageBonus(v) if v == value(1))
            );
        }
        assert_eq!(counts, [9, 8, 18]);
    }

    #[test]
    fn black_flag_uses_ship_level_and_only_cruiser_manipulators_before_cargo() {
        let registry = DataRegistry::load().unwrap();
        for (level, multiplier) in [(1, 51.0), (5, 51.0), (6, 76.0), (90, 691.0)] {
            let shared = scenario(&registry, SQUALL, level, CRUISER, false);
            let mut loot = resolve_crew_loot_profile(&shared, &crew()).unwrap();
            assert_eq!(loot.resource_name, "Transogen Manipulator");
            assert_eq!(loot.primary_loot_multiplier, multiplier);
            assert_eq!(loot.other_loot_multiplier, 1.0);
            assert!(loot.loot_sources.iter().any(|s| s.contains("Black Flag")));
            assert_eq!(
                loot.per_kill_summary(1.0, 1.0, 1.0).loot_per_kill,
                5.0 * multiplier
            );
            assert_eq!(loot.primary_loot_for_kills(3), 15.0 * multiplier);
            loot.effective_cargo_capacity = Some(100.0);
            assert_eq!(loot.primary_loot_for_kills(3), 100.0);
        }
        for (ship, target) in [
            (SQUALL, TRANSPORT),
            (SQUALL, RUNNER),
            ("uss_saladin", CRUISER),
        ] {
            let shared = scenario(&registry, ship, 1, target, true);
            assert_eq!(
                resolve_crew_loot_profile(&shared, &crew())
                    .unwrap()
                    .primary_loot_multiplier,
                1.0
            );
        }
        let mut h = registry.resolve_hostile(CRUISER).unwrap();
        assert_eq!(loot_bonuses(50.0, &h, 1, 10.0, &mut vec![]), (0.0, 25.0));
        h.resources[0].resource_id = 1;
        assert_eq!(loot_bonuses(50.0, &h, 1, 0.0, &mut vec![]), (0.0, 0.0));
    }

    #[test]
    fn squall_defense_gates_research_and_separates_player_bonuses() {
        let registry = DataRegistry::load().unwrap();
        let shared = scenario(&registry, SQUALL, 1, CRUISER, true);
        let mut ctx = shared.combat_context.clone();
        let research = [&*BARRIER, &*ISO, &*CRIT].map(|r| ResearchEntry {
            rid: r.rid,
            level: 1,
        });
        let buff = GlobalBuffEntry {
            bid: CRIT.bid,
            level: 18,
            expiry_time: Some(10),
        };
        assert_eq!(CRIT.owned(&[], std::slice::from_ref(&buff), 9), 0.88);
        assert_eq!(CRIT.owned(&[], std::slice::from_ref(&buff), 10), 0.0);
        assert_eq!(
            BARRIER.owned(
                &[ResearchEntry {
                    rid: BARRIER.rid,
                    level: 19
                }],
                &[],
                0
            ),
            0.0
        );
        let stats = |context: &ResolvedCombatContext, active: bool| {
            let mut stats = HashMap::new();
            apply_combat_bonuses(
                &mut stats,
                shared.ship_rec.as_ref(),
                shared.hostile_rec.as_ref(),
                context,
                if active {
                    &shared.resolved_support_buffs
                } else {
                    &[]
                },
                &research,
                std::slice::from_ref(&buff),
                0,
            );
            stats
        };
        let off = stats(&ctx, false);
        assert_eq!(off["apex_barrier"], 7000.0);
        assert_eq!(off["isolytic_damage"], 2.0);
        assert!(!off.contains_key("crit_chance"));
        let on = stats(&ctx, true);
        assert_eq!(on["crit_chance"], 0.2);
        assert_eq!(on["apex_barrier"], 11000.0);
        ctx.primary_enemy_type = EnemyType::Waves;
        assert!(stats(&ctx, true).is_empty());
        ctx.primary_enemy_type = EnemyType::RedMovingSpace;
        ctx.attacker_is_defending = false;
        assert!(stats(&ctx, true).is_empty());
        ctx.attacker_is_defending = true;
        ctx.combat_game_context = CombatGameContext::OpenSpace;
        assert_eq!(stats(&ctx, true), off);
        ctx.combat_game_context = CombatGameContext::MiningNode;
        ctx.attacker_at_station = true;
        assert!(stats(&ctx, true).is_empty());
        ctx.attacker_at_station = false;
        ctx.opponent_kind = OpponentKind::PlayerShip;
        let pvp = stats(&ctx, true);
        assert_eq!(pvp["weapon_damage_additive_pool"], 2500.0);
        assert_eq!(pvp["apex_barrier"], 400_000.0);
        assert!(!pvp.contains_key("isolytic_defense") && !pvp.contains_key("isolytic_damage"));
    }

    #[test]
    fn imported_projects_and_buff_snapshots_apply_once_to_the_combatant() {
        use crate::data::profile_index::{profile_data_dir, BUFFS_IMPORTED, RESEARCH_IMPORTED};
        use std::fs;
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_file(self.0.join(RESEARCH_IMPORTED));
                let _ = fs::remove_file(self.0.join(BUFFS_IMPORTED));
                let _ = fs::remove_dir(&self.0);
            }
        }
        let registry = DataRegistry::load().unwrap();
        let id = format!("transogen_{}", uuid::Uuid::new_v4().simple());
        let dir = profile_data_dir(&id);
        fs::create_dir(&dir).unwrap();
        let _cleanup = Fixture(dir.clone());
        let miner = |active| {
            let shared = profile_scenario(&registry, SQUALL, 1, CRUISER, active, &id);
            assert!(!shared.using_placeholder_combatants);
            scenario_to_combat_input_from_shared(&shared, &crew(), 42).attacker
        };
        let base = miner(true);
        let inactive = miner(false);
        fs::write(
            dir.join(RESEARCH_IMPORTED),
            r#"{"research":[{"rid":2659367229,"level":1},{"rid":2299152101,"level":1}]}"#,
        )
        .unwrap();
        fs::write(dir.join(BUFFS_IMPORTED),
            r#"{"buffs":[{"bid":2600848580,"level":1},{"bid":888837465,"level":1},{"bid":1565158,"level":1}]}"#).unwrap();
        let on = miner(true);
        let off = miner(false);
        assert_eq!(on.apex_barrier - base.apex_barrier, 7000.0);
        assert_eq!(off.apex_barrier - inactive.apex_barrier, 7000.0);
        assert_eq!(on.isolytic_damage - base.isolytic_damage, 2.0);
        assert_eq!(off.isolytic_damage - inactive.isolytic_damage, 2.0);
        assert!((on.crit_chance - base.crit_chance - 0.2).abs() < 1e-9);
        assert_eq!(off.crit_chance, inactive.crit_chance);
    }

    #[test]
    fn automated_defenses_reach_real_weapons_and_seeded_fights_only_for_squall_chasers() {
        let registry = DataRegistry::load().unwrap();
        for (target, level) in [(TRANSPORT, 1), (RUNNER, 1), (RUNNER, 50), (CRUISER, 1)] {
            let off = scenario(&registry, SQUALL, level, target, false);
            let on = scenario(&registry, SQUALL, level, target, true);
            let base = scenario_to_combat_input_from_shared(&off, &crew(), 42);
            let active = scenario_to_combat_input_from_shared(&on, &crew(), 42);
            assert_eq!(
                active.attacker.apex_barrier - base.attacker.apex_barrier,
                4000.0
            );
            assert_eq!(
                active.attacker.isolytic_defense - base.attacker.isolytic_defense,
                40.0
            );
            assert_eq!(active.attacker.shield_health, base.attacker.shield_health);
            assert!(active.attacker.weapons[0].attack > base.attacker.weapons[0].attack);
            assert!(active.defender.apex_barrier > 0.0);
            let mut trials = PreparedTrials::new(&on, &active, TraceMode::Off);
            let a = trials.fight(42, 0.0).0;
            let b = trials.fight(42, 0.0).0;
            assert_eq!(a.total_damage, b.total_damage);
            let baseline = PreparedTrials::new(&off, &base, TraceMode::Off)
                .fight(42, 0.0)
                .0;
            // With +5,000% RoundStart SHP repair active, even a T1 L1 Squall survives
            // long enough to fire back against the L56 Runner.
            assert!(a.total_damage > baseline.total_damage, "{target} L{level}");
        }
        for (ship, target) in [(SQUALL, "678251772"), ("uss_saladin", CRUISER)] {
            let shared = scenario(&registry, ship, 1, target, true);
            assert!(!shared
                .support_static_buffs
                .contains_key("weapon_damage_additive_pool"));
        }

        // N7 live verification (#45–#46): Squall Automated Defenses emits RoundStart
        // ShieldRegenMaxFraction(50.0), overfilling shields uncapped above base max SHP.
        let squall_on = scenario(&registry, SQUALL, 30, CRUISER, true);
        let squall_off = scenario(&registry, SQUALL, 30, CRUISER, false);
        let input_on = scenario_to_combat_input_from_shared(&squall_on, &crew(), 42);
        let input_off = scenario_to_combat_input_from_shared(&squall_off, &crew(), 42);
        assert!(
            input_on.crew.seats.iter().any(|s| {
                s.ability.timing == TimingWindow::RoundStart
                    && matches!(s.ability.effect, AbilityEffect::ShieldRegenMaxFraction(v) if (v - 50.0).abs() < 1e-9)
            }),
            "active Squall Automated Defenses must include RoundStart ShieldRegenMaxFraction(50.0)"
        );
        assert!(
            !input_off.crew.seats.iter().any(|s| {
                matches!(s.ability.effect, AbilityEffect::ShieldRegenMaxFraction(v) if (v - 50.0).abs() < 1e-9)
            }),
            "inactive Squall Automated Defenses must omit ShieldRegenMaxFraction(50.0)"
        );
        let mut trials = PreparedTrials::new(&squall_on, &input_on, TraceMode::Off);
        let fight_res = trials.fight(42, 0.0).0;
        assert!(
            fight_res.attacker_shield_remaining > input_on.attacker.shield_health * 10.0,
            "RoundStart +5000% SHP repair must overfill shields uncapped above base SHP: rem={} vs base={}",
            fight_res.attacker_shield_remaining,
            input_on.attacker.shield_health
        );
    }
}
