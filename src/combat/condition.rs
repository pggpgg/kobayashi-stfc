//! Central **condition evaluation** and shared construction for combat gating.
//!
//! Runtime checks for [`AbilityCondition`] use [`evaluate_ability_condition`] only. Data layers
//! ([`ShipAbility`](crate::data::ship::ShipAbility), [`ResearchBonusConditionKey`]) build the same
//! enum via [`ability_condition_from_ship_ability`] and [`ability_condition_from_research_bonus_key`]
//! so morale, burning, hull breach, faction, class, and round caps do not diverge across importers.

use crate::combat::abilities::{AbilityCondition, CombatContext};
use crate::combat::hostile_tags::required_mask_from_condition_slugs;
use crate::combat::types::{CombatGameContext, OpponentFactionTag, ShipType, MAX_COMBAT_ROUNDS};
use crate::data::research::ResearchBonusConditionKey;
use crate::data::ship::ShipAbility;

/// Collapse a list of conditions into `None`, a single arm, or [`AbilityCondition::And`].
/// Preserves caller push order inside the `And` vector.
pub fn combine_optional_and(parts: Vec<AbilityCondition>) -> Option<AbilityCondition> {
    match parts.len() {
        0 => None,
        1 => Some(parts[0].clone()),
        _ => Some(AbilityCondition::And(parts)),
    }
}

/// Map LCARS / effect stat keys to current fractional HP (0..=1) for condition checks.
/// Unknown keys return [`None`] (treated as false by stat threshold arms in [`evaluate_ability_condition`]).
pub fn stat_pct_for_condition(stat: &str, ctx: &CombatContext) -> Option<f64> {
    match stat {
        "shield_hp" | "shield" => Some(ctx.defender_shield_pct),
        "hull_hp" | "hull" => Some(ctx.defender_hull_pct),
        "attacker_shield_hp" => Some(ctx.attacker_shield_pct),
        "attacker_hull_hp" => Some(ctx.attacker_hull_pct),
        "attacker_hull_pct_of_fight_start" => ctx.attacker_hull_pct_of_fight_start,
        _ => None,
    }
}

/// Inclusive round index bounds (1-based combat rounds use `min: 1`).
#[inline]
pub fn round_index_in_inclusive_range(round_index: u32, min: u32, max: u32) -> bool {
    round_index >= min && round_index <= max
}

/// Inclusive “first N combat rounds” where rounds are 1-based: `round_index` in `1..=n`.
/// Matches [`AbilityCondition::RoundRange`] with `min: 1`, `max: n` when `n > 0`.
pub fn round_in_inclusive_first_n(round_index: u32, n: u32) -> bool {
    n > 0 && round_index_in_inclusive_range(round_index, 1, n)
}

/// Single entry point for [`AbilityCondition`] during combat resolution.
pub fn evaluate_ability_condition(cond: &AbilityCondition, ctx: &CombatContext) -> bool {
    // An unavailable input must not become true through `Not` or through an
    // unrelated branch of a compound gate. The caller reports unsupported
    // combat effects separately; evaluation itself fails closed.
    // This check walks the whole tree, so the recursion below does not repeat it.
    !condition_input_unavailable(cond, ctx) && evaluate_available_condition(cond, ctx)
}

/// Evaluate a tree whose inputs are all available (see [`condition_input_unavailable`]).
fn evaluate_available_condition(cond: &AbilityCondition, ctx: &CombatContext) -> bool {
    match cond {
        AbilityCondition::StatBelow {
            stat,
            threshold_pct,
        } => stat_pct_for_condition(stat.as_str(), ctx).is_some_and(|pct| pct < *threshold_pct),
        AbilityCondition::StatAbove {
            stat,
            threshold_pct,
        } => stat_pct_for_condition(stat.as_str(), ctx).is_some_and(|pct| pct > *threshold_pct),
        AbilityCondition::RoundRange { min, max } => {
            round_index_in_inclusive_range(ctx.round_index, *min, *max)
        }
        AbilityCondition::MoraleActive => ctx.attacker_morale_active,
        AbilityCondition::DefenderBurning => ctx.defender_burning_active,
        AbilityCondition::DefenderHullBreach => ctx.defender_hull_breach_active,
        AbilityCondition::AttackerBurning => ctx.attacker_burning_active,
        AbilityCondition::AttackerHullBreach => ctx.attacker_hull_breach_active,
        AbilityCondition::DefenderAssimilated => ctx.defender_assimilated_active,
        AbilityCondition::DefenderFactionIs(expected) => ctx.defender_faction == *expected,
        AbilityCondition::AttackerOwnerFactionIs(expected) => {
            ctx.attacker_owner_faction == *expected
        }
        AbilityCondition::DefenderHullFactionIdIs(expected) => {
            ctx.defender_hull_faction_id == *expected
        }
        AbilityCondition::DefenderHullGradeIs(expected) => {
            *expected != 0 && ctx.defender_hull_grade == *expected
        }
        AbilityCondition::DefenderShipTypeIs(expected) => ctx.defender_ship_type == *expected,
        AbilityCondition::AttackerShipTypeIs(expected) => ctx.attacker_ship_type == *expected,
        AbilityCondition::AttackerShipIdIs(expected) => *ctx.attacker_ship_id == *expected,
        AbilityCondition::DefenderIsNpcHostile => ctx.defender_is_npc_hostile,
        AbilityCondition::DefenderIsPlayerShip => ctx.defender_is_player_ship,
        AbilityCondition::AttackerOfficerTalNotOnBridge => {
            !ctx.attacker_tal_assigned_captain_or_bridge
        }
        AbilityCondition::DefenderHostileTagsAllPresent { required_mask } => {
            *required_mask != 0
                && (ctx.defender_hostile_tag_mask & *required_mask) == *required_mask
        }
        AbilityCondition::EngagementIncludes(tag) => ctx.engagement_enemy_types.contains(*tag),
        AbilityCondition::CombatBattleTypeAny(allowed) => {
            if allowed.is_empty() {
                return false;
            }
            ctx.combat_battle_type_id
                .map(|id| allowed.contains(&id))
                .unwrap_or(false)
        }
        AbilityCondition::DefenderLevelAtMost(max_level) => ctx
            .defender_level
            .map(|level| level <= *max_level)
            .unwrap_or(false),
        AbilityCondition::AttackerIsDefending => ctx.attacker_is_defending,
        AbilityCondition::AttackerIsAttacking => !ctx.attacker_is_defending,
        AbilityCondition::AttackerAtStation => ctx.attacker_at_station,
        AbilityCondition::CombatGameContextIs(expected) => ctx.combat_game_context == *expected,
        AbilityCondition::LiteralBool(v) => *v,
        AbilityCondition::Not(inner) => !evaluate_available_condition(inner, ctx),
        AbilityCondition::And(conds) => conds.iter().all(|c| evaluate_available_condition(c, ctx)),
        AbilityCondition::Or(conds) => conds.iter().any(|c| evaluate_available_condition(c, ctx)),
    }
}

/// Whether evaluation needs scenario data absent from this combat context.
pub fn condition_input_unavailable(cond: &AbilityCondition, ctx: &CombatContext) -> bool {
    match cond {
        AbilityCondition::CombatBattleTypeAny(ids) => {
            ids.is_empty() || ctx.combat_battle_type_id.is_none()
        }
        AbilityCondition::DefenderLevelAtMost(_) => ctx.defender_level.is_none(),
        AbilityCondition::StatBelow { stat, .. } | AbilityCondition::StatAbove { stat, .. }
            if stat == "attacker_hull_pct_of_fight_start" =>
        {
            ctx.attacker_hull_pct_of_fight_start.is_none()
        }
        AbilityCondition::Not(inner) => condition_input_unavailable(inner, ctx),
        AbilityCondition::And(parts) | AbilityCondition::Or(parts) => parts
            .iter()
            .any(|part| condition_input_unavailable(part, ctx)),
        _ => false,
    }
}

/// Result of partially evaluating scenario-invariant terms of an [`AbilityCondition`] once at
/// [`crate::combat::PreCombatSetup`] construction time.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum FoldedCondition {
    AlwaysTrue,
    AlwaysFalse,
    Dynamic(AbilityCondition),
}

/// True if the condition tree references a scenario-constant input that is absent in `ctx`
/// (`CombatBattleTypeAny` or `DefenderLevelAtMost` when unavailable). Because
/// [`evaluate_ability_condition`] fails closed at the root whenever *any* sub-node is unavailable,
/// the entire tree is guaranteed `AlwaysFalse` across every round of this fight.
fn has_static_unavailable_input(cond: &AbilityCondition, ctx: &CombatContext) -> bool {
    match cond {
        AbilityCondition::CombatBattleTypeAny(ids) => {
            ids.is_empty() || ctx.combat_battle_type_id.is_none()
        }
        AbilityCondition::DefenderLevelAtMost(_) => ctx.defender_level.is_none(),
        AbilityCondition::Not(inner) => has_static_unavailable_input(inner, ctx),
        AbilityCondition::And(parts) | AbilityCondition::Or(parts) => parts
            .iter()
            .any(|part| has_static_unavailable_input(part, ctx)),
        _ => false,
    }
}

/// True if the tree references `attacker_hull_pct_of_fight_start`, whose availability changes
/// between timing windows (`Some` at round start when fight-start hull > 0, `None` elsewhere).
fn has_dynamic_unavailable_input(cond: &AbilityCondition) -> bool {
    match cond {
        AbilityCondition::StatBelow { stat, .. } | AbilityCondition::StatAbove { stat, .. } => {
            stat == "attacker_hull_pct_of_fight_start"
        }
        AbilityCondition::Not(inner) => has_dynamic_unavailable_input(inner),
        AbilityCondition::And(parts) | AbilityCondition::Or(parts) => {
            parts.iter().any(has_dynamic_unavailable_input)
        }
        _ => false,
    }
}

fn fold_static_inner(cond: &AbilityCondition, ctx: &CombatContext) -> FoldedCondition {
    match cond {
        AbilityCondition::DefenderFactionIs(expected) => {
            if ctx.defender_faction == *expected {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::AttackerOwnerFactionIs(expected) => {
            if ctx.attacker_owner_faction == *expected {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::DefenderHullFactionIdIs(expected) => {
            if ctx.defender_hull_faction_id == *expected {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::DefenderHullGradeIs(expected) => {
            if *expected != 0 && ctx.defender_hull_grade == *expected {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::DefenderShipTypeIs(expected) => {
            if ctx.defender_ship_type == *expected {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::AttackerShipTypeIs(expected) => {
            if ctx.attacker_ship_type == *expected {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::AttackerShipIdIs(expected) => {
            if *ctx.attacker_ship_id == *expected {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::DefenderIsNpcHostile => {
            if ctx.defender_is_npc_hostile {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::DefenderIsPlayerShip => {
            if ctx.defender_is_player_ship {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::AttackerOfficerTalNotOnBridge => {
            if !ctx.attacker_tal_assigned_captain_or_bridge {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::DefenderHostileTagsAllPresent { required_mask } => {
            if *required_mask != 0
                && (ctx.defender_hostile_tag_mask & *required_mask) == *required_mask
            {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::EngagementIncludes(tag) => {
            if ctx.engagement_enemy_types.contains(*tag) {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::CombatBattleTypeAny(allowed) => {
            if !allowed.is_empty()
                && ctx
                    .combat_battle_type_id
                    .is_some_and(|id| allowed.contains(&id))
            {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::DefenderLevelAtMost(max_level) => {
            if ctx.defender_level.is_some_and(|level| level <= *max_level) {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::AttackerIsDefending => {
            if ctx.attacker_is_defending {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::AttackerIsAttacking => {
            if !ctx.attacker_is_defending {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::AttackerAtStation => {
            if ctx.attacker_at_station {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::CombatGameContextIs(expected) => {
            if ctx.combat_game_context == *expected {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::LiteralBool(v) => {
            if *v {
                FoldedCondition::AlwaysTrue
            } else {
                FoldedCondition::AlwaysFalse
            }
        }
        AbilityCondition::Not(inner) => match fold_static_inner(inner, ctx) {
            FoldedCondition::AlwaysTrue => FoldedCondition::AlwaysFalse,
            FoldedCondition::AlwaysFalse => FoldedCondition::AlwaysTrue,
            FoldedCondition::Dynamic(d) => {
                FoldedCondition::Dynamic(AbilityCondition::Not(Box::new(d)))
            }
        },
        AbilityCondition::And(parts) => {
            let mut remaining = Vec::with_capacity(parts.len());
            for part in parts {
                match fold_static_inner(part, ctx) {
                    FoldedCondition::AlwaysFalse => return FoldedCondition::AlwaysFalse,
                    FoldedCondition::AlwaysTrue => {}
                    FoldedCondition::Dynamic(d) => remaining.push(d),
                }
            }
            match remaining.len() {
                0 => FoldedCondition::AlwaysTrue,
                1 => FoldedCondition::Dynamic(remaining.pop().unwrap()),
                _ => FoldedCondition::Dynamic(AbilityCondition::And(remaining)),
            }
        }
        AbilityCondition::Or(parts) => {
            let mut remaining = Vec::with_capacity(parts.len());
            for part in parts {
                match fold_static_inner(part, ctx) {
                    FoldedCondition::AlwaysTrue => return FoldedCondition::AlwaysTrue,
                    FoldedCondition::AlwaysFalse => {}
                    FoldedCondition::Dynamic(d) => remaining.push(d),
                }
            }
            match remaining.len() {
                0 => FoldedCondition::AlwaysFalse,
                1 => FoldedCondition::Dynamic(remaining.pop().unwrap()),
                _ => FoldedCondition::Dynamic(AbilityCondition::Or(remaining)),
            }
        }
        AbilityCondition::StatBelow { .. }
        | AbilityCondition::StatAbove { .. }
        | AbilityCondition::RoundRange { .. }
        | AbilityCondition::MoraleActive
        | AbilityCondition::DefenderBurning
        | AbilityCondition::DefenderHullBreach
        | AbilityCondition::AttackerBurning
        | AbilityCondition::AttackerHullBreach
        | AbilityCondition::DefenderAssimilated => FoldedCondition::Dynamic(cond.clone()),
    }
}

/// Partially evaluate all scenario-invariant gates in `cond` against `ctx`.
///
/// Exact semantic equivalence: for any runtime context `rctx` sharing the scenario-invariant fields
/// of `ctx`, `evaluate_ability_condition(cond, &rctx)` equals:
/// - `true` for [`FoldedCondition::AlwaysTrue`],
/// - `false` for [`FoldedCondition::AlwaysFalse`],
/// - `evaluate_ability_condition(&d, &rctx)` for [`FoldedCondition::Dynamic(d)`].
pub(crate) fn fold_static_condition(
    cond: &AbilityCondition,
    ctx: &CombatContext,
) -> FoldedCondition {
    if has_static_unavailable_input(cond, ctx) {
        return FoldedCondition::AlwaysFalse;
    }
    if has_dynamic_unavailable_input(cond) {
        return FoldedCondition::Dynamic(cond.clone());
    }
    fold_static_inner(cond, ctx)
}

/// True if `cond` inspects any status flag that can change during round-start proc/morale rolls
/// (`attacker_morale_active`, `defender_morale_active`, burning, hull breach, or assimilated).
/// When false for every row in `round_start_effects`, the post-proc `full_round_start` filter is
/// guaranteed identical to the pre-proc `bench` filter.
pub(crate) fn condition_depends_on_post_proc_status(cond: &AbilityCondition) -> bool {
    match cond {
        AbilityCondition::MoraleActive
        | AbilityCondition::DefenderBurning
        | AbilityCondition::DefenderHullBreach
        | AbilityCondition::AttackerBurning
        | AbilityCondition::AttackerHullBreach
        | AbilityCondition::DefenderAssimilated => true,
        AbilityCondition::Not(inner) => condition_depends_on_post_proc_status(inner),
        AbilityCondition::And(parts) | AbilityCondition::Or(parts) => {
            parts.iter().any(condition_depends_on_post_proc_status)
        }
        _ => false,
    }
}

/// Hull ability catalog / normalized [`ShipAbility`] → runtime [`AbilityCondition`] (AND of all set gates).
///
/// Unknown slugs in any slug-based gate (faction, hull class, hostile tags, game context) fail
/// closed (`LiteralBool(false)`); the data validator also reports them.
pub fn ability_condition_from_ship_ability(ability: &ShipAbility) -> Option<AbilityCondition> {
    let mut parts: Vec<AbilityCondition> = Vec::new();
    if ability.condition_morale {
        parts.push(AbilityCondition::MoraleActive);
    }
    if ability.condition_defender_burning {
        parts.push(AbilityCondition::DefenderBurning);
    }
    if ability.condition_defender_hull_breach {
        parts.push(AbilityCondition::DefenderHullBreach);
    }
    // Slug gates fail closed: an unrecognised slug must never widen the ability to unconditional.
    if let Some(ref slug) = ability.condition_opponent_faction {
        parts.push(match OpponentFactionTag::from_data_slug(slug) {
            Some(tag) => AbilityCondition::DefenderFactionIs(tag),
            None => AbilityCondition::LiteralBool(false),
        });
    }
    if let Some(ref slug) = ability.condition_opponent_ship_class {
        parts.push(match ShipType::from_data_slug(slug) {
            Some(st) => AbilityCondition::DefenderShipTypeIs(st),
            None => AbilityCondition::LiteralBool(false),
        });
    }
    if let Some(ref slug) = ability.condition_opponent_ship_class_not {
        parts.push(match ShipType::from_data_slug(slug) {
            Some(st) => AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(st))),
            None => AbilityCondition::LiteralBool(false),
        });
    }
    if ability.condition_defender_is_npc_hostile {
        parts.push(AbilityCondition::DefenderIsNpcHostile);
    }
    if ability.condition_defender_is_player_ship {
        parts.push(AbilityCondition::DefenderIsPlayerShip);
    }
    if let Some(ref tags) = ability.condition_opponent_hostile_tags {
        if !tags.is_empty() {
            parts.push(match required_mask_from_condition_slugs(tags) {
                Some(mask) => AbilityCondition::DefenderHostileTagsAllPresent {
                    required_mask: mask,
                },
                None => AbilityCondition::LiteralBool(false),
            });
        }
    }
    if let Some(ref slug) = ability.condition_game_context {
        parts.push(match CombatGameContext::from_data_slug(slug) {
            Some(ctx) => AbilityCondition::CombatGameContextIs(ctx),
            None => AbilityCondition::LiteralBool(false),
        });
    }
    if let Some(n) = ability.round_cap.filter(|&n| n > 0) {
        let max_r = n.min(MAX_COMBAT_ROUNDS);
        parts.push(AbilityCondition::RoundRange { min: 1, max: max_r });
    }
    combine_optional_and(parts)
}

/// Research conditional crit rows → same [`AbilityCondition`] tree used by officers and ship seats.
///
/// Push order matches [`ability_condition_from_ship_ability`] (morale / burning / hull breach,
/// then faction / class) so combined `And` trees stay consistent across importers. Round caps are
/// ship-only and do not appear on research keys.
pub fn ability_condition_from_research_bonus_key(
    key: &ResearchBonusConditionKey,
) -> Option<AbilityCondition> {
    let mut parts: Vec<AbilityCondition> = Vec::new();
    if key.requires_morale {
        parts.push(AbilityCondition::MoraleActive);
    }
    if key.requires_defender_burning {
        parts.push(AbilityCondition::DefenderBurning);
    }
    if key.requires_defender_hull_breach {
        parts.push(AbilityCondition::DefenderHullBreach);
    }
    if let Some(ref slug) = key.defender_faction {
        let tag = OpponentFactionTag::from_data_slug(slug)?;
        parts.push(AbilityCondition::DefenderFactionIs(tag));
    }
    if let Some(ref slug) = key.defender_ship_class {
        let st = ShipType::from_data_slug(slug)?;
        parts.push(AbilityCondition::DefenderShipTypeIs(st));
    }
    push_research_attacker_owner_faction_conditions(&mut parts, key);
    combine_optional_and(parts)
}

fn push_research_attacker_owner_faction_conditions(
    parts: &mut Vec<AbilityCondition>,
    key: &ResearchBonusConditionKey,
) {
    let mut tags: Vec<OpponentFactionTag> = Vec::new();
    if !key.attacker_factions.is_empty() {
        for raw in &key.attacker_factions {
            if let Some(t) = OpponentFactionTag::from_data_slug(raw) {
                tags.push(t);
            }
        }
    } else if let Some(ref raw) = key.attacker_faction {
        if let Some(t) = OpponentFactionTag::from_data_slug(raw) {
            tags.push(t);
        }
    }
    match tags.len() {
        0 => {}
        1 => parts.push(AbilityCondition::AttackerOwnerFactionIs(tags[0])),
        _ => parts.push(AbilityCondition::Or(
            tags.into_iter()
                .map(AbilityCondition::AttackerOwnerFactionIs)
                .collect(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::abilities::{AbilityCondition, CombatContext};
    use crate::combat::types::{EnemyTypes, OpponentFactionTag, ShipType};

    fn sample_ctx() -> CombatContext {
        CombatContext {
            round_index: 3,
            defender_hull_pct: 0.4,
            defender_shield_pct: 0.8,
            attacker_hull_pct: 0.9,
            attacker_hull_pct_of_fight_start: None,
            attacker_shield_pct: 0.1,
            attacker_morale_active: true,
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
            defender_ship_type: ShipType::Battleship,
            attacker_ship_type: ShipType::Explorer,
            attacker_ship_id: std::sync::Arc::from("test_ship"),
            defender_is_npc_hostile: true,
            defender_is_player_ship: false,
            attacker_tal_assigned_captain_or_bridge: false,
            defender_hostile_tag_mask: 0,
            engagement_enemy_types: std::sync::Arc::new(EnemyTypes::default()),
            combat_battle_type_id: None,
            defender_level: None,
            combat_game_context: crate::combat::CombatGameContext::OpenSpace,
            attacker_is_defending: false,
            attacker_at_station: false,
        }
    }

    #[test]
    fn combine_optional_and_empty_none_singleton_and() {
        assert!(combine_optional_and(vec![]).is_none());
        let m = AbilityCondition::MoraleActive;
        assert_eq!(combine_optional_and(vec![m.clone()]), Some(m.clone()));
        let anded =
            combine_optional_and(vec![m.clone(), AbilityCondition::DefenderBurning]).unwrap();
        assert_eq!(
            anded,
            AbilityCondition::And(vec![m, AbilityCondition::DefenderBurning])
        );
    }

    #[test]
    fn stat_pct_for_condition_known_and_unknown() {
        let ctx = sample_ctx();
        assert!((stat_pct_for_condition("hull_hp", &ctx).unwrap() - 0.4).abs() < 1e-12);
        assert!(stat_pct_for_condition("unknown_stat", &ctx).is_none());
    }

    #[test]
    fn enemy_hull_threshold_uses_enemy_not_attacker_and_is_strict() {
        let mut ctx = sample_ctx();
        let cond = AbilityCondition::StatBelow {
            stat: "hull_hp".into(),
            threshold_pct: 0.6,
        };
        ctx.attacker_hull_pct = 0.5;
        ctx.defender_hull_pct = 0.8;
        assert!(!evaluate_ability_condition(&cond, &ctx));
        ctx.attacker_hull_pct = 0.8;
        ctx.defender_hull_pct = 0.5;
        assert!(evaluate_ability_condition(&cond, &ctx));
        ctx.defender_hull_pct = 0.6;
        assert!(!evaluate_ability_condition(&cond, &ctx));
    }

    #[test]
    fn round_in_inclusive_first_n_matches_round_range_min_1() {
        for n in [1u32, 5u32, 15u32] {
            for r in 1u32..=n {
                assert!(
                    round_in_inclusive_first_n(r, n),
                    "r={r} n={n} should be in range"
                );
                let rr = AbilityCondition::RoundRange { min: 1, max: n };
                assert!(evaluate_ability_condition(
                    &rr,
                    &CombatContext {
                        round_index: r,
                        ..sample_ctx()
                    }
                ));
            }
            assert!(!round_in_inclusive_first_n(n + 1, n));
            assert!(!round_in_inclusive_first_n(0, n));
        }
        assert!(!round_in_inclusive_first_n(1, 0));
    }

    #[test]
    fn evaluate_ability_condition_matches_impl_delegate() {
        let ctx = sample_ctx();
        let cond = AbilityCondition::And(vec![
            AbilityCondition::MoraleActive,
            AbilityCondition::DefenderShipTypeIs(ShipType::Battleship),
        ]);
        assert_eq!(cond.evaluate(&ctx), evaluate_ability_condition(&cond, &ctx));
    }

    #[test]
    fn attacker_officer_tal_not_on_bridge_evaluates_from_context() {
        let mut ctx = sample_ctx();
        ctx.attacker_tal_assigned_captain_or_bridge = false;
        assert!(evaluate_ability_condition(
            &AbilityCondition::AttackerOfficerTalNotOnBridge,
            &ctx
        ));
        ctx.attacker_tal_assigned_captain_or_bridge = true;
        assert!(!evaluate_ability_condition(
            &AbilityCondition::AttackerOfficerTalNotOnBridge,
            &ctx
        ));
    }

    #[test]
    fn attacker_burning_and_hull_breach_evaluate_from_context() {
        let mut ctx = sample_ctx();
        ctx.attacker_burning_active = true;
        ctx.attacker_hull_breach_active = false;
        assert!(evaluate_ability_condition(
            &AbilityCondition::AttackerBurning,
            &ctx
        ));
        assert!(!evaluate_ability_condition(
            &AbilityCondition::AttackerHullBreach,
            &ctx
        ));
        ctx.attacker_hull_breach_active = true;
        assert!(evaluate_ability_condition(
            &AbilityCondition::AttackerHullBreach,
            &ctx
        ));
    }

    #[test]
    fn defender_hull_faction_id_is_evaluates_from_context() {
        let mut ctx = sample_ctx();
        ctx.defender_hull_faction_id = 1750120904;
        assert!(evaluate_ability_condition(
            &AbilityCondition::DefenderHullFactionIdIs(1750120904),
            &ctx
        ));
        assert!(!evaluate_ability_condition(
            &AbilityCondition::DefenderHullFactionIdIs(2943562711),
            &ctx
        ));
    }

    #[test]
    fn defender_hull_grade_is_evaluates_from_context() {
        let mut ctx = sample_ctx();
        assert!(!evaluate_ability_condition(
            &AbilityCondition::DefenderHullGradeIs(6),
            &ctx
        ));
        assert!(!evaluate_ability_condition(
            &AbilityCondition::DefenderHullGradeIs(0),
            &ctx
        ));
        ctx.defender_hull_grade = 6;
        assert!(evaluate_ability_condition(
            &AbilityCondition::DefenderHullGradeIs(6),
            &ctx
        ));
        assert!(!evaluate_ability_condition(
            &AbilityCondition::DefenderHullGradeIs(5),
            &ctx
        ));
    }

    #[test]
    fn defender_assimilated_evaluates_from_context() {
        let mut ctx = sample_ctx();
        ctx.defender_assimilated_active = false;
        assert!(!evaluate_ability_condition(
            &AbilityCondition::DefenderAssimilated,
            &ctx
        ));
        ctx.defender_assimilated_active = true;
        assert!(evaluate_ability_condition(
            &AbilityCondition::DefenderAssimilated,
            &ctx
        ));
    }

    #[test]
    fn literal_bool_is_constant_across_context() {
        let ctx = sample_ctx();
        assert!(evaluate_ability_condition(
            &AbilityCondition::LiteralBool(true),
            &ctx
        ));
        assert!(!evaluate_ability_condition(
            &AbilityCondition::LiteralBool(false),
            &ctx
        ));
    }

    #[test]
    fn not_defender_armada_true_when_defender_not_armada() {
        let ctx = sample_ctx();
        let cond = AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
            ShipType::Armada,
        )));
        assert!(evaluate_ability_condition(&cond, &ctx));
        let ctx_armada = CombatContext {
            defender_ship_type: ShipType::Armada,
            ..sample_ctx()
        };
        assert!(!evaluate_ability_condition(&cond, &ctx_armada));
    }

    #[test]
    fn ship_ability_and_research_key_build_same_and_tree_when_round_cap_absent() {
        let ship = ShipAbility {
            id: "t".into(),
            timing: "round_start".into(),
            effect_type: "attack_multiplier".into(),
            value: 1.0,
            duration_rounds: None,
            condition_morale: true,
            condition_defender_burning: true,
            condition_defender_hull_breach: false,
            condition_opponent_faction: Some("klingon".into()),
            condition_opponent_ship_class: Some("battleship".into()),
            condition_opponent_ship_class_not: None,
            condition_defender_is_npc_hostile: false,
            condition_defender_is_player_ship: false,
            condition_opponent_hostile_tags: None,
            condition_game_context: None,
            round_cap: None,
            level_scaled_values: None,
        };
        let from_ship = ability_condition_from_ship_ability(&ship).unwrap();
        let key = ResearchBonusConditionKey {
            attacker_ship_class: None,
            attacker_min_grade: None,
            defender_ship_class: Some("battleship".into()),
            defender_faction: Some("klingon".into()),
            attacker_faction: None,
            attacker_factions: Vec::new(),
            requires_morale: true,
            requires_defender_burning: true,
            requires_defender_hull_breach: false,
        };
        let from_research = ability_condition_from_research_bonus_key(&key).unwrap();
        assert_eq!(from_ship, from_research);
    }

    #[test]
    fn ship_ability_opponent_ship_class_not_builds_negated_ship_type_gate() {
        // "vs non-Armada hostiles" rows (e.g. Dauntless Seek and Destroy kit).
        let ship = ShipAbility {
            id: "t".into(),
            timing: "combat_begin".into(),
            effect_type: "attack_multiplier".into(),
            value: 1.0,
            duration_rounds: None,
            condition_morale: false,
            condition_defender_burning: false,
            condition_defender_hull_breach: false,
            condition_opponent_faction: None,
            condition_opponent_ship_class: None,
            condition_opponent_ship_class_not: Some("armada".into()),
            condition_defender_is_npc_hostile: false,
            condition_defender_is_player_ship: false,
            condition_opponent_hostile_tags: None,
            condition_game_context: None,
            round_cap: None,
            level_scaled_values: None,
        };
        let cond = ability_condition_from_ship_ability(&ship).unwrap();
        assert_eq!(
            cond,
            AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
                ShipType::Armada
            )))
        );
        assert!(evaluate_ability_condition(&cond, &sample_ctx()));
        let ctx_armada = CombatContext {
            defender_ship_type: ShipType::Armada,
            ..sample_ctx()
        };
        assert!(!evaluate_ability_condition(&cond, &ctx_armada));
    }

    fn blank_ship_ability() -> ShipAbility {
        ShipAbility {
            id: "t".into(),
            timing: "combat_begin".into(),
            effect_type: "attack_multiplier".into(),
            value: 1.0,
            duration_rounds: None,
            condition_morale: false,
            condition_defender_burning: false,
            condition_defender_hull_breach: false,
            condition_opponent_faction: None,
            condition_opponent_ship_class: None,
            condition_opponent_ship_class_not: None,
            condition_defender_is_npc_hostile: false,
            condition_defender_is_player_ship: false,
            condition_opponent_hostile_tags: None,
            condition_game_context: None,
            round_cap: None,
            level_scaled_values: None,
        }
    }

    #[test]
    fn ship_ability_unknown_slugs_fail_closed() {
        let bad = "definitely_not_a_slug".to_string();
        let cases: Vec<ShipAbility> = vec![
            ShipAbility {
                condition_opponent_faction: Some(bad.clone()),
                ..blank_ship_ability()
            },
            ShipAbility {
                condition_opponent_ship_class: Some(bad.clone()),
                ..blank_ship_ability()
            },
            ShipAbility {
                condition_opponent_ship_class_not: Some(bad.clone()),
                ..blank_ship_ability()
            },
            ShipAbility {
                condition_opponent_hostile_tags: Some(vec![bad.clone()]),
                ..blank_ship_ability()
            },
            ShipAbility {
                condition_game_context: Some(bad.clone()),
                ..blank_ship_ability()
            },
        ];
        for ability in cases {
            let cond = ability_condition_from_ship_ability(&ability)
                .expect("unknown slug must produce a condition, not an unconditional ability");
            assert!(
                !evaluate_ability_condition(&cond, &sample_ctx()),
                "{ability:?}"
            );
        }
    }

    #[test]
    fn ship_ability_game_context_gate_matches_only_that_context() {
        let ability = ShipAbility {
            condition_game_context: Some("takeover".into()),
            ..blank_ship_ability()
        };
        let cond = ability_condition_from_ship_ability(&ability).unwrap();
        assert_eq!(
            cond,
            AbilityCondition::CombatGameContextIs(CombatGameContext::Takeover)
        );
        let mut ctx = sample_ctx();
        assert!(!evaluate_ability_condition(&cond, &ctx));
        ctx.combat_game_context = CombatGameContext::Takeover;
        assert!(evaluate_ability_condition(&cond, &ctx));
    }

    #[test]
    fn combat_battle_type_any_evaluates_known_and_unknown_context() {
        let mut ctx = sample_ctx();
        let cond = AbilityCondition::CombatBattleTypeAny(vec![4, 9]);
        ctx.combat_battle_type_id = Some(4);
        assert!(evaluate_ability_condition(&cond, &ctx));
        ctx.combat_battle_type_id = Some(2);
        assert!(!evaluate_ability_condition(&cond, &ctx));
        ctx.combat_battle_type_id = None;
        assert!(!evaluate_ability_condition(&cond, &ctx));
        assert!(!evaluate_ability_condition(
            &AbilityCondition::Not(Box::new(cond.clone())),
            &ctx
        ));
        assert!(!evaluate_ability_condition(
            &AbilityCondition::Or(vec![AbilityCondition::LiteralBool(true), cond]),
            &ctx
        ));
    }

    #[test]
    fn defender_level_at_most_evaluates_known_and_unknown_context() {
        let mut ctx = sample_ctx();
        let cond = AbilityCondition::DefenderLevelAtMost(51);
        ctx.defender_level = Some(50);
        assert!(evaluate_ability_condition(&cond, &ctx));
        ctx.defender_level = Some(52);
        assert!(!evaluate_ability_condition(&cond, &ctx));
        ctx.defender_level = None;
        assert!(!evaluate_ability_condition(&cond, &ctx));
    }

    #[test]
    fn fold_static_condition_matches_runtime_evaluation_across_variants() {
        let mut ctx = sample_ctx();
        ctx.defender_faction = OpponentFactionTag::Klingon;
        assert_eq!(
            fold_static_condition(
                &AbilityCondition::DefenderFactionIs(OpponentFactionTag::Klingon),
                &ctx
            ),
            FoldedCondition::AlwaysTrue
        );
        assert_eq!(
            fold_static_condition(
                &AbilityCondition::DefenderFactionIs(OpponentFactionTag::Romulan),
                &ctx
            ),
            FoldedCondition::AlwaysFalse
        );
        // Compound And with static true + dynamic leaves only dynamic
        let compound = AbilityCondition::And(vec![
            AbilityCondition::DefenderIsNpcHostile,
            AbilityCondition::MoraleActive,
        ]);
        assert_eq!(
            fold_static_condition(&compound, &ctx),
            FoldedCondition::Dynamic(AbilityCondition::MoraleActive)
        );
        // Unavailable CombatBattleTypeAny fails closed even under Not / Or(true, ...)
        let unavailable = AbilityCondition::CombatBattleTypeAny(vec![4]);
        assert_eq!(
            fold_static_condition(&AbilityCondition::Not(Box::new(unavailable.clone())), &ctx),
            FoldedCondition::AlwaysFalse
        );
        assert_eq!(
            fold_static_condition(
                &AbilityCondition::Or(vec![AbilityCondition::LiteralBool(true), unavailable]),
                &ctx
            ),
            FoldedCondition::AlwaysFalse
        );
        // Dynamic unavailable stat (`attacker_hull_pct_of_fight_start`) stays dynamic even under Or(true, ...)
        let dyn_unavail = AbilityCondition::Or(vec![
            AbilityCondition::LiteralBool(true),
            AbilityCondition::StatBelow {
                stat: "attacker_hull_pct_of_fight_start".into(),
                threshold_pct: 0.5,
            },
        ]);
        assert!(matches!(
            fold_static_condition(&dyn_unavail, &ctx),
            FoldedCondition::Dynamic(_)
        ));
        assert!(condition_depends_on_post_proc_status(
            &AbilityCondition::And(vec![
                AbilityCondition::RoundRange { min: 1, max: 3 },
                AbilityCondition::MoraleActive
            ])
        ));
        assert!(!condition_depends_on_post_proc_status(
            &AbilityCondition::RoundRange { min: 1, max: 3 }
        ));
    }
}
