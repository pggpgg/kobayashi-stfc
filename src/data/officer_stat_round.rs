//! Phase 4d: per-round officer-stat breakpoint recomputation in the combat loop.
//!
//! Dynamic `officerstat*` rows (morale-gated Kirk, etc.) are collected at LCARS resolve time
//! and re-evaluated each round via [`OfficerStatRoundContext`].

use std::collections::HashMap;
use std::sync::Arc;

use crate::combat::abilities::{CombatContext, TimingWindow};
use crate::combat::condition::evaluate_ability_condition;
use crate::combat::CrewOfficerStatTotals;
use crate::data::profile::{
    OfficerStatConditionContext, OfficerStatContributionRef, OfficerStatRuntimeBonus,
    OfficerStatShipView, PlayerProfile, StaticHealthPoolBonus,
};
use crate::data::ship::{OfficerBonusTable, ShipRecord};
use crate::lcars::{DynamicOfficerStatContribution, PendingOfficerStatContribution};

/// Per-round change of the officer bonuses relative to fight setup.
///
/// Each axis enters where the setup bonus enters, so a bonus that holds from round 1 gives the
/// same fight as the same bonus at fight setup.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct OfficerStatRoundDelta {
    /// Added to the weapon-damage pool that holds research, buildings and officer Attack.
    pub weapon_damage_pool_add: f64,
    pub defense_armor_add: f64,
    pub defense_shield_deflection_add: f64,
    pub defense_dodge_add: f64,
    /// Added fraction of the maximum hull HP at fight setup.
    pub hull_max_fraction_add: f64,
    /// Added fraction of the maximum shield HP at fight setup.
    pub shield_max_fraction_add: f64,
}

impl OfficerStatRoundDelta {
    fn from_runtime(
        baseline: OfficerStatRuntimeBonus,
        active: OfficerStatRuntimeBonus,
        (hull_pool, shield_pool): (f64, f64),
    ) -> Self {
        let health_add = active.health_bonus - baseline.health_bonus;
        let fraction_of = |pool: f64| if pool > 0.0 { health_add / pool } else { 0.0 };
        Self {
            weapon_damage_pool_add: active.attack_bonus - baseline.attack_bonus,
            defense_armor_add: active.defense_armor_add - baseline.defense_armor_add,
            defense_shield_deflection_add: active.defense_shield_deflection_add
                - baseline.defense_shield_deflection_add,
            defense_dodge_add: active.defense_dodge_add - baseline.defense_dodge_add,
            hull_max_fraction_add: fraction_of(hull_pool),
            shield_max_fraction_add: fraction_of(shield_pool),
        }
    }

    pub fn is_effectively_zero(self) -> bool {
        [
            self.weapon_damage_pool_add,
            self.defense_armor_add,
            self.defense_shield_deflection_add,
            self.defense_dodge_add,
            self.hull_max_fraction_add,
            self.shield_max_fraction_add,
        ]
        .iter()
        .all(|add| add.abs() <= f64::EPSILON)
    }
}

/// Immutable inputs for per-round officer-stat breakpoint lookup (stored on [`crate::combat::PreCombatSetup`]).
#[derive(Debug, Clone)]
pub struct OfficerStatRoundContext {
    pub officer_bonus: OfficerBonusTable,
    pub ship_class: String,
    pub base_armor: f64,
    pub base_shield_deflection: f64,
    pub base_dodge: f64,
    pub totals: CrewOfficerStatTotals,
    pub bridge_totals: CrewOfficerStatTotals,
    pub officer_rows: Vec<crate::lcars::resolver::CrewedOfficerStats>,
    pub owner_faction: Option<String>,
    pub profile: Arc<PlayerProfile>,
    pub static_buffs: HashMap<String, f64>,
    pub static_pending: Vec<PendingOfficerStatContribution>,
    pub opponent_enemy_pending: Vec<PendingOfficerStatContribution>,
    pub dynamic_contributions: Vec<DynamicOfficerStatContribution>,
    pub static_cond_ctx: OfficerStatConditionContext,
    pub baseline_osr: OfficerStatRuntimeBonus,
    /// Maximum hull and shield HP factors at fight setup, which hold officer Health.
    pub max_hp_pools: (f64, f64),
}

impl OfficerStatRoundContext {
    /// Build round context when the ship has breakpoint tables and at least one dynamic contribution.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_ship_and_buffs(
        ship: &ShipRecord,
        profile: &PlayerProfile,
        static_buffs: &HashMap<String, f64>,
        totals: CrewOfficerStatTotals,
        bridge_totals: CrewOfficerStatTotals,
        static_pending: &[PendingOfficerStatContribution],
        opponent_enemy_pending: &[PendingOfficerStatContribution],
        dynamic_contributions: &[DynamicOfficerStatContribution],
        static_cond_ctx: OfficerStatConditionContext,
    ) -> Option<Self> {
        Self::try_from_ship_and_buffs_with_officers(
            ship,
            profile,
            static_buffs,
            totals,
            bridge_totals,
            &[],
            static_pending,
            opponent_enemy_pending,
            dynamic_contributions,
            static_cond_ctx,
            StaticHealthPoolBonus::default(),
        )
    }

    /// Preserve individual seats when rebuilding officer ratings each round.
    #[allow(clippy::too_many_arguments)]
    pub fn try_from_ship_and_buffs_with_officers(
        ship: &ShipRecord,
        profile: &PlayerProfile,
        static_buffs: &HashMap<String, f64>,
        totals: CrewOfficerStatTotals,
        bridge_totals: CrewOfficerStatTotals,
        officer_rows: &[crate::lcars::resolver::CrewedOfficerStats],
        static_pending: &[PendingOfficerStatContribution],
        opponent_enemy_pending: &[PendingOfficerStatContribution],
        dynamic_contributions: &[DynamicOfficerStatContribution],
        static_cond_ctx: OfficerStatConditionContext,
        static_health: StaticHealthPoolBonus,
    ) -> Option<Self> {
        Self::with_shared_profile(
            ship,
            || Arc::new(profile.clone()),
            static_buffs,
            totals,
            bridge_totals,
            officer_rows,
            static_pending,
            opponent_enemy_pending,
            dynamic_contributions,
            &static_cond_ctx,
            static_health,
        )
    }

    /// Same, asking for the profile only when the crew needs a round context.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn with_shared_profile(
        ship: &ShipRecord,
        profile: impl FnOnce() -> Arc<PlayerProfile>,
        static_buffs: &HashMap<String, f64>,
        totals: CrewOfficerStatTotals,
        bridge_totals: CrewOfficerStatTotals,
        officer_rows: &[crate::lcars::resolver::CrewedOfficerStats],
        static_pending: &[PendingOfficerStatContribution],
        opponent_enemy_pending: &[PendingOfficerStatContribution],
        dynamic_contributions: &[DynamicOfficerStatContribution],
        static_cond_ctx: &OfficerStatConditionContext,
        static_health: StaticHealthPoolBonus,
    ) -> Option<Self> {
        if ship.officer_bonus.is_empty() || dynamic_contributions.is_empty() {
            return None;
        }
        let profile = profile();
        let baseline_osr = crate::data::profile::compute_officer_stat_runtime_bonus_with_officers(
            totals,
            bridge_totals,
            officer_rows,
            ship,
            &profile,
            ship.faction.as_deref(),
            static_buffs,
            static_pending,
            static_cond_ctx,
            opponent_enemy_pending,
        );
        Some(Self {
            officer_bonus: ship.officer_bonus.clone(),
            ship_class: ship.ship_class.clone(),
            base_armor: ship.armor,
            base_shield_deflection: ship.shield_deflection,
            base_dodge: ship.dodge,
            totals,
            bridge_totals,
            officer_rows: officer_rows.to_vec(),
            owner_faction: ship.faction.clone(),
            static_buffs: static_buffs.clone(),
            static_pending: static_pending.to_vec(),
            opponent_enemy_pending: opponent_enemy_pending.to_vec(),
            dynamic_contributions: dynamic_contributions.to_vec(),
            static_cond_ctx: static_cond_ctx.clone(),
            baseline_osr,
            max_hp_pools: crate::data::profile::setup_max_hp_pools(
                &profile,
                ship.faction.as_deref(),
                baseline_osr.health_bonus,
                static_health,
            ),
            profile,
        })
    }

    /// Recompute runtime bonus for one timing window, applying dynamic rows whose conditions pass.
    pub fn runtime_bonus_for_timing(
        &self,
        combat_ctx: &CombatContext,
        timing: TimingWindow,
    ) -> OfficerStatRuntimeBonus {
        // Preserve the original self-then-opponent folds, evaluating each matching row
        // once without materializing active rows or cloning their stat keys.
        let active_dynamic = |target_attacker| {
            self.dynamic_contributions
                .iter()
                .filter(move |c| c.target_attacker == target_attacker && c.timing == timing)
                .filter(|c| {
                    c.runtime_condition
                        .as_ref()
                        .is_none_or(|cond| evaluate_ability_condition(cond, combat_ctx))
                })
                .map(|c| OfficerStatContributionRef {
                    stat_key: &c.stat_key,
                    value: if c.cumulative {
                        c.value * f64::from(combat_ctx.round_index.max(1))
                    } else {
                        c.value
                    },
                    target_attacker: c.target_attacker,
                    opponent_scope: c.opponent_scope,
                    self_scope: None,
                })
        };

        let ship = OfficerStatShipView {
            ship_class: &self.ship_class,
            armor: self.base_armor,
            shield_deflection: self.base_shield_deflection,
            dodge: self.base_dodge,
            officer_bonus: &self.officer_bonus,
        };

        crate::data::profile::compute_officer_stat_runtime_bonus_from_parts(
            self.totals,
            self.bridge_totals,
            (!self.officer_rows.is_empty()).then_some(self.officer_rows.as_slice()),
            ship,
            &self.profile,
            self.owner_faction.as_deref(),
            &self.static_buffs,
            &self.static_pending,
            &self.static_cond_ctx,
            &self.opponent_enemy_pending,
            active_dynamic(true),
            active_dynamic(false),
        )
    }

    pub fn delta_for_timing(
        &self,
        combat_ctx: &CombatContext,
        timing: TimingWindow,
    ) -> OfficerStatRoundDelta {
        let active = self.runtime_bonus_for_timing(combat_ctx, timing);
        OfficerStatRoundDelta::from_runtime(self.baseline_osr, active, self.max_hp_pools)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::abilities::AbilityCondition;
    use crate::combat::OpponentFactionTag;
    use crate::combat::ShipType;
    use crate::data::ship::{OfficerBonusBreakpoint, OfficerBonusTable};
    use crate::lcars::OfficerStatOpponentScope;

    fn test_ship() -> ShipRecord {
        ShipRecord {
            ship_class: "battleship".to_string(),
            armor: 1000.0,
            shield_deflection: 0.0,
            dodge: 0.0,
            officer_bonus: OfficerBonusTable {
                attack: vec![OfficerBonusBreakpoint {
                    value: 0.0,
                    bonus: 0.0,
                }],
                defense: vec![OfficerBonusBreakpoint {
                    value: 0.0,
                    bonus: 0.0,
                }],
                health: vec![OfficerBonusBreakpoint {
                    value: 0.0,
                    bonus: 0.0,
                }],
            },
            ..ShipRecord::default()
        }
    }

    fn test_combat_context() -> CombatContext {
        CombatContext {
            round_index: 1,
            defender_hull_pct: 1.0,
            defender_shield_pct: 1.0,
            attacker_hull_pct: 1.0,
            attacker_hull_pct_of_fight_start: None,
            attacker_shield_pct: 1.0,
            attacker_morale_active: false,
            defender_morale_active: false,
            defender_burning_active: false,
            defender_hull_breach_active: false,
            attacker_burning_active: false,
            attacker_hull_breach_active: false,
            defender_assimilated_active: false,
            defender_faction: OpponentFactionTag::Unknown,
            attacker_owner_faction: OpponentFactionTag::Unknown,
            defender_hull_faction_id: 0,
            defender_hull_grade: 0,
            defender_ship_type: ShipType::Explorer,
            attacker_ship_type: ShipType::Battleship,
            attacker_ship_id: std::sync::Arc::from("att"),
            defender_is_npc_hostile: true,
            defender_is_player_ship: false,
            attacker_tal_assigned_captain_or_bridge: true,
            defender_hostile_tag_mask: 0,
            engagement_enemy_types: std::sync::Arc::new(Default::default()),
            combat_battle_type_id: None,
            combat_game_context: crate::combat::CombatGameContext::OpenSpace,
            attacker_is_defending: false,
            attacker_at_station: false,
            defender_level: Some(50),
        }
    }

    #[test]
    fn scoped_rows_survive_cached_round_recomputation() {
        use crate::lcars::resolver::{CrewedOfficerStats, OfficerStatSeat};
        let rows: Vec<_> = [
            OfficerStatSeat::Captain,
            OfficerStatSeat::Bridge,
            OfficerStatSeat::BelowDecks,
        ]
        .into_iter()
        .enumerate()
        .map(|(i, seat)| CrewedOfficerStats {
            officer_id: format!("scope-{i}"),
            rank: Some(1),
            level: 1,
            seat,
            raw: CrewOfficerStatTotals {
                attack: 20.0,
                ..Default::default()
            },
        })
        .collect();
        let mut ship = test_ship();
        ship.officer_bonus.attack = vec![
            OfficerBonusBreakpoint {
                value: 75.0,
                bonus: 0.5,
            },
            OfficerBonusBreakpoint {
                value: 100.0,
                bonus: 1.0,
            },
        ];
        let profile = PlayerProfile {
            bonuses: HashMap::from([("officer_attack_captain".into(), 1.0)]),
            ..Default::default()
        };
        let dynamic = [DynamicOfficerStatContribution {
            stat_key: "officer_attack".into(),
            value: 0.5,
            target_attacker: true,
            opponent_scope: OfficerStatOpponentScope::AllCrewed,
            runtime_condition: Some(AbilityCondition::MoraleActive),
            timing: TimingWindow::RoundStart,
            cumulative: false,
        }];
        let context = OfficerStatRoundContext::try_from_ship_and_buffs_with_officers(
            &ship,
            &profile,
            &HashMap::new(),
            CrewOfficerStatTotals {
                attack: 60.0,
                ..Default::default()
            },
            CrewOfficerStatTotals {
                attack: 40.0,
                ..Default::default()
            },
            &rows,
            &[],
            &[],
            &dynamic,
            OfficerStatConditionContext::default(),
            StaticHealthPoolBonus::default(),
        )
        .unwrap();
        assert_eq!(context.baseline_osr.attack_bonus, 0.5);
        let mut combat = test_combat_context();
        assert!(context
            .delta_for_timing(&combat, TimingWindow::RoundStart)
            .is_effectively_zero());
        combat.attacker_morale_active = true;
        assert_eq!(
            context
                .runtime_bonus_for_timing(&combat, TimingWindow::RoundStart)
                .attack_bonus,
            1.0
        );
        assert_eq!(
            context
                .delta_for_timing(&combat, TimingWindow::RoundStart)
                .weapon_damage_pool_add,
            0.5
        );
    }

    /// Officer Health is one part of the maximum-HP pool, so research and launch-time officer
    /// fractions dilute what a round bonus adds.
    #[test]
    fn round_health_is_a_share_of_the_setup_hp_pools() {
        let mut ship = test_ship();
        ship.faction = Some("Federation".into());
        ship.officer_bonus.health = [(0.0, 0.0), (100.0, 0.5), (150.0, 1.5)]
            .map(|(value, bonus)| OfficerBonusBreakpoint { value, bonus })
            .into();
        let profile = PlayerProfile {
            bonuses: HashMap::from([("hull_hp".into(), 1.2), ("shield_hp".into(), 0.5)]),
            research_owner_faction_bonuses: HashMap::from([(
                "federation".into(),
                HashMap::from([("hull_hp".into(), 0.8)]),
            )]),
            ..PlayerProfile::default()
        };
        let context = OfficerStatRoundContext::try_from_ship_and_buffs_with_officers(
            &ship,
            &profile,
            &HashMap::new(),
            CrewOfficerStatTotals {
                health: 100.0,
                ..Default::default()
            },
            CrewOfficerStatTotals::default(),
            &[],
            &[],
            &[],
            &[DynamicOfficerStatContribution {
                stat_key: "officer_health".into(),
                value: 0.5,
                target_attacker: true,
                opponent_scope: OfficerStatOpponentScope::AllCrewed,
                runtime_condition: None,
                timing: TimingWindow::RoundStart,
                cumulative: false,
            }],
            OfficerStatConditionContext::default(),
            StaticHealthPoolBonus {
                hull_fraction: 0.5,
                shield_fraction: 0.0,
            },
        )
        .unwrap();
        assert_eq!(context.max_hp_pools, (4.0, 2.0));
        let delta = context.delta_for_timing(&test_combat_context(), TimingWindow::RoundStart);
        assert_eq!(delta.hull_max_fraction_add, 1.0 / 4.0);
        assert_eq!(delta.shield_max_fraction_add, 1.0 / 2.0);
        assert_eq!(delta.weapon_damage_pool_add, 0.0);
    }

    /// Kumak: "at the beginning of each round, increases the stats of all Officers".
    #[test]
    fn cumulative_row_counts_one_grant_per_round() {
        let mut ship = test_ship();
        ship.officer_bonus.attack = (0..=40)
            .map(|step| OfficerBonusBreakpoint {
                value: f64::from(step) * 5.0,
                bonus: f64::from(step),
            })
            .collect();
        let totals = CrewOfficerStatTotals {
            attack: 100.0,
            defense: 0.0,
            health: 0.0,
        };
        let attack_bonus = |value: f64, cumulative: bool, round_index: u32| {
            let dynamic = [DynamicOfficerStatContribution {
                stat_key: "officer_stat_all".into(),
                value,
                target_attacker: true,
                opponent_scope: OfficerStatOpponentScope::AllCrewed,
                runtime_condition: None,
                timing: TimingWindow::RoundStart,
                cumulative,
            }];
            let ctx = OfficerStatRoundContext::try_from_ship_and_buffs(
                &ship,
                &PlayerProfile::default(),
                &HashMap::new(),
                totals,
                CrewOfficerStatTotals::default(),
                &[],
                &[],
                &dynamic,
                OfficerStatConditionContext::default(),
            )
            .expect("round context");
            let combat_ctx = CombatContext {
                round_index,
                ..test_combat_context()
            };
            ctx.runtime_bonus_for_timing(&combat_ctx, TimingWindow::RoundStart)
        };
        for round in 1..=5 {
            let stacked = attack_bonus(0.05, true, round);
            assert_eq!(
                stacked,
                attack_bonus(0.05 * f64::from(round), false, 1),
                "round {round}"
            );
        }
        assert_ne!(attack_bonus(0.05, true, 3), attack_bonus(0.05, false, 3));
    }

    #[test]
    fn round_delta_zero_when_no_dynamic_rows_active() {
        let ship = test_ship();
        let dynamic = vec![DynamicOfficerStatContribution {
            stat_key: "officer_stat_all".to_string(),
            value: 0.40,
            target_attacker: true,
            opponent_scope: OfficerStatOpponentScope::AllCrewed,
            runtime_condition: Some(AbilityCondition::MoraleActive),
            timing: TimingWindow::RoundStart,
            cumulative: false,
        }];
        let ctx = OfficerStatRoundContext::try_from_ship_and_buffs(
            &ship,
            &PlayerProfile::default(),
            &HashMap::new(),
            CrewOfficerStatTotals::default(),
            CrewOfficerStatTotals::default(),
            &[],
            &[],
            &dynamic,
            OfficerStatConditionContext::default(),
        )
        .expect("context");
        let combat_ctx = test_combat_context();

        let delta = ctx.delta_for_timing(&combat_ctx, TimingWindow::RoundStart);
        assert!(delta.is_effectively_zero());
    }

    #[test]
    fn borrowed_round_inputs_match_materialized_rows_for_gates_scopes_and_classes() {
        use crate::data::combat_effect_spec::AbilityConditionSpec;

        // Retain the old materialization as a test reference. It evaluates all dynamic
        // conditions once before the two target passes and owns its ship/active rows.
        let materialized = |ctx: &OfficerStatRoundContext, combat: &CombatContext, timing| {
            let active: Vec<_> = ctx
                .dynamic_contributions
                .iter()
                .filter(|c| c.timing == timing)
                .filter(|c| {
                    c.runtime_condition
                        .as_ref()
                        .is_none_or(|condition| evaluate_ability_condition(condition, combat))
                })
                .map(|c| PendingOfficerStatContribution {
                    stat_key: c.stat_key.clone(),
                    value: c.value,
                    target_attacker: c.target_attacker,
                    conditions: vec![],
                    opponent_scope: c.opponent_scope,
                    self_scope: Default::default(),
                })
                .collect();
            let ship = ShipRecord {
                ship_class: ctx.ship_class.clone(),
                armor: ctx.base_armor,
                shield_deflection: ctx.base_shield_deflection,
                dodge: ctx.base_dodge,
                officer_bonus: ctx.officer_bonus.clone(),
                ..ShipRecord::default()
            };
            crate::data::profile::compute_officer_stat_runtime_bonus_with_round(
                ctx.totals,
                ctx.bridge_totals,
                &ship,
                &ctx.profile,
                ctx.owner_faction.as_deref(),
                &ctx.static_buffs,
                &ctx.static_pending,
                &ctx.static_cond_ctx,
                &ctx.opponent_enemy_pending,
                &active,
                Some(combat),
                Some(timing),
            )
        };
        let bits = |bonus: OfficerStatRuntimeBonus| {
            [
                bonus.attack_bonus.to_bits(),
                bonus.health_bonus.to_bits(),
                bonus.defense_armor_add.to_bits(),
                bonus.defense_shield_deflection_add.to_bits(),
                bonus.defense_dodge_add.to_bits(),
            ]
        };
        let pending = |key: &str, value, target_attacker, conditions, opponent_scope| {
            PendingOfficerStatContribution {
                stat_key: key.into(),
                value,
                target_attacker,
                conditions,
                opponent_scope,
                self_scope: Default::default(),
            }
        };
        let dynamic =
            |key: &str, value, target_attacker, runtime_condition, timing, opponent_scope| {
                DynamicOfficerStatContribution {
                    stat_key: key.into(),
                    value,
                    target_attacker,
                    runtime_condition,
                    timing,
                    cumulative: false,
                    opponent_scope,
                }
            };
        let all = OfficerStatOpponentScope::AllCrewed;
        let bridge = OfficerStatOpponentScope::BridgeOfficers;
        let breakpoints: Vec<_> = (0..=60)
            .map(|i| OfficerBonusBreakpoint {
                value: f64::from(i) * 50.0,
                bonus: f64::from(i) * 0.1,
            })
            .collect();
        let ship = ShipRecord {
            armor: 103.0,
            shield_deflection: 311.0,
            dodge: 719.0,
            faction: Some(" FEDERATION ".into()),
            officer_bonus: OfficerBonusTable {
                attack: breakpoints.clone(),
                defense: breakpoints.clone(),
                health: breakpoints,
            },
            ..test_ship()
        };
        let profile = PlayerProfile {
            bonuses: HashMap::from([
                ("officer_attack".into(), 0.2),
                ("officer_defense_below_decks".into(), 0.3),
            ]),
            research_owner_faction_bonuses: HashMap::from([(
                "federation".into(),
                HashMap::from([("officer_defense".into(), 0.4)]),
            )]),
            ..PlayerProfile::default()
        };
        let dynamic_rows = vec![
            dynamic(
                "officer_defense",
                0.45,
                false,
                Some(AbilityCondition::DefenderBurning),
                TimingWindow::RoundStart,
                bridge,
            ),
            dynamic(
                "officer_stat_all",
                0.4,
                true,
                Some(AbilityCondition::MoraleActive),
                TimingWindow::RoundStart,
                all,
            ),
            dynamic(
                "officer_attack",
                0.1,
                false,
                None,
                TimingWindow::RoundStart,
                all,
            ),
            dynamic(
                "officer_health",
                0.5,
                true,
                None,
                TimingWindow::RoundEnd,
                all,
            ),
            dynamic(
                "officer_stat_all",
                99.0,
                true,
                Some(AbilityCondition::LiteralBool(false)),
                TimingWindow::RoundStart,
                all,
            ),
        ];
        let mut ctx = OfficerStatRoundContext::try_from_ship_and_buffs(
            &ship,
            &profile,
            &HashMap::from([
                ("officer_stat_all".into(), 0.125),
                ("officer_attack".into(), 0.25),
            ]),
            CrewOfficerStatTotals {
                attack: 200.0,
                defense: 300.0,
                health: 400.0,
            },
            CrewOfficerStatTotals {
                attack: 100.0,
                defense: 175.0,
                health: 250.0,
            },
            &[
                pending("officer_stat_all", 0.1, true, vec![], all),
                pending(
                    "officer_defense",
                    0.2,
                    true,
                    vec![AbilityConditionSpec::DefenderIsNpcHostile],
                    all,
                ),
                pending(
                    "officer_health",
                    0.4,
                    true,
                    vec![AbilityConditionSpec::DefenderIsPlayerShip],
                    all,
                ),
            ],
            &[pending("officer_stat_all", 0.05, false, vec![], bridge)],
            &dynamic_rows,
            OfficerStatConditionContext::default(),
        )
        .expect("dynamic context");
        let mut combat = test_combat_context();
        for class in [
            "battleship",
            " EXPLORER ",
            "Interceptor",
            " Survey ",
            "unknown",
            "",
            "Éxplorer",
        ] {
            ctx.ship_class = class.into();
            for morale in [false, true] {
                combat.attacker_morale_active = morale;
                for burning in [false, true] {
                    combat.defender_burning_active = burning;
                    for timing in [
                        TimingWindow::RoundStart,
                        TimingWindow::RoundEnd,
                        TimingWindow::CombatBegin,
                    ] {
                        let actual = ctx.runtime_bonus_for_timing(&combat, timing);
                        assert_eq!(
                            bits(actual),
                            bits(materialized(&ctx, &combat, timing)),
                            "{class:?} {morale} {burning} {timing:?}"
                        );
                    }
                }
            }
        }
        ctx.dynamic_contributions.clear();
        assert_eq!(
            bits(ctx.runtime_bonus_for_timing(&combat, TimingWindow::RoundStart)),
            bits(materialized(&ctx, &combat, TimingWindow::RoundStart))
        );
        ctx.officer_bonus = OfficerBonusTable::default();
        assert_eq!(
            ctx.runtime_bonus_for_timing(&combat, TimingWindow::RoundStart),
            OfficerStatRuntimeBonus::default()
        );
    }
}
