//! Phase 4d: per-round officer-stat breakpoint recomputation in the combat loop.
//!
//! Dynamic `officerstat*` rows (morale-gated Kirk, etc.) are collected at LCARS resolve time
//! and re-evaluated each round via [`OfficerStatRoundContext`].

use std::collections::HashMap;

use crate::combat::abilities::{CombatContext, TimingWindow};
use crate::combat::condition::evaluate_ability_condition;
use crate::combat::{Combatant, CrewOfficerStatTotals};
use crate::data::profile::{
    OfficerStatConditionContext, OfficerStatContributionRef, OfficerStatRuntimeBonus,
    OfficerStatShipView, PlayerProfile,
};
use crate::data::ship::{OfficerBonusTable, ShipRecord};
use crate::lcars::{DynamicOfficerStatContribution, PendingOfficerStatContribution};

/// Per-round delta from a dynamic officer-stat gate relative to the fight-setup baseline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OfficerStatRoundDelta {
    /// Added to outbound `pre_attack_multiplier`: `(1+active.attack_bonus)/(1+baseline.attack_bonus) - 1`.
    pub attack_pre_mult_add: f64,
    pub defense_armor_add: f64,
    pub defense_shield_deflection_add: f64,
    pub defense_dodge_add: f64,
    /// Multiplier on max hull/shield HP for survivability: `(1+active.health_bonus)/(1+baseline.health_bonus)`.
    pub health_max_mult: f64,
}

impl Default for OfficerStatRoundDelta {
    fn default() -> Self {
        Self {
            attack_pre_mult_add: 0.0,
            defense_armor_add: 0.0,
            defense_shield_deflection_add: 0.0,
            defense_dodge_add: 0.0,
            health_max_mult: 1.0,
        }
    }
}

impl OfficerStatRoundDelta {
    pub fn from_runtime(
        baseline: OfficerStatRuntimeBonus,
        active: OfficerStatRuntimeBonus,
    ) -> Self {
        let attack_ratio = (1.0 + active.attack_bonus) / (1.0 + baseline.attack_bonus);
        let health_ratio = (1.0 + active.health_bonus) / (1.0 + baseline.health_bonus);
        Self {
            attack_pre_mult_add: attack_ratio - 1.0,
            defense_armor_add: active.defense_armor_add - baseline.defense_armor_add,
            defense_shield_deflection_add: active.defense_shield_deflection_add
                - baseline.defense_shield_deflection_add,
            defense_dodge_add: active.defense_dodge_add - baseline.defense_dodge_add,
            health_max_mult: health_ratio,
        }
    }

    pub fn is_effectively_zero(self) -> bool {
        self.attack_pre_mult_add.abs() <= f64::EPSILON
            && self.defense_armor_add.abs() <= f64::EPSILON
            && self.defense_shield_deflection_add.abs() <= f64::EPSILON
            && self.defense_dodge_add.abs() <= f64::EPSILON
            && (self.health_max_mult - 1.0).abs() <= f64::EPSILON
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
    pub profile: PlayerProfile,
    pub static_buffs: HashMap<String, f64>,
    pub static_pending: Vec<PendingOfficerStatContribution>,
    pub opponent_enemy_pending: Vec<PendingOfficerStatContribution>,
    pub dynamic_contributions: Vec<DynamicOfficerStatContribution>,
    pub static_cond_ctx: OfficerStatConditionContext,
    pub baseline_osr: OfficerStatRuntimeBonus,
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
    ) -> Option<Self> {
        if ship.officer_bonus.is_empty() || dynamic_contributions.is_empty() {
            return None;
        }
        let baseline_osr = crate::data::profile::compute_officer_stat_runtime_bonus_with_officers(
            totals,
            bridge_totals,
            officer_rows,
            ship,
            profile,
            ship.faction.as_deref(),
            static_buffs,
            static_pending,
            &static_cond_ctx,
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
            profile: profile.clone(),
            static_buffs: static_buffs.clone(),
            static_pending: static_pending.to_vec(),
            opponent_enemy_pending: opponent_enemy_pending.to_vec(),
            dynamic_contributions: dynamic_contributions.to_vec(),
            static_cond_ctx,
            baseline_osr,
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
                    value: c.value,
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
        OfficerStatRoundDelta::from_runtime(self.baseline_osr, active)
    }
}

/// Scale attacker max hull/shield HP for one round of a dynamic officer-stat health gate.
///
/// Uses the proportional assumption documented in `docs/OFFICER_STAT_FORMULA.md` § Phase 4d:
/// current remaining hull/shield scale with max so HP fraction is preserved when the gate turns on.
///
/// Returns the pre-apply max hull HP so the combat loop can restore base max at round end while
/// keeping absolute current HP (incoming damage during the gate is not re-scaled on revert).
pub(crate) fn apply_health_max_mult_to_attacker(
    attacker: &mut Combatant,
    mult: f64,
    total_attacker_hull_damage: &mut f64,
    attacker_shield_remaining: &mut f64,
) -> Option<f64> {
    if !mult.is_finite() || (mult - 1.0).abs() <= f64::EPSILON {
        return None;
    }
    let base_max_hull = attacker.hull_health;
    attacker.hull_health *= mult;
    *total_attacker_hull_damage *= mult;
    if attacker.shield_health > 0.0 {
        attacker.shield_health *= mult;
        *attacker_shield_remaining *= mult;
    }
    Some(base_max_hull)
}

/// Undo a prior [`apply_health_max_mult_to_attacker`] at round end: restore base max hull while
/// preserving absolute remaining HP/shield from the gated round.
pub(crate) fn revert_health_max_mult_on_attacker(
    attacker: &mut Combatant,
    base_max_hull: f64,
    mult: f64,
    total_attacker_hull_damage: &mut f64,
    attacker_shield_remaining: &mut f64,
) {
    if !mult.is_finite() || (mult - 1.0).abs() <= f64::EPSILON {
        return;
    }
    let hull_remaining = (attacker.hull_health - *total_attacker_hull_damage).max(0.0);
    attacker.hull_health = base_max_hull.max(0.0);
    *total_attacker_hull_damage = (base_max_hull - hull_remaining).max(0.0);

    if attacker.shield_health > 0.0 {
        let shield_remaining = attacker_shield_remaining.max(0.0);
        let base_max_shield = attacker.shield_health / mult;
        attacker.shield_health = base_max_shield.max(0.0);
        *attacker_shield_remaining = shield_remaining.min(base_max_shield);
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
        let expected = 2.0 / 1.5 - 1.0;
        assert!(
            (context
                .delta_for_timing(&combat, TimingWindow::RoundStart)
                .attack_pre_mult_add
                - expected)
                .abs()
                < 1e-12
        );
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

    #[test]
    fn health_max_mult_apply_revert_preserves_hull_fraction() {
        let mut attacker = Combatant {
            id: "att".into(),
            hull_health: 10_000.0,
            shield_health: 4_000.0,
            ..Combatant::default()
        };
        let mut hull_damage = 2_500.0;
        let mut shield_rem = 1_000.0;
        let before_frac = (attacker.hull_health - hull_damage) / attacker.hull_health;

        assert!(apply_health_max_mult_to_attacker(
            &mut attacker,
            1.25,
            &mut hull_damage,
            &mut shield_rem,
        )
        .is_some());
        let mid_frac = (attacker.hull_health - hull_damage) / attacker.hull_health;
        assert!((mid_frac - before_frac).abs() < 1e-9);

        hull_damage += 2_000.0;
        revert_health_max_mult_on_attacker(
            &mut attacker,
            10_000.0,
            1.25,
            &mut hull_damage,
            &mut shield_rem,
        );
        assert!((attacker.hull_health - 10_000.0).abs() < 1e-9);
        assert!((attacker.hull_health - hull_damage - 7_375.0).abs() < 1e-9);
    }
}
