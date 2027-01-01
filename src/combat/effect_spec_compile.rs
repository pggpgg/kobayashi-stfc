//! Compile [`crate::data::combat_effect_spec::CombatEffectSpec`] into engine runtime structs.

use crate::combat::abilities::{
    Ability, AbilityClass, AbilityCondition, AbilityEffect, CrewSeat, CrewSeatContext,
    DamageTakenTrigger, ReactiveDamageTakenKind, WeaponTypeScope, NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use crate::combat::condition::combine_optional_and;
use crate::combat::types::{
    enemy_type_from_engagement_slug, CombatGameContext, OpponentFactionTag, ShipType,
};
use crate::combat::TimingWindow;
use crate::data::combat_effect_spec::{
    AbilityConditionSpec, AbilityModifierSpec, AbilityOperationSpec, AbilityTargetSpec,
    AbilityTriggerSpec, CombatEffectSpec, DamageTakenTriggerKind, DurationSpec, ValueSpec,
};
use crate::data::ship_ability_resolve;

/// Default T'Ana / Zeph style weights when LCARS omits `multi_state`.
pub const DEFAULT_RANDOM_STATE_WEIGHTS: &[(u32, u32)] = &[(8, 8), (4, 4), (2, 2)];

/// `(state_id, weight)` pairs for [`crate::combat::AbilityEffect::RandomDefenderState`], built from
/// the typed `officer.random_state_weights` (each id is also its own weight). Empty → defaults.
pub fn random_state_weighted_outcomes(weights: &[u32]) -> Vec<(u32, u32)> {
    if weights.is_empty() {
        return DEFAULT_RANDOM_STATE_WEIGHTS.to_vec();
    }
    weights.iter().map(|&id| (id, id)).collect()
}

#[derive(Debug, Clone, PartialEq)]
pub enum EffectSpecCompileError {
    UnsupportedTrigger(AbilityTriggerSpec),
    UnsupportedModifierOperation {
        modifier: AbilityModifierSpec,
        operation: AbilityOperationSpec,
    },
    MissingScalarValue,
    UnsupportedValueShape,
    UnknownFactionSlug(String),
    UnknownHostileTag(String),
    UnknownShipTypeSlug(String),
    UnknownEngagementSlug(String),
    UnknownGameContextSlug(String),
    EmptyConditionParts,
    StfcCcTokenNotCompilable {
        token: String,
    },
}

impl std::fmt::Display for EffectSpecCompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnsupportedTrigger(t) => {
                write!(f, "unsupported trigger {t:?} for this compile path")
            }
            Self::UnsupportedModifierOperation {
                modifier,
                operation,
            } => {
                write!(
                    f,
                    "unsupported modifier/operation pair: {modifier:?} + {operation:?}"
                )
            }
            Self::MissingScalarValue => write!(f, "value.scalar required for this compile path"),
            Self::UnsupportedValueShape => {
                write!(f, "by_rank / table values require LCARS resolution path")
            }
            Self::UnknownFactionSlug(s) => write!(f, "unknown defender faction slug '{s}'"),
            Self::UnknownHostileTag(s) => write!(f, "unknown hostile tag '{s}'"),
            Self::UnknownShipTypeSlug(s) => write!(f, "unknown ship class slug '{s}'"),
            Self::UnknownEngagementSlug(s) => write!(f, "unknown engagement enemy_type slug '{s}'"),
            Self::UnknownGameContextSlug(s) => write!(f, "unknown combat game_context slug '{s}'"),
            Self::EmptyConditionParts => write!(f, "condition list produced no runtime gates"),
            Self::StfcCcTokenNotCompilable { token } => write!(
                f,
                "stfc.cc condition token has no AbilityCondition mapping yet: {token}"
            ),
        }
    }
}

impl std::error::Error for EffectSpecCompileError {}

/// Map canonical trigger tokens to engine timing. [`AbilityTriggerSpec::ShipLaunched`] is the
/// cheat-sheet “default ship” trigger and matches [`TimingWindow::CombatBegin`].
pub fn compile_trigger(
    trigger: AbilityTriggerSpec,
) -> Result<TimingWindow, EffectSpecCompileError> {
    match trigger {
        AbilityTriggerSpec::CombatBegin | AbilityTriggerSpec::ShipLaunched => {
            Ok(TimingWindow::CombatBegin)
        }
        AbilityTriggerSpec::RoundStart => Ok(TimingWindow::RoundStart),
        AbilityTriggerSpec::AttackPhase => Ok(TimingWindow::AttackPhase),
        AbilityTriggerSpec::AfterSubround => Ok(TimingWindow::AfterSubround),
        AbilityTriggerSpec::DefensePhase => Ok(TimingWindow::DefensePhase),
        AbilityTriggerSpec::RoundEnd => Ok(TimingWindow::RoundEnd),
        AbilityTriggerSpec::ShieldBreak => Ok(TimingWindow::ShieldBreak),
        AbilityTriggerSpec::SelfShieldBreak => Ok(TimingWindow::SelfShieldBreak),
        AbilityTriggerSpec::Kill => Ok(TimingWindow::Kill),
        AbilityTriggerSpec::HullBreach => Ok(TimingWindow::HullBreach),
        AbilityTriggerSpec::ReceiveDamage => Ok(TimingWindow::ReceiveDamage),
        AbilityTriggerSpec::CombatEnd => Ok(TimingWindow::CombatEnd),
    }
}

fn scalar_fraction(value: &ValueSpec) -> Result<f64, EffectSpecCompileError> {
    value
        .scalar
        .filter(|v| v.is_finite())
        .ok_or(EffectSpecCompileError::MissingScalarValue)
}

/// Compile a condition tree used in JSON / research specs.
pub fn compile_condition(
    spec: &AbilityConditionSpec,
) -> Result<AbilityCondition, EffectSpecCompileError> {
    match spec {
        AbilityConditionSpec::MoraleActive => Ok(AbilityCondition::MoraleActive),
        AbilityConditionSpec::DefenderBurning => Ok(AbilityCondition::DefenderBurning),
        AbilityConditionSpec::DefenderHullBreach => Ok(AbilityCondition::DefenderHullBreach),
        AbilityConditionSpec::AttackerBurning => Ok(AbilityCondition::AttackerBurning),
        AbilityConditionSpec::AttackerHullBreach => Ok(AbilityCondition::AttackerHullBreach),
        AbilityConditionSpec::DefenderAssimilated => Ok(AbilityCondition::DefenderAssimilated),
        AbilityConditionSpec::DefenderIsNpcHostile => Ok(AbilityCondition::DefenderIsNpcHostile),
        AbilityConditionSpec::DefenderIsPlayerShip => Ok(AbilityCondition::DefenderIsPlayerShip),
        AbilityConditionSpec::AttackerOfficerTalNotOnBridge => {
            Ok(AbilityCondition::AttackerOfficerTalNotOnBridge)
        }
        AbilityConditionSpec::LiteralBool { value } => Ok(AbilityCondition::LiteralBool(*value)),
        // Weapon-type gates are extracted out-of-band into `Ability.weapon_scope`
        // ([`weapon_scope_from_conditions`]); inside the tree they are always-true so
        // nesting under And/Or/Not stays sound.
        AbilityConditionSpec::AttackerWeaponScope { .. } => Ok(AbilityCondition::LiteralBool(true)),
        AbilityConditionSpec::DefenderShipTypeIs { ship_type } => {
            let st = ShipType::from_data_slug(ship_type)
                .ok_or_else(|| EffectSpecCompileError::UnknownShipTypeSlug(ship_type.clone()))?;
            Ok(AbilityCondition::DefenderShipTypeIs(st))
        }
        AbilityConditionSpec::AttackerShipTypeIs { ship_type } => {
            let st = ShipType::from_data_slug(ship_type)
                .ok_or_else(|| EffectSpecCompileError::UnknownShipTypeSlug(ship_type.clone()))?;
            Ok(AbilityCondition::AttackerShipTypeIs(st))
        }
        AbilityConditionSpec::AttackerShipIdIs { ship_id } => {
            Ok(AbilityCondition::AttackerShipIdIs(ship_id.clone()))
        }
        AbilityConditionSpec::DefenderHostileTag { tag } => {
            let required_mask = crate::combat::hostile_tags::hostile_tag_mask_for_slug(tag)
                .ok_or_else(|| EffectSpecCompileError::UnknownHostileTag(tag.clone()))?;
            Ok(AbilityCondition::DefenderHostileTagsAllPresent { required_mask })
        }
        AbilityConditionSpec::DefenderFactionIs { faction } => {
            let tag = OpponentFactionTag::from_data_slug(faction)
                .ok_or_else(|| EffectSpecCompileError::UnknownFactionSlug(faction.clone()))?;
            Ok(AbilityCondition::DefenderFactionIs(tag))
        }
        AbilityConditionSpec::AttackerOwnerFactionIs { faction } => {
            let tag = OpponentFactionTag::from_data_slug(faction)
                .ok_or_else(|| EffectSpecCompileError::UnknownFactionSlug(faction.clone()))?;
            Ok(AbilityCondition::AttackerOwnerFactionIs(tag))
        }
        AbilityConditionSpec::DefenderHullFactionIdIs { faction_id } => {
            Ok(AbilityCondition::DefenderHullFactionIdIs(*faction_id))
        }
        AbilityConditionSpec::RoundRange { min, max } => Ok(AbilityCondition::RoundRange {
            min: *min,
            max: *max,
        }),
        AbilityConditionSpec::StatBelow {
            stat,
            threshold_pct,
        } => Ok(AbilityCondition::StatBelow {
            stat: stat.clone(),
            threshold_pct: *threshold_pct,
        }),
        AbilityConditionSpec::StatAbove {
            stat,
            threshold_pct,
        } => Ok(AbilityCondition::StatAbove {
            stat: stat.clone(),
            threshold_pct: *threshold_pct,
        }),
        AbilityConditionSpec::Not { inner } => {
            Ok(AbilityCondition::Not(Box::new(compile_condition(inner)?)))
        }
        AbilityConditionSpec::And { all } => {
            let mut parts = Vec::with_capacity(all.len());
            for c in all {
                parts.push(compile_condition(c)?);
            }
            combine_optional_and(parts).ok_or(EffectSpecCompileError::EmptyConditionParts)
        }
        AbilityConditionSpec::Or { any } => {
            if any.is_empty() {
                return Err(EffectSpecCompileError::EmptyConditionParts);
            }
            let mut parts = Vec::with_capacity(any.len());
            for c in any {
                parts.push(compile_condition(c)?);
            }
            Ok(AbilityCondition::Or(parts))
        }
        AbilityConditionSpec::EngagementIncludes { enemy_type } => {
            let et = enemy_type_from_engagement_slug(enemy_type)
                .ok_or_else(|| EffectSpecCompileError::UnknownEngagementSlug(enemy_type.clone()))?;
            Ok(AbilityCondition::EngagementIncludes(et))
        }
        AbilityConditionSpec::CombatBattleTypeAny { battle_types } => {
            if battle_types.is_empty() {
                return Err(EffectSpecCompileError::EmptyConditionParts);
            }
            let mut v = battle_types.clone();
            v.sort_unstable();
            v.dedup();
            Ok(AbilityCondition::CombatBattleTypeAny(v))
        }
        AbilityConditionSpec::DefenderLevelAtMost { max_level } => {
            Ok(AbilityCondition::DefenderLevelAtMost(*max_level))
        }
        AbilityConditionSpec::AttackerIsDefending => Ok(AbilityCondition::AttackerIsDefending),
        AbilityConditionSpec::AttackerIsAttacking => Ok(AbilityCondition::AttackerIsAttacking),
        AbilityConditionSpec::AttackerAtStation => Ok(AbilityCondition::AttackerAtStation),
        AbilityConditionSpec::CombatGameContextIs { game_context } => {
            let ctx = CombatGameContext::from_data_slug(game_context).ok_or_else(|| {
                EffectSpecCompileError::UnknownGameContextSlug(game_context.clone())
            })?;
            Ok(AbilityCondition::CombatGameContextIs(ctx))
        }
        AbilityConditionSpec::StfcCcToken { token } => {
            Err(EffectSpecCompileError::StfcCcTokenNotCompilable {
                token: token.clone(),
            })
        }
    }
}

/// AND-combine top-level condition specs (empty → None).
pub fn compile_conditions_and(
    specs: &[AbilityConditionSpec],
) -> Result<Option<AbilityCondition>, EffectSpecCompileError> {
    if specs.is_empty() {
        return Ok(None);
    }
    let mut parts = Vec::with_capacity(specs.len());
    for s in specs {
        parts.push(compile_condition(s)?);
    }
    Ok(combine_optional_and(parts))
}

fn mitigation_fraction_from_lcars_armor_value(raw: f64) -> f64 {
    if raw.abs() > 1.0 {
        raw / 100.0
    } else {
        raw
    }
}

fn officer_spec_duration_rounds(spec: &CombatEffectSpec, fallback: u32) -> u32 {
    match spec.duration.as_ref() {
        Some(DurationSpec::Rounds { rounds }) => (*rounds).max(1),
        Some(DurationSpec::Stacks { stacks }) => (*stacks).max(1),
        Some(DurationSpec::Permanent) => fallback,
        None => fallback,
    }
}

/// AND-merge a `RoundRange { min: 1, max: rounds }` gate from finite LCARS duration so
/// combat-begin rows (e.g. Harrison Sabotage) do not re-apply every round.
pub(crate) fn merge_duration_round_condition(
    condition: Option<AbilityCondition>,
    spec: &CombatEffectSpec,
) -> Option<AbilityCondition> {
    let rounds = match spec.duration.as_ref() {
        Some(DurationSpec::Rounds { rounds }) => (*rounds).max(1),
        Some(DurationSpec::Stacks { stacks }) => (*stacks).max(1),
        Some(DurationSpec::Permanent) | None => return condition,
    };
    let round_gate = AbilityCondition::RoundRange {
        min: 1,
        max: rounds,
    };
    Some(match condition {
        None => round_gate,
        Some(existing) => AbilityCondition::And(vec![existing, round_gate]),
    })
}

fn lcars_op_from_officer_spec(spec: &CombatEffectSpec) -> String {
    spec.officer
        .lcars_op
        .clone()
        .unwrap_or_else(|| match spec.operation {
            AbilityOperationSpec::Multiply => "multiply".to_string(),
            AbilityOperationSpec::Set => "set".to_string(),
            AbilityOperationSpec::Min => "min".to_string(),
            AbilityOperationSpec::Max => "max".to_string(),
            _ => "add".to_string(),
        })
}

/// Fold a normalized LCARS operator + value into an **additive** contribution for the standard
/// additive modifier family (Pierce, Isolytic{Damage,Defense,CascadeDamage}, additive
/// ShieldMitigation, ShotsBonus, Accuracy): multiply-family → `v - 1`, sub-family → `-v`,
/// everything else (add / set / unknown) → `v`.
fn fold_operator_to_additive(op: &str, v: f64) -> f64 {
    match op {
        "multiply" | "mul_add" | "multiplyadd" => v - 1.0,
        "sub" | "mul_sub" | "multiplysub" => -v,
        _ => v,
    }
}

/// Like [`fold_operator_to_additive`] but for the armor-style family (MitigationAdditive /
/// ShieldDeflection, Dodge): also folds the `multiply_base_*` operator variants, and treats
/// `set` as unsupported (`None`) so the caller can raise `UnsupportedModifierOperation`.
fn fold_operator_to_additive_armor(op: &str, v: f64) -> Option<f64> {
    match op {
        "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add" | "multiplybaseadd" => {
            Some(v - 1.0)
        }
        "sub" | "mul_sub" | "multiplysub" | "multiply_base_sub" | "multiplybasesub" => Some(-v),
        "set" => None,
        _ => Some(v),
    }
}

/// True when the compiled effect carries its own `duration_rounds` / `delay_rounds` field that
/// the engine reads to time-bound application. Such effects must NOT also be AND'd with a
/// `RoundRange` condition — the engine would see both gates and apply only once at round 1
/// (e.g. Kuron `ShotsBonus.duration_rounds=N` would lose rounds 2..=N).
///
/// Effects without an intrinsic duration field are plain scalars buffed into a per-round
/// accumulator. At `CombatBegin` they need an explicit `RoundRange { 1, duration }` gate
/// (e.g. Harrison Sabotage `ShieldMitigationBypassFraction` for `duration_rounds=1`); without
/// it the accumulator stays buffed for the entire fight instead of just the first round.
fn effect_has_intrinsic_duration(effect: &AbilityEffect) -> bool {
    matches!(
        effect,
        AbilityEffect::Assimilated { .. }
            | AbilityEffect::HullBreach { .. }
            | AbilityEffect::Burning { .. }
            | AbilityEffect::ShotsBonus { .. }
            | AbilityEffect::TimedFlatShotsBonus { .. }
            | AbilityEffect::OnHitCritDamageStack { .. }
            | AbilityEffect::OnHitTimedBonus { .. }
            | AbilityEffect::DamageTakenCritStack { .. }
            | AbilityEffect::ReactiveDamageTaken { .. }
            | AbilityEffect::ChanceAttackerShieldMitigationBonus { .. }
            | AbilityEffect::TimedHostileCritChanceReduction { .. }
            | AbilityEffect::DefenderOnHitStack { .. }
            | AbilityEffect::HostileCritDamageReduction { .. }
            | AbilityEffect::HostileLethalEndOfRound { .. }
            | AbilityEffect::HostileKemociteWeaponry { .. }
            | AbilityEffect::HostileDenticleBladeHeavyArtillery { .. }
            | AbilityEffect::HostileCounterStatDebuff { .. }
            | AbilityEffect::DefenderShieldDrainPerRound { .. }
            | AbilityEffect::HostileHyperthermicDecay { .. }
            | AbilityEffect::HostileDefenderMitigationMultiplier { .. }
            | AbilityEffect::HostileCritDamageFloorBonus(_)
            | AbilityEffect::DefenderFireDelay { .. }
            | AbilityEffect::IncomingShotDeflection(_)
            | AbilityEffect::RandomDefenderState { .. }
            | AbilityEffect::DecayingAttackMultiplier { .. }
            | AbilityEffect::AccumulatingAttackMultiplier { .. }
            | AbilityEffect::GalaxyAdditiveWeaponDamageGrowth { .. }
            | AbilityEffect::CumulativeOpponentShieldMitigationDebuff { .. }
    )
}

/// Compile LCARS-authored [`CombatEffectSpec`] into runtime [`AbilityEffect`] + [`TimingWindow`] +
/// optional AND-combined [`AbilityCondition`] from `spec.conditions`.
pub fn compile_officer_combat_spec(
    spec: &CombatEffectSpec,
) -> Result<(TimingWindow, AbilityEffect, Option<AbilityCondition>), EffectSpecCompileError> {
    compile_officer_combat_spec_full(spec).map(|c| (c.timing, c.effect, c.condition))
}

/// Result of [`compile_officer_combat_spec_full`]: the classic (timing, effect, condition)
/// triple plus the out-of-band weapon-type scope extracted from `spec.conditions`
/// (canonical `ModuleKinetic` / `ModuleEnergy` → [`WeaponTypeScope`]).
pub struct CompiledOfficerCombatSpec {
    pub timing: TimingWindow,
    pub effect: AbilityEffect,
    pub condition: Option<AbilityCondition>,
    pub weapon_scope: WeaponTypeScope,
}

/// [`compile_officer_combat_spec`] variant that also extracts the weapon-type scope.
pub fn compile_officer_combat_spec_full(
    spec: &CombatEffectSpec,
) -> Result<CompiledOfficerCombatSpec, EffectSpecCompileError> {
    let (timing, effect, condition) = compile_officer_combat_spec_impl(spec)?;
    // At `CombatBegin`, effects with their own `duration_rounds` / `delay_rounds` field
    // (Kuron self_recharge `ShotsBonus`, Rom/Pon `DefenderFireDelay`, etc.) must NOT also be
    // gated by a `RoundRange` condition — that would clip the engine-managed duration.
    // Scalar effects without such a field (Harrison Sabotage
    // `ShieldMitigationBypassFraction`, Apex / Isolytic / shield-mitigation bonuses, ...)
    // DO need the gate so the buff stays bounded to `duration_rounds` instead of leaking
    // into the accumulator for the rest of the fight.
    let skip_round_gate = (timing == TimingWindow::CombatBegin
        && effect_has_intrinsic_duration(&effect))
        // Round-start shot grants each expire relative to their own proc.
        // Any trigger window is expressed by an explicit condition.
        || (timing == TimingWindow::RoundStart
            && matches!(
                spec.modifier,
                AbilityModifierSpec::ShotsBonus | AbilityModifierSpec::FlatShotsBonus
            ))
        // Non-cumulative RoundStart opponent weapon damage reductions (e.g. Lorca `num_rounds=1`),
        // opponent crit-damage reductions (e.g. Gossa, TOS Spock `num_rounds=1`), and
        // non-cumulative RoundStart raw defense/piercing bonuses (e.g. Kumak, Navi, Hendorff,
        // Ikat'Ika) and enemy shield-mitigation cuts (TOS Uhura) re-evaluate their condition each
        // round rather than clipping to round 1 only.
        || (timing == TimingWindow::RoundStart
            && matches!(
                effect,
                AbilityEffect::OpponentWeaponDamageReduction {
                    cumulative: false,
                    ..
                } | AbilityEffect::HostileCritDamageReduction { .. }
                    | AbilityEffect::BaseMitigationStatsBonus(_)
                    | AbilityEffect::BasePiercingStatsBonus(_)
                    | AbilityEffect::BaseArmorPiercingBonus(_)
                    | AbilityEffect::BaseShieldPiercingBonus(_)
                    | AbilityEffect::BaseAccuracyBonus(_)
                    | AbilityEffect::BaseArmorBonus(_)
                    | AbilityEffect::BaseDodgeBonus(_)
                    | AbilityEffect::ShieldMitigationBonus(_)
            ))
        // State and fire-delay durations describe each proc after it fires, not an expiry
        // window for the ability itself. In particular, a hit-triggered burn
        // with a two-round duration can still proc in round three or later.
        || matches!(effect, AbilityEffect::Morale(_) | AbilityEffect::TimedMorale { .. } | AbilityEffect::Assimilated { .. } | AbilityEffect::HullBreach { .. } | AbilityEffect::Burning { .. } | AbilityEffect::RandomDefenderState { .. } | AbilityEffect::DefenderFireDelay { .. })
        // On-hit and damage-taken stacks manage expiry per grant inside the engine; a RoundRange
        // gate would clip re-arming past `spec.duration` (the duration bounds each stack, not the
        // trigger).
        || matches!(
            effect,
            AbilityEffect::OnHitCritDamageStack { .. }
                | AbilityEffect::OnHitTimedBonus { .. }
                | AbilityEffect::DamageTakenCritStack { .. }
                | AbilityEffect::ReactiveDamageTaken { .. }
                | AbilityEffect::TimedHostileCritChanceReduction { .. }
                | AbilityEffect::DefenderOnHitStack { .. }
                | AbilityEffect::OnHitPreAllPiercingAdd { .. }
                | AbilityEffect::OnHitBaseArmorPiercingBonus(_)
                | AbilityEffect::OnHitDefenderShieldDrainFlat(_)
                | AbilityEffect::OnHitHostileAllDefensesFlatSub(_)
        )
        || matches!(
            effect,
            AbilityEffect::CrewStatScaledDeferred {
                reactive_trigger,
                on_hit,
                ..
            } if timing == TimingWindow::RoundStart || reactive_trigger.is_some() || on_hit
        );
    let condition = if skip_round_gate {
        condition
    } else {
        merge_duration_round_condition(condition, spec)
    };
    Ok(CompiledOfficerCombatSpec {
        timing,
        effect,
        condition,
        weapon_scope: weapon_scope_from_conditions(&spec.conditions),
    })
}

/// Extract the weapon-type scope from a condition-spec list (recursively traversing `And` nodes).
/// The [`AbilityConditionSpec::AttackerWeaponScope`] variant itself compiles to
/// `LiteralBool(true)` in the tree ([`compile_condition`]); this out-of-band extraction is what
/// the engine consumes. Conflicting scopes (kinetic AND energy) collapse to `All` — no known
/// upstream row carries both.
pub fn weapon_scope_from_conditions(conditions: &[AbilityConditionSpec]) -> WeaponTypeScope {
    fn walk(conds: &[AbilityConditionSpec], scope: &mut WeaponTypeScope) {
        for cond in conds {
            match cond {
                AbilityConditionSpec::AttackerWeaponScope { scope: slug } => {
                    let found = match slug.as_str() {
                        "kinetic" => WeaponTypeScope::KineticOnly,
                        "energy" => WeaponTypeScope::EnergyOnly,
                        _ => continue,
                    };
                    *scope = if *scope == WeaponTypeScope::All || *scope == found {
                        found
                    } else {
                        WeaponTypeScope::All
                    };
                }
                AbilityConditionSpec::And { all } => walk(all, scope),
                _ => {}
            }
        }
    }
    let mut scope = WeaponTypeScope::All;
    walk(conditions, &mut scope);
    scope
}

type CompiledEffectResult =
    Result<(TimingWindow, AbilityEffect, Option<AbilityCondition>), EffectSpecCompileError>;

fn try_compile_reactive_damage_taken(
    spec: &CombatEffectSpec,
    timing: TimingWindow,
    op: &str,
    compiled_condition: &Option<AbilityCondition>,
) -> Option<CompiledEffectResult> {
    if timing != TimingWindow::DefensePhase
        || spec.modifier == AbilityModifierSpec::UnsupportedOfficerEffect
    {
        return None;
    }
    let trigger = match spec.officer.damage_taken_trigger? {
        DamageTakenTriggerKind::AnyDamage => DamageTakenTrigger::AnyDamage,
        DamageTakenTriggerKind::HullDamage => DamageTakenTrigger::HullDamage,
        DamageTakenTriggerKind::ShieldDamage => DamageTakenTrigger::ShieldDamage,
        DamageTakenTriggerKind::CriticalHit => DamageTakenTrigger::CriticalHit,
    };
    // Preserve existing `HitTaken` pathways (Archer/Trip `DamageTakenCritStack` and legacy
    // `HitTaken` officers) — route verified `OpponentWeaponDamageReduction` (Mudd),
    // flat `ApexBarrier` (Annorax, Batch B Fight D), critical chance (Masriad Vael), and
    // crew-scaled reactive `op 5` defenses/piercing (B'Elanna Torres, The Doctor) here.
    if trigger == DamageTakenTrigger::AnyDamage
        && !matches!(
            spec.modifier,
            AbilityModifierSpec::OpponentWeaponDamageReduction
                | AbilityModifierSpec::ApexBarrier
                | AbilityModifierSpec::CritChance
                | AbilityModifierSpec::CrewScaledAllDefenses
                | AbilityModifierSpec::CrewScaledAllPiercing
                | AbilityModifierSpec::ReactiveBridgeOfficerDefense
        )
    {
        return None;
    }
    let duration_rounds = match spec.duration.as_ref() {
        Some(DurationSpec::Rounds { rounds }) => (*rounds).max(1),
        _ => 0,
    };
    let is_self_target = matches!(
        spec.target,
        AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
    );
    let scalar_chance = spec
        .chance
        .as_ref()
        .and_then(|c| c.scalar)
        .filter(|c| c.is_finite())
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    let state_chance = spec
        .chance
        .as_ref()
        .and_then(|c| c.scalar)
        .filter(|c| c.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let unsupported = || {
        Err(EffectSpecCompileError::UnsupportedModifierOperation {
            modifier: spec.modifier,
            operation: spec.operation,
        })
    };

    let (kind, chance, effective_duration) = match spec.modifier {
        AbilityModifierSpec::CritChance => {
            if !is_self_target || op != "add" {
                return Some(unsupported());
            }
            let v = match spec
                .value
                .as_ref()
                .ok_or(EffectSpecCompileError::MissingScalarValue)
                .and_then(scalar_fraction)
            {
                Ok(v) if v.is_finite() && v >= 0.0 => v,
                Ok(_) => return Some(unsupported()),
                Err(e) => return Some(Err(e)),
            };
            (
                ReactiveDamageTakenKind::CritChanceBonus(v),
                scalar_chance,
                duration_rounds,
            )
        }
        AbilityModifierSpec::CritDamage | AbilityModifierSpec::CritDamageFlat => {
            if !is_self_target || op != "add" {
                return Some(unsupported());
            }
            let v = match spec
                .value
                .as_ref()
                .ok_or(EffectSpecCompileError::MissingScalarValue)
                .and_then(scalar_fraction)
            {
                Ok(v) if v.is_finite() && v >= 0.0 => v,
                Ok(_) => return Some(unsupported()),
                Err(e) => return Some(Err(e)),
            };
            (
                ReactiveDamageTakenKind::BaseCritDamageBonus(v),
                scalar_chance,
                duration_rounds,
            )
        }
        AbilityModifierSpec::ShieldMitigation => {
            if !is_self_target || op != "add" {
                return Some(unsupported());
            }
            let v = match spec
                .value
                .as_ref()
                .ok_or(EffectSpecCompileError::MissingScalarValue)
                .and_then(scalar_fraction)
            {
                Ok(v) if v.is_finite() && v >= 0.0 => v,
                Ok(_) => return Some(unsupported()),
                Err(e) => return Some(Err(e)),
            };
            (
                ReactiveDamageTakenKind::AttackerShieldMitigationBonus(v),
                scalar_chance,
                duration_rounds,
            )
        }
        AbilityModifierSpec::WeaponDamage => {
            if !is_self_target {
                return Some(unsupported());
            }
            let v = match spec
                .value
                .as_ref()
                .ok_or(EffectSpecCompileError::MissingScalarValue)
                .and_then(scalar_fraction)
            {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            let bonus = match op {
                "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add"
                | "multiplybaseadd" | "set" => v - 1.0,
                "add" => v,
                _ => return Some(unsupported()),
            };
            if !bonus.is_finite() || bonus < 0.0 {
                return Some(unsupported());
            }
            (
                ReactiveDamageTakenKind::BaseWeaponDamageBonus(bonus),
                scalar_chance,
                duration_rounds,
            )
        }
        AbilityModifierSpec::OpponentWeaponDamageReduction => {
            if spec.target != AbilityTargetSpec::DefenderOpponent || op != "add" {
                return Some(unsupported());
            }
            let v = match spec
                .value
                .as_ref()
                .ok_or(EffectSpecCompileError::MissingScalarValue)
                .and_then(scalar_fraction)
            {
                Ok(v) if v.is_finite() && v >= 0.0 => v,
                Ok(_) => return Some(unsupported()),
                Err(e) => return Some(Err(e)),
            };
            (
                ReactiveDamageTakenKind::OpponentWeaponDamageReduction(v),
                scalar_chance,
                duration_rounds,
            )
        }
        AbilityModifierSpec::HostileCritChanceReduction => {
            if spec.target != AbilityTargetSpec::DefenderOpponent || op != "add" {
                return Some(unsupported());
            }
            let v = match spec
                .value
                .as_ref()
                .ok_or(EffectSpecCompileError::MissingScalarValue)
                .and_then(scalar_fraction)
            {
                Ok(v) if v.is_finite() && v >= 0.0 => v,
                Ok(_) => return Some(unsupported()),
                Err(e) => return Some(Err(e)),
            };
            (
                ReactiveDamageTakenKind::HostileCritChanceReduction(v),
                scalar_chance,
                duration_rounds,
            )
        }
        AbilityModifierSpec::ApexBarrier => {
            if !is_self_target || !matches!(op, "multiply" | "add") {
                return Some(unsupported());
            }
            let v = match spec
                .value
                .as_ref()
                .ok_or(EffectSpecCompileError::MissingScalarValue)
                .and_then(scalar_fraction)
            {
                Ok(v) if v.is_finite() && v >= 0.0 => v,
                Ok(_) => return Some(unsupported()),
                Err(e) => return Some(Err(e)),
            };
            let kind = if op == "add" {
                ReactiveDamageTakenKind::ApexBarrierFlatBonus(v)
            } else {
                ReactiveDamageTakenKind::ApexBarrierMultiplierBonus(v)
            };
            (kind, scalar_chance, duration_rounds)
        }
        AbilityModifierSpec::CrewScaledAllDefenses
        | AbilityModifierSpec::CrewScaledAllPiercing
        | AbilityModifierSpec::CrewScaledEnemyShieldDrain => {
            let valid_target = if spec.modifier == AbilityModifierSpec::CrewScaledEnemyShieldDrain {
                spec.target == AbilityTargetSpec::DefenderOpponent
            } else {
                is_self_target
            };
            if !valid_target || op != "add" {
                return Some(unsupported());
            }
            let axis = match spec
                .value
                .as_ref()
                .and_then(|v| v.officer_stat_scaling.as_ref())
                .map(|s| s.stat)
            {
                Some(crate::data::combat_effect_spec::OfficerStat::Attack) => {
                    crate::combat::abilities::CrewStatAxis::Attack
                }
                Some(crate::data::combat_effect_spec::OfficerStat::Defense) => {
                    crate::combat::abilities::CrewStatAxis::Defense
                }
                Some(crate::data::combat_effect_spec::OfficerStat::Health) => {
                    crate::combat::abilities::CrewStatAxis::Health
                }
                None => return Some(unsupported()),
            };
            let coefficient = match spec
                .value
                .as_ref()
                .ok_or(EffectSpecCompileError::MissingScalarValue)
                .and_then(scalar_fraction)
            {
                Ok(v) if v.is_finite() && v >= 0.0 => v,
                Ok(_) => return Some(unsupported()),
                Err(e) => return Some(Err(e)),
            };
            let target = match spec.modifier {
                AbilityModifierSpec::CrewScaledAllDefenses => {
                    crate::combat::abilities::CrewStatScaledTarget::AllDefensesPreAll
                }
                AbilityModifierSpec::CrewScaledAllPiercing => {
                    crate::combat::abilities::CrewStatScaledTarget::AllPiercingPreAll
                }
                AbilityModifierSpec::CrewScaledEnemyShieldDrain => {
                    crate::combat::abilities::CrewStatScaledTarget::DefenderShieldDrainFlat
                }
                _ => unreachable!(),
            };
            return Some(Ok((
                timing,
                AbilityEffect::CrewStatScaledDeferred {
                    target,
                    axis,
                    coefficient,
                    chance: scalar_chance,
                    cumulative: false,
                    duration_rounds,
                    reactive_trigger: Some(trigger),
                    on_hit: false,
                },
                compiled_condition.clone(),
            )));
        }
        AbilityModifierSpec::ReactiveBridgeOfficerDefense => {
            if !matches!(
                spec.target,
                AbilityTargetSpec::SelfBridgeOfficers
                    | AbilityTargetSpec::AttackerSelf
                    | AbilityTargetSpec::SelfShip
            ) || op != "add"
            {
                return Some(unsupported());
            }
            let coefficient = match spec
                .value
                .as_ref()
                .ok_or(EffectSpecCompileError::MissingScalarValue)
                .and_then(scalar_fraction)
            {
                Ok(v) if v.is_finite() && v >= 0.0 => v,
                Ok(_) => return Some(unsupported()),
                Err(e) => return Some(Err(e)),
            };
            return Some(Ok((
                timing,
                AbilityEffect::CrewStatScaledDeferred {
                    target: crate::combat::abilities::CrewStatScaledTarget::BridgeOfficerDefense,
                    axis: crate::combat::abilities::CrewStatAxis::Defense,
                    coefficient,
                    chance: scalar_chance,
                    cumulative: false,
                    duration_rounds,
                    reactive_trigger: Some(trigger),
                    on_hit: false,
                },
                compiled_condition.clone(),
            )));
        }
        AbilityModifierSpec::StateBurning => (
            ReactiveDamageTakenKind::ApplyDefenderBurning,
            state_chance,
            duration_rounds.max(1),
        ),
        AbilityModifierSpec::StateHullBreach => (
            ReactiveDamageTakenKind::ApplyDefenderHullBreach,
            state_chance,
            duration_rounds.max(1),
        ),
        AbilityModifierSpec::StateMorale => (
            ReactiveDamageTakenKind::ApplyAttackerMorale,
            state_chance,
            duration_rounds.max(1),
        ),
        _ => return Some(unsupported()),
    };

    Some(Ok((
        timing,
        AbilityEffect::ReactiveDamageTaken {
            trigger,
            kind,
            chance,
            duration_rounds: effective_duration,
        },
        compiled_condition.clone(),
    )))
}

fn compile_officer_combat_spec_impl(
    spec: &CombatEffectSpec,
) -> Result<(TimingWindow, AbilityEffect, Option<AbilityCondition>), EffectSpecCompileError> {
    let timing = compile_trigger(spec.trigger)?;
    let compiled_condition = compile_conditions_and(&spec.conditions)?;
    let op = lcars_op_from_officer_spec(spec);
    let op = op.as_str();

    if let Some(reactive) = try_compile_reactive_damage_taken(spec, timing, op, &compiled_condition)
    {
        return reactive;
    }

    match spec.modifier {
        AbilityModifierSpec::WeaponDamage => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if let Some(decay) = spec.decay {
                return Ok((
                    timing,
                    AbilityEffect::DecayingAttackMultiplier {
                        initial: v,
                        decay_per_round: decay.amount,
                        floor: decay.floor,
                    },
                    compiled_condition.clone(),
                ));
            }
            if let Some(acc) = spec.accumulate {
                return Ok((
                    timing,
                    AbilityEffect::AccumulatingAttackMultiplier {
                        initial: v,
                        growth_per_round: acc.amount,
                        ceiling: acc.ceiling,
                    },
                    compiled_condition.clone(),
                ));
            }
            // Frozen client BuffSpec 1898558353 is ModAllDamage with
            // MultiplyAdd: it contributes to the same native MULT pool as
            // profile weapon damage. The canonical Add operation retains its
            // raw ranked fraction. Keep this correction source-specific until
            // other native damage operations have been verified.
            if spec.source == crate::data::combat_effect_spec::EffectSource::ResearchCatalog
                && spec.source_ref.as_ref().and_then(|r| r.buff_id) == Some(1_898_558_353)
                && spec.operation == AbilityOperationSpec::Add
            {
                return Ok((
                    timing,
                    AbilityEffect::BaseWeaponDamageBonus(v),
                    compiled_condition.clone(),
                ));
            }
            // [`AbilityEffect::AttackMultiplier`] is an additive bonus fraction on the
            // pre-attack modifier sum (`base × (1 + Σ)`), so fold operators the same way as
            // the Pierce/Isolytic additive family: multiply-family `v` is the full factor
            // (`×1.2` ⇒ `+0.2`), sub-family negates, add passes through.
            let add = match op {
                "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add"
                | "multiplybaseadd" | "set" => v - 1.0,
                "sub" | "mul_sub" | "multiplysub" | "multiply_base_sub" | "multiplybasesub" => -v,
                _ => v,
            };
            // Native STFC officer `ModAllDamage` `MultiplyAdd` abilities (canonical
            // `AllDamage` + `MultiplyAdd`, emitted by `officer_model.rs` as LCARS
            // `stat_modify weapon_damage multiply (1 + val)`) contribute to the same
            // single additive `1 + MULT` weapon-damage pool as profile research,
            // buildings, officer Attack breakpoints, and reactive `BaseWeaponDamageBonus`
            // seats (verified 2026-11-27 in live U.S.S. Reliant vs L52 Hijacked D7 logs:
            // SNW James Kirk rank-2 `+600%` increased non-crit weapon damage by +10%–16%
            // vs solo Stonn, matching `(1 + p + g + 6.0) / (1 + p + g)` rather than `×7.0`).
            if spec.source == crate::data::combat_effect_spec::EffectSource::LcarsOfficer
                && matches!(
                    op,
                    "multiply"
                        | "mul_add"
                        | "multiplyadd"
                        | "multiply_base_add"
                        | "multiplybaseadd"
                )
                && add.is_finite()
                && add >= 0.0
            {
                return Ok((
                    timing,
                    AbilityEffect::BaseWeaponDamageBonus(add),
                    compiled_condition.clone(),
                ));
            }
            Ok((
                timing,
                AbilityEffect::AttackMultiplier(add),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::Pierce => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let add = fold_operator_to_additive(op, v);
            Ok((
                timing,
                AbilityEffect::PierceBonus(add),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::UnsupportedOfficerEffect => {
            if !matches!(
                spec.target,
                AbilityTargetSpec::AttackerSelf
                    | AbilityTargetSpec::SelfShip
                    | AbilityTargetSpec::DefenderOpponent
            ) || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let coefficient = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let chance = spec.chance.as_ref().and_then(|c| c.scalar).unwrap_or(0.0);
            if !coefficient.is_finite()
                || coefficient < 0.0
                || !chance.is_finite()
                || !(0.0..=1.0).contains(&chance)
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            Ok((
                timing,
                AbilityEffect::UnsupportedOfficerEffect {
                    coefficient,
                    chance,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::OpponentWeaponDamageReduction => {
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart)
                || spec.target != AbilityTargetSpec::DefenderOpponent
                || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let reduction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if !reduction.is_finite() || reduction < 0.0 {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let cumulative = timing == TimingWindow::RoundStart
                && !matches!(spec.duration.as_ref(), Some(DurationSpec::Rounds { .. }));
            Ok((
                timing,
                AbilityEffect::OpponentWeaponDamageReduction {
                    reduction,
                    cumulative,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::HostileCritChanceReduction => {
            if !matches!(spec.target, AbilityTargetSpec::DefenderOpponent)
                || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let amount = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if !amount.is_finite() || amount < 0.0 {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            match timing {
                TimingWindow::CombatBegin => Ok((
                    timing,
                    AbilityEffect::HostileCritChanceReduction(amount),
                    compiled_condition.clone(),
                )),
                TimingWindow::RoundStart => {
                    let (duration_rounds, cumulative) = match spec.duration.as_ref() {
                        Some(DurationSpec::Rounds { rounds }) => ((*rounds).max(1), false),
                        _ => (0, true),
                    };
                    Ok((
                        timing,
                        AbilityEffect::TimedHostileCritChanceReduction {
                            reduction: amount,
                            duration_rounds,
                            cumulative,
                        },
                        compiled_condition.clone(),
                    ))
                }
                TimingWindow::AttackPhase if spec.officer.post_weapon_grant => Ok((
                    timing,
                    AbilityEffect::TimedHostileCritChanceReduction {
                        reduction: amount,
                        duration_rounds: 0,
                        cumulative: true,
                    },
                    compiled_condition.clone(),
                )),
                _ => Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                }),
            }
        }
        AbilityModifierSpec::CritChance => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let add = match op {
                "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add"
                | "multiplybaseadd" => {
                    return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                        modifier: spec.modifier,
                        operation: spec.operation,
                    });
                }
                "sub" | "mul_sub" | "multiplysub" | "multiply_base_sub" | "multiplybasesub" => -v,
                "set" => {
                    return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                        modifier: spec.modifier,
                        operation: spec.operation,
                    });
                }
                _ => v,
            };
            Ok((
                timing,
                match (timing, spec.duration.as_ref()) {
                    (TimingWindow::AttackPhase, Some(DurationSpec::Rounds { rounds }))
                        if spec.officer.post_weapon_grant =>
                    {
                        AbilityEffect::OnHitTimedBonus {
                            crit_chance: add,
                            cascade_damage: 0.0,
                            duration_rounds: (*rounds).max(1),
                        }
                    }
                    _ => AbilityEffect::CritChanceBonus(add),
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::CritDamage | AbilityModifierSpec::CritDamageFlat => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if timing == TimingWindow::DefensePhase {
                if let Some(DurationSpec::Rounds { rounds }) = spec.duration.as_ref() {
                    let reduce_opponent = spec.target == AbilityTargetSpec::DefenderOpponent;
                    if matches!(
                        (op, spec.target),
                        (
                            "add",
                            AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
                        ) | ("sub", AbilityTargetSpec::DefenderOpponent)
                    ) && v.is_finite()
                        && v > 0.0
                    {
                        return Ok((
                            timing,
                            AbilityEffect::DamageTakenCritStack {
                                amount: v,
                                duration_rounds: *rounds,
                                reduce_opponent,
                            },
                            compiled_condition.clone(),
                        ));
                    }
                }
            }
            // On-hit crit-damage buff with a finite duration (Seska "Rules Are for Fools"):
            // per-weapon stacking with engine-managed expiry, not a flat round-gated multiplier.
            // Additive ops only — the stack bonus is an additive fraction per hit.
            if timing == TimingWindow::AttackPhase
                && !matches!(
                    op,
                    "multiply"
                        | "mul_add"
                        | "multiplyadd"
                        | "multiply_base_add"
                        | "multiplybaseadd"
                        | "sub"
                        | "mul_sub"
                        | "multiplysub"
                        | "multiply_base_sub"
                        | "multiplybasesub"
                        | "set"
                )
            {
                if let Some(DurationSpec::Rounds { rounds }) = spec.duration.as_ref() {
                    if v.is_finite() && v > 0.0 {
                        return Ok((
                            timing,
                            AbilityEffect::OnHitCritDamageStack {
                                bonus: v,
                                duration_rounds: (*rounds).max(1),
                            },
                            compiled_condition.clone(),
                        ));
                    }
                }
            }
            if spec.modifier == AbilityModifierSpec::CritDamageFlat {
                // Native STFC `CritDamage` with `op=Add` (e.g. SNW Sam Kirk, Ent-E Troi,
                // Seven of Nine, Suder, Kerla) adds percentage points to the base critical
                // multiplier before Hull Breach rather than multiplying the entire crit factor.
                // Live-verified across 187 outbound crits in L61 Harvester logs:
                //   (base 10.06 + 0.90 Sam Kirk R2) × 1.50 HB = 16.44× (R1–R2) / 16.065× (R3+)
                //   vs multiplicative 9.26 × 1.90 × 1.50 = 26.39×.
                let additive = match op {
                    "add" => v,
                    "sub" => -v,
                    _ => {
                        return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                            modifier: spec.modifier,
                            operation: spec.operation,
                        });
                    }
                };
                if additive.is_finite() {
                    return Ok((
                        timing,
                        AbilityEffect::BaseCritDamageBonus(additive),
                        compiled_condition.clone(),
                    ));
                } else {
                    return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                        modifier: spec.modifier,
                        operation: spec.operation,
                    });
                }
            }
            let mult = match op {
                "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add"
                | "multiplybaseadd" => v,
                "sub" | "mul_sub" | "multiplysub" | "multiply_base_sub" | "multiplybasesub" => {
                    (1.0 - v).max(0.0)
                }
                "set" => v.max(0.0),
                _ => 1.0 + v,
            };
            if mult.is_finite() && mult > 0.0 {
                Ok((
                    timing,
                    AbilityEffect::CritDamageMultiplier(mult),
                    compiled_condition.clone(),
                ))
            } else {
                Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                })
            }
        }
        AbilityModifierSpec::HostileCritDamageReduction => {
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart)
                || spec.target != AbilityTargetSpec::DefenderOpponent
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if !v.is_finite() || v < 0.0 {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let additive_percentage_points = match op {
                "sub" | "add" => true,
                "mul_sub" | "multiplysub" | "multiply_sub" | "multiply_base_sub"
                | "multiplybasesub" => false,
                _ => {
                    return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                        modifier: spec.modifier,
                        operation: spec.operation,
                    });
                }
            };
            let reduction = if additive_percentage_points {
                v
            } else {
                v.clamp(0.0, 0.95)
            };
            let duration_rounds =
                officer_spec_duration_rounds(spec, crate::combat::types::MAX_COMBAT_ROUNDS);
            Ok((
                timing,
                AbilityEffect::HostileCritDamageReduction {
                    reduction,
                    duration_rounds,
                    additive_percentage_points,
                    stacks: false,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::ApexShred => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::ApexShredBonus(v),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::ApexBarrier => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::ApexBarrierBonus(v),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::CritMitigationRating => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::CritMitigationRating(v.max(0.0)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::InfusionCapacitors => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::InfusionCapacitors(v.max(0.0)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::InfusionCapacitorSpike => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::InfusionCapacitorSpike(v.max(0.0)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::PolaronMitigation => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::PolaronMitigation(v.max(0.0)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::PolaronMitigationMultiplier => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::PolaronMitigationMultiplier(v.max(0.0)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::OfficerShieldRegenFlat => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            // Enemy-targeted ShieldHPRepair / MultiplySub (SNW Sam Kirk): drain defender max SHP
            // each round at round start, not attacker shield regen.
            let enemy_drain = matches!(spec.target, AbilityTargetSpec::DefenderOpponent)
                && matches!(
                    op,
                    "sub"
                        | "mul_sub"
                        | "multiplysub"
                        | "multiply_sub"
                        | "multiply_base_sub"
                        | "multiplybasesub"
                );
            if enemy_drain && timing == TimingWindow::RoundStart {
                let duration_rounds =
                    officer_spec_duration_rounds(spec, crate::combat::types::MAX_COMBAT_ROUNDS);
                return Ok((
                    timing,
                    AbilityEffect::DefenderShieldDrainPerRound {
                        fraction: v.clamp(0.0, 0.95),
                        duration_rounds,
                    },
                    compiled_condition.clone(),
                ));
            }
            Ok((
                timing,
                AbilityEffect::ShieldRegen(v),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::OfficerShieldRegenMaxFraction => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if timing == TimingWindow::SelfShieldBreak {
                if let Some(chance) = spec
                    .chance
                    .as_ref()
                    .and_then(|c| c.scalar)
                    .filter(|c| c.is_finite() && *c < 1.0)
                {
                    return Ok((
                        timing,
                        AbilityEffect::ChanceShieldRegenMaxFraction {
                            chance: chance.clamp(0.0, 1.0),
                            fraction: v,
                        },
                        compiled_condition.clone(),
                    ));
                }
            }
            Ok((
                timing,
                AbilityEffect::ShieldRegenMaxFraction(v),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::OfficerHullRegenFlat => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if timing == TimingWindow::Kill {
                Ok((
                    timing,
                    AbilityEffect::OnKillHullRegen(v),
                    compiled_condition.clone(),
                ))
            } else {
                Ok((
                    timing,
                    AbilityEffect::HullRegen(v),
                    compiled_condition.clone(),
                ))
            }
        }
        AbilityModifierSpec::OfficerHullRegenMaxFraction => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::HullRegenMaxFraction(v),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::DefenderHullMaxDrainPerRound => {
            if timing != TimingWindow::RoundStart {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if spec.target != AbilityTargetSpec::DefenderOpponent
                || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if !v.is_finite() || v < 0.0 {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            Ok((
                timing,
                AbilityEffect::DefenderHullMaxDrainPerRound(v.clamp(0.0, 1.0)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::OfficerHullRegenPrevRoundFraction => {
            if timing != TimingWindow::RoundStart {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::HullRegenPrevRoundFraction(v),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::OfficerShieldRegenPrevRoundFraction => {
            if timing != TimingWindow::RoundStart {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::ShieldRegenPrevRoundFraction(v),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::IsolyticDamage => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let add = fold_operator_to_additive(op, v);
            Ok((
                timing,
                AbilityEffect::IsolyticDamageBonus(add),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::IsolyticDefense => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let add = fold_operator_to_additive(op, v);
            Ok((
                timing,
                AbilityEffect::IsolyticDefenseBonus(add),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::IsolyticCascadeDamage => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let add = fold_operator_to_additive(op, v);
            Ok((
                timing,
                match (timing, spec.duration.as_ref()) {
                    (TimingWindow::AttackPhase, Some(DurationSpec::Rounds { rounds }))
                        if spec.officer.post_weapon_grant =>
                    {
                        AbilityEffect::OnHitTimedBonus {
                            crit_chance: 0.0,
                            cascade_damage: add,
                            duration_rounds: (*rounds).max(1),
                        }
                    }
                    _ => AbilityEffect::IsolyticCascadeDamageBonus(add),
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::ShieldMitigationBypass => {
            // **Multiplicative** bypass of the opponent's shield mitigation (Harrison-style "ignores
            // X% of opponent shield", canonical `op: MultiplySub`). Engine applies as
            // `mitigation × (1 - bypass)` (see `engine.rs` shield_mitigation_bypass clamp). A single
            // source may exceed 100% (clamped at consume); we clamp to [0, 1] here as a guard. The
            // producer picks this modifier explicitly — the compiler no longer infers bypass from
            // `target` (see the LCARS adapter's ShieldMitigation→ShieldMitigationBypass remap).
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let bypass = v.clamp(0.0, 1.0);
            Ok((
                timing,
                AbilityEffect::ShieldMitigationBypassFraction(bypass),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::ShieldMitigation => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let add = fold_operator_to_additive(op, v);
            // target=AttackerSelf: buff the *attacker's* mitigation on counter-fire (engine
            // adds via `effective_incoming_shield_mitigation`). Without this routing the
            // bonus leaks into the `ShieldMitigationBonus` accumulator that the outbound
            // path adds to `defender.shield_mitigation` — i.e. it would buff the **defender**
            // and hurt the attacker. The default keeps emitting additive `ShieldMitigationBonus`;
            // multiplicative bypass is the separate `ShieldMitigationBypass` modifier above.
            if matches!(spec.target, AbilityTargetSpec::AttackerSelf) {
                if timing == TimingWindow::CombatBegin {
                    if let Some(chance) = spec
                        .chance
                        .as_ref()
                        .and_then(|c| c.scalar)
                        .filter(|c| c.is_finite() && *c < 1.0)
                    {
                        let duration_rounds = match spec.duration.as_ref() {
                            Some(DurationSpec::Rounds { rounds }) => (*rounds).max(1),
                            _ => 0,
                        };
                        return Ok((
                            timing,
                            AbilityEffect::ChanceAttackerShieldMitigationBonus {
                                bonus: add,
                                chance: chance.clamp(0.0, 1.0),
                                duration_rounds,
                            },
                            compiled_condition.clone(),
                        ));
                    }
                }
                return Ok((
                    timing,
                    AbilityEffect::AttackerShieldMitigationBonus(add),
                    compiled_condition.clone(),
                ));
            }
            Ok((
                timing,
                AbilityEffect::ShieldMitigationBonus(add),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::BaseArmorPiercingPerCrewHealth
        | AbilityModifierSpec::BaseMitigationStatsPerCrewHealth => {
            if timing != TimingWindow::CombatBegin {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if !matches!(
                spec.target,
                AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
            ) || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let coefficient = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let effect = if spec.modifier == AbilityModifierSpec::BaseArmorPiercingPerCrewHealth {
                AbilityEffect::BaseArmorPiercingPerCrewHealth(coefficient)
            } else {
                AbilityEffect::BaseMitigationStatsPerCrewHealth(coefficient)
            };
            Ok((timing, effect, compiled_condition.clone()))
        }
        AbilityModifierSpec::CrewScaledAllDefenses
        | AbilityModifierSpec::CrewScaledArmor
        | AbilityModifierSpec::CrewScaledShieldDeflection
        | AbilityModifierSpec::CrewScaledDodge
        | AbilityModifierSpec::CrewScaledAllPiercing
        | AbilityModifierSpec::CrewScaledArmorPiercing
        | AbilityModifierSpec::CrewScaledShieldPiercing
        | AbilityModifierSpec::CrewScaledAccuracy
        | AbilityModifierSpec::CrewScaledShieldRepair
        | AbilityModifierSpec::CrewScaledWeaponDamage
        | AbilityModifierSpec::CrewScaledEnemyShieldDrain
        | AbilityModifierSpec::CrewScaledEnemyAllDefensesSub => {
            use crate::combat::abilities::{CrewStatAxis, CrewStatScaledTarget};
            let valid_target = if matches!(
                spec.modifier,
                AbilityModifierSpec::CrewScaledEnemyShieldDrain
                    | AbilityModifierSpec::CrewScaledEnemyAllDefensesSub
            ) {
                spec.target == AbilityTargetSpec::DefenderOpponent
            } else {
                matches!(
                    spec.target,
                    AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
                )
            };
            if !valid_target || spec.operation != AbilityOperationSpec::Add {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let axis = match spec
                .value
                .as_ref()
                .and_then(|v| v.officer_stat_scaling.as_ref())
                .map(|s| s.stat)
            {
                Some(crate::data::combat_effect_spec::OfficerStat::Attack) => CrewStatAxis::Attack,
                Some(crate::data::combat_effect_spec::OfficerStat::Defense) => {
                    CrewStatAxis::Defense
                }
                Some(crate::data::combat_effect_spec::OfficerStat::Health) => CrewStatAxis::Health,
                None => {
                    return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                        modifier: spec.modifier,
                        operation: spec.operation,
                    });
                }
            };
            let coefficient = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if !coefficient.is_finite() || coefficient < 0.0 {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let chance = spec
                .chance
                .as_ref()
                .and_then(|c| c.scalar)
                .filter(|c| c.is_finite())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            let on_hit = timing == TimingWindow::AttackPhase && spec.officer.post_weapon_grant;
            let allowed_timing = match spec.modifier {
                AbilityModifierSpec::CrewScaledShieldRepair => timing == TimingWindow::RoundStart,
                AbilityModifierSpec::CrewScaledEnemyShieldDrain
                | AbilityModifierSpec::CrewScaledEnemyAllDefensesSub => {
                    timing == TimingWindow::RoundStart || on_hit
                }
                AbilityModifierSpec::CrewScaledAllPiercing => {
                    matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart) || on_hit
                }
                _ => matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart),
            };
            if !allowed_timing {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            let target = match spec.modifier {
                AbilityModifierSpec::CrewScaledAllDefenses => {
                    CrewStatScaledTarget::AllDefensesPreAll
                }
                AbilityModifierSpec::CrewScaledArmor => CrewStatScaledTarget::BaseArmorPreAll,
                AbilityModifierSpec::CrewScaledShieldDeflection => {
                    CrewStatScaledTarget::BaseShieldDeflectionPreAll
                }
                AbilityModifierSpec::CrewScaledDodge => CrewStatScaledTarget::BaseDodgePreAll,
                AbilityModifierSpec::CrewScaledAllPiercing => {
                    CrewStatScaledTarget::AllPiercingPreAll
                }
                AbilityModifierSpec::CrewScaledArmorPiercing => {
                    CrewStatScaledTarget::BaseArmorPiercingPreAll
                }
                AbilityModifierSpec::CrewScaledShieldPiercing => {
                    CrewStatScaledTarget::BaseShieldPiercingPreAll
                }
                AbilityModifierSpec::CrewScaledAccuracy => CrewStatScaledTarget::BaseAccuracyPreAll,
                AbilityModifierSpec::CrewScaledShieldRepair => {
                    CrewStatScaledTarget::ShieldRepairFlat
                }
                AbilityModifierSpec::CrewScaledWeaponDamage => {
                    CrewStatScaledTarget::WeaponDamageFlatPreCrit
                }
                AbilityModifierSpec::CrewScaledEnemyShieldDrain => {
                    CrewStatScaledTarget::DefenderShieldDrainFlat
                }
                AbilityModifierSpec::CrewScaledEnemyAllDefensesSub => {
                    CrewStatScaledTarget::DefenderAllDefensesFlatSub
                }
                _ => unreachable!(),
            };
            let cumulative = if on_hit {
                target != CrewStatScaledTarget::DefenderShieldDrainFlat
            } else if timing == TimingWindow::RoundStart
                && !matches!(
                    target,
                    CrewStatScaledTarget::ShieldRepairFlat
                        | CrewStatScaledTarget::DefenderShieldDrainFlat
                )
            {
                !matches!(spec.duration.as_ref(), Some(DurationSpec::Rounds { .. }))
            } else {
                false
            };
            let duration_rounds = match spec.duration.as_ref() {
                Some(DurationSpec::Rounds { rounds }) => (*rounds).max(1),
                _ => 0,
            };
            Ok((
                timing,
                AbilityEffect::CrewStatScaledDeferred {
                    target,
                    axis,
                    coefficient,
                    chance,
                    cumulative,
                    duration_rounds,
                    reactive_trigger: None,
                    on_hit,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::BaseArmorPiercingAdd => {
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart) {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if !matches!(
                spec.target,
                AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
            ) || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let raw = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::BaseArmorPiercingAdd(raw),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::HostileBasePiercingStatsReduction => {
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart) {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if spec.target != AbilityTargetSpec::DefenderOpponent
                || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let fraction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::HostileBasePiercingStatsReduction(fraction.max(0.0)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::HostileBaseArmorPiercingReduction => {
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart) {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if spec.target != AbilityTargetSpec::DefenderOpponent
                || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let fraction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::HostileBaseArmorPiercingReduction(fraction.max(0.0)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::BaseMitigationStatsAdd => {
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart) {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if !matches!(
                spec.target,
                AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
            ) || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let raw = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::BaseMitigationStatsAdd(raw),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::BaseMitigationStatsBonus | AbilityModifierSpec::BaseArmorBonus => {
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart) {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if !matches!(
                spec.target,
                AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
            ) || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let fraction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if spec.modifier == AbilityModifierSpec::BaseArmorBonus {
                return Ok((
                    timing,
                    AbilityEffect::BaseArmorBonus(fraction),
                    compiled_condition.clone(),
                ));
            }
            if timing == TimingWindow::CombatBegin {
                if let Some(chance) = spec
                    .chance
                    .as_ref()
                    .and_then(|c| c.scalar)
                    .filter(|c| c.is_finite() && *c < 1.0)
                {
                    return Ok((
                        timing,
                        AbilityEffect::ChanceBaseMitigationStatsBonus {
                            bonus: fraction,
                            chance: chance.clamp(0.0, 1.0),
                        },
                        compiled_condition.clone(),
                    ));
                }
            }
            Ok((
                timing,
                AbilityEffect::BaseMitigationStatsBonus(fraction),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::CumulativeBaseMitigationStatsBonus => {
            if timing != TimingWindow::RoundStart {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if !matches!(
                spec.target,
                AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
            ) || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let fraction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::CumulativeBaseMitigationStatsBonus(fraction),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::HostileBaseDefenseStatsReduction => {
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart) {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if spec.target != AbilityTargetSpec::DefenderOpponent
                || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let fraction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            if timing == TimingWindow::CombatBegin {
                if let Some(chance) = spec
                    .chance
                    .as_ref()
                    .and_then(|c| c.scalar)
                    .filter(|c| c.is_finite() && *c < 1.0)
                {
                    return Ok((
                        timing,
                        AbilityEffect::ChanceHostileBaseDefenseStatsReduction {
                            reduction: fraction.max(0.0),
                            chance: chance.clamp(0.0, 1.0),
                        },
                        compiled_condition.clone(),
                    ));
                }
            }
            Ok((
                timing,
                AbilityEffect::HostileBaseDefenseStatsReduction(fraction.max(0.0)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::CumulativeHostileBaseDefenseStatsReduction => {
            if timing != TimingWindow::RoundStart {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if spec.target != AbilityTargetSpec::DefenderOpponent
                || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let fraction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(fraction.max(0.0)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::BasePiercingStatsBonus => {
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart) {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if !matches!(
                spec.target,
                AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
            ) || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let fraction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::BasePiercingStatsBonus(fraction),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::BaseArmorPiercingBonus => {
            let on_hit = timing == TimingWindow::AttackPhase && spec.officer.post_weapon_grant;
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart) && !on_hit {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if !matches!(
                spec.target,
                AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
            ) || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let fraction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let effect = if on_hit {
                AbilityEffect::OnHitBaseArmorPiercingBonus(fraction)
            } else {
                AbilityEffect::BaseArmorPiercingBonus(fraction)
            };
            Ok((timing, effect, compiled_condition.clone()))
        }
        AbilityModifierSpec::BaseShieldPiercingBonus
        | AbilityModifierSpec::BaseAccuracyBonus
        | AbilityModifierSpec::BaseDodgeBonus
        | AbilityModifierSpec::CumulativeBaseAccuracyBonus
        | AbilityModifierSpec::CumulativeHostileBaseDodgeReduction
        | AbilityModifierSpec::HostileIsolyticDamageReduction => {
            use AbilityModifierSpec as M;
            use TimingWindow as T;
            let timing_ok = match spec.modifier {
                M::BaseDodgeBonus => {
                    matches!(timing, T::CombatBegin | T::RoundStart | T::SelfShieldBreak)
                }
                M::CumulativeBaseAccuracyBonus => timing == T::RoundStart,
                M::CumulativeHostileBaseDodgeReduction => timing == T::RoundEnd,
                _ => matches!(timing, T::CombatBegin | T::RoundStart),
            };
            if !timing_ok {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            let hits_opponent = matches!(
                spec.modifier,
                M::CumulativeHostileBaseDodgeReduction | M::HostileIsolyticDamageReduction
            );
            let target_ok = if hits_opponent {
                spec.target == AbilityTargetSpec::DefenderOpponent
            } else {
                target_is_attacker_self(spec.target)
            };
            if !target_ok || spec.operation != AbilityOperationSpec::Add {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let fraction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let effect = match spec.modifier {
                M::BaseShieldPiercingBonus => AbilityEffect::BaseShieldPiercingBonus(fraction),
                M::BaseAccuracyBonus => AbilityEffect::BaseAccuracyBonus(fraction),
                M::BaseDodgeBonus => AbilityEffect::BaseDodgeBonus(fraction),
                M::CumulativeBaseAccuracyBonus => {
                    AbilityEffect::CumulativeBaseAccuracyBonus(fraction)
                }
                M::CumulativeHostileBaseDodgeReduction => {
                    AbilityEffect::CumulativeHostileBaseDodgeReduction(fraction.max(0.0))
                }
                _ => AbilityEffect::HostileIsolyticDamageReduction(fraction.max(0.0)),
            };
            Ok((timing, effect, compiled_condition.clone()))
        }
        AbilityModifierSpec::CumulativeBasePiercingStatsBonus => {
            if timing != TimingWindow::RoundStart {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if !matches!(
                spec.target,
                AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
            ) || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let fraction = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            Ok((
                timing,
                AbilityEffect::CumulativeBasePiercingStatsBonus(fraction),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::MitigationAdditive | AbilityModifierSpec::ShieldDeflection => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let add = fold_operator_to_additive_armor(op, v).ok_or(
                EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                },
            )?;
            Ok((
                timing,
                AbilityEffect::MitigationAdditive(mitigation_fraction_from_lcars_armor_value(add)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::ShotsBonus => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let bonus_pct = fold_operator_to_additive(op, v);
            // No declared duration: the grant stays for the rest of the fight.
            let duration_rounds =
                officer_spec_duration_rounds(spec, crate::combat::types::MAX_COMBAT_ROUNDS);
            let chance = spec
                .chance
                .as_ref()
                .and_then(|c| c.scalar)
                .filter(|c| c.is_finite())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            Ok((
                timing,
                AbilityEffect::ShotsBonus {
                    chance,
                    bonus_pct,
                    duration_rounds,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::FlatShotsBonus => {
            if !matches!(timing, TimingWindow::CombatBegin | TimingWindow::RoundStart) {
                return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
            }
            if !target_is_attacker_self(spec.target) || spec.operation != AbilityOperationSpec::Add
            {
                return Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                });
            }
            let shots = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let chance = spec
                .chance
                .as_ref()
                .and_then(|c| c.scalar)
                .filter(|c| c.is_finite())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            let duration_rounds =
                officer_spec_duration_rounds(spec, crate::combat::types::MAX_COMBAT_ROUNDS);
            // A guaranteed combat-start bonus without a duration needs no per-grant bookkeeping.
            let effect = if timing == TimingWindow::CombatBegin
                && chance >= 1.0
                && duration_rounds == crate::combat::types::MAX_COMBAT_ROUNDS
            {
                AbilityEffect::FlatShotsBonus(shots)
            } else {
                AbilityEffect::TimedFlatShotsBonus {
                    chance,
                    shots,
                    duration_rounds,
                }
            };
            Ok((timing, effect, compiled_condition.clone()))
        }
        AbilityModifierSpec::StateMorale => {
            let chance = spec
                .chance
                .as_ref()
                .and_then(|c| c.scalar)
                .filter(|c| c.is_finite())
                .unwrap_or(0.0);
            let duration_rounds = officer_spec_duration_rounds(spec, 1);
            let effect = if duration_rounds > 1 {
                AbilityEffect::TimedMorale {
                    chance,
                    duration_rounds,
                }
            } else {
                AbilityEffect::Morale(chance)
            };
            Ok((timing, effect, compiled_condition.clone()))
        }
        AbilityModifierSpec::StateAssimilated => {
            let chance = spec
                .chance
                .as_ref()
                .and_then(|c| c.scalar)
                .filter(|c| c.is_finite())
                .unwrap_or(0.0);
            let duration_rounds = officer_spec_duration_rounds(spec, 1);
            Ok((
                timing,
                AbilityEffect::Assimilated {
                    chance,
                    duration_rounds,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::StateHullBreach => {
            let chance = spec
                .chance
                .as_ref()
                .and_then(|c| c.scalar)
                .filter(|c| c.is_finite())
                .unwrap_or(0.0);
            let duration_rounds = officer_spec_duration_rounds(spec, 1);
            Ok((
                timing,
                AbilityEffect::HullBreach {
                    chance,
                    duration_rounds,
                    requires_critical: false,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::StateBurning => {
            let chance = spec
                .chance
                .as_ref()
                .and_then(|c| c.scalar)
                .filter(|c| c.is_finite())
                .unwrap_or(0.0);
            let duration_rounds = officer_spec_duration_rounds(spec, 1);
            Ok((
                timing,
                AbilityEffect::Burning {
                    chance,
                    duration_rounds,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::Dodge => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let add = fold_operator_to_additive_armor(op, v).ok_or(
                EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                },
            )?;
            Ok((
                timing,
                AbilityEffect::DodgeBonus(mitigation_fraction_from_lcars_armor_value(add)),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::ShieldHp => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            match op {
                "add" => Ok((
                    timing,
                    AbilityEffect::ShieldHpMultiplier(v),
                    compiled_condition.clone(),
                )),
                "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add"
                | "multiplybaseadd" => {
                    let bonus = v - 1.0;
                    if bonus.is_finite() && bonus > 0.0 {
                        Ok((
                            timing,
                            AbilityEffect::ShieldRegenMaxFraction(bonus),
                            compiled_condition.clone(),
                        ))
                    } else {
                        Err(EffectSpecCompileError::UnsupportedModifierOperation {
                            modifier: spec.modifier,
                            operation: spec.operation,
                        })
                    }
                }
                _ => Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                }),
            }
        }
        AbilityModifierSpec::HullHp => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            match op {
                "add" => Ok((
                    timing,
                    AbilityEffect::HullHpMultiplier(v),
                    compiled_condition.clone(),
                )),
                "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add"
                | "multiplybaseadd" => {
                    let bonus = v - 1.0;
                    if bonus.is_finite() && bonus >= 0.0 {
                        Ok((
                            timing,
                            AbilityEffect::HullHpMultiplier(bonus),
                            compiled_condition.clone(),
                        ))
                    } else {
                        Err(EffectSpecCompileError::UnsupportedModifierOperation {
                            modifier: spec.modifier,
                            operation: spec.operation,
                        })
                    }
                }
                _ => Err(EffectSpecCompileError::UnsupportedModifierOperation {
                    modifier: spec.modifier,
                    operation: spec.operation,
                }),
            }
        }
        AbilityModifierSpec::Accuracy => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let add = fold_operator_to_additive(op, v);
            Ok((
                timing,
                AbilityEffect::AccuracyBonus(add),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::DefenderFireDelay => {
            let delay_from_value = spec
                .value
                .as_ref()
                .and_then(|v| v.scalar)
                .filter(|s| s.is_finite() && *s >= 1.0 && *s <= 10.0)
                .map(|s| s.round() as u32);
            // The ability value is the delay in rounds ("delay the opponent's weapon fire by one
            // round"). `num_rounds` is only a fallback for rows without a usable value.
            let delay_rounds = delay_from_value
                .unwrap_or_else(|| officer_spec_duration_rounds(spec, 1))
                .max(1);
            let chance = spec
                .chance
                .as_ref()
                .and_then(|c| c.scalar)
                .filter(|c| c.is_finite())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            let requires_critical = spec.officer.requires_critical;
            Ok((
                timing,
                AbilityEffect::DefenderFireDelay {
                    chance,
                    delay_rounds,
                    requires_critical,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::AttackerWeaponRecharge => {
            let chance = spec
                .chance
                .as_ref()
                .and_then(|c| c.scalar)
                .filter(|c| c.is_finite())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            let duration_rounds = officer_spec_duration_rounds(spec, 1);
            Ok((
                timing,
                AbilityEffect::ShotsBonus {
                    chance,
                    bonus_pct: 1.0,
                    duration_rounds,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::RandomDefenderState => {
            let chance = spec
                .chance
                .as_ref()
                .and_then(|c| c.scalar)
                .filter(|c| c.is_finite())
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            let duration_rounds = officer_spec_duration_rounds(spec, 3);
            let pairs = random_state_weighted_outcomes(&spec.officer.random_state_weights);
            let (state_outcome_count, state_outcomes) =
                crate::combat::abilities::pack_random_defender_state_outcomes(&pairs);
            Ok((
                timing,
                AbilityEffect::RandomDefenderState {
                    chance,
                    duration_rounds,
                    state_outcome_count,
                    state_outcomes,
                },
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::OpponentCaptainManeuverEffect => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let mult = match op {
                "sub" | "mul_sub" | "multiplysub" | "multiply_base_sub" | "multiplybasesub" => {
                    (1.0 - v).clamp(0.0, 1.0)
                }
                "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add"
                | "multiplybaseadd" => v.clamp(0.0, 1.0),
                _ => (1.0 - v).clamp(0.0, 1.0),
            };
            Ok((
                timing,
                AbilityEffect::OpponentCaptainManeuverMultiplier(mult),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::CaptainManeuverEffectiveness => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let mult = match op {
                "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add"
                | "multiplybaseadd" => 1.0 + v,
                "sub" | "mul_sub" | "multiplysub" | "multiply_base_sub" | "multiplybasesub" => {
                    (1.0 - v).max(0.0)
                }
                _ => 1.0 + v,
            };
            Ok((
                timing,
                AbilityEffect::CaptainManeuverMultiplier(mult),
                compiled_condition.clone(),
            ))
        }
        AbilityModifierSpec::BridgeAbilityEffectiveness => {
            let v = scalar_fraction(
                spec.value
                    .as_ref()
                    .ok_or(EffectSpecCompileError::MissingScalarValue)?,
            )?;
            let bonus_add = match op {
                "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add"
                | "multiplybaseadd" => v,
                "add" => v,
                _ => v,
            }
            .max(0.0);
            Ok((
                timing,
                AbilityEffect::BridgeAbilityEffectivenessBonus(bonus_add),
                compiled_condition.clone(),
            ))
        }
        _ => Err(EffectSpecCompileError::UnsupportedModifierOperation {
            modifier: spec.modifier,
            operation: spec.operation,
        }),
    }
}

/// Crew-aggregate `extra_attack` proc contribution compiled from an
/// [`AbilityModifierSpec::ExtraAttackProc`] spec. Consumers (the LCARS resolver) fold these
/// across all crewed officers into [`crate::combat::types::BuffSet::proc_chance`] /
/// `proc_multiplier`. The aggregation rule (highest-chance-wins, tiebroken by highest
/// multiplier) lives in the consumer, not here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuffSetProcContribution {
    pub chance: f64,
    pub multiplier: f64,
}

/// How a [`StaticBuffContribution`] combines with the existing accumulator value in
/// `BuffSet.static_buffs`. The two LCARS sources are passive-permanent `stat_modify` /
/// mapped-tag effects (resolver Loop A) and combat-begin `accuracy` mods (Loop B). Both
/// emit `Multiply` when the underlying LCARS operator is from the multiply family, else `Add`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaticBuffOp {
    Add,
    Multiply,
}

/// A single LCARS effect compiled into a (stat_key, op, value) tuple ready to fold into
/// [`crate::combat::types::BuffSet::static_buffs`]. The stat key is LCARS-side (e.g.
/// `"weapon_damage"`, `"accuracy"`, or the synthetic `"accuracy_cb_mult"` for multiplicative
/// accuracy combat-begin mods) — chosen by the caller, since the dispatch lives in the resolver.
#[derive(Debug, Clone, PartialEq)]
pub struct StaticBuffContribution {
    pub stat_key: String,
    pub op: StaticBuffOp,
    pub value: f64,
}

impl StaticBuffContribution {
    /// Fold this contribution into a `BuffSet.static_buffs`-style map. New keys take the value
    /// directly (`*=` against an absent multiplicative entry would zero everything).
    pub fn apply(&self, buffs: &mut std::collections::HashMap<String, f64>) {
        match (buffs.get_mut(&self.stat_key), self.op) {
            (Some(total), StaticBuffOp::Multiply) => *total *= self.value,
            (Some(total), StaticBuffOp::Add) => *total += self.value,
            (None, _) => {
                buffs.insert(self.stat_key.clone(), self.value);
            }
        }
    }
}

/// Classify a normalized LCARS operator string into [`StaticBuffOp`]. The multiply family
/// includes `multiply`, `mul_add` / `multiplyadd`, and `multiply_base_add` / `multiplybaseadd`;
/// everything else (including unset / `add` / `sub` / `set`) folds as additive.
pub fn static_buff_op_from_lcars_op(normalized_op: &str) -> StaticBuffOp {
    if matches!(
        normalized_op,
        "multiply" | "mul_add" | "multiplyadd" | "multiply_base_add" | "multiplybaseadd"
    ) {
        StaticBuffOp::Multiply
    } else {
        StaticBuffOp::Add
    }
}

/// Compile a passive-permanent `stat_modify` / mapped-tag [`CombatEffectSpec`] into a
/// [`StaticBuffContribution`]. Returns `None` when the spec has no resolvable scalar value.
///
/// Officer-rating fractions add within their shared percentage pool. Other channels read
/// the raw normalized LCARS op stashed in `spec.officer.lcars_op` so multiply-family
/// variants (`mul_add` etc.) retain their operation; the coarser `spec.operation` enum
/// collapses them all into `Add`.
///
/// `stat_key` is the LCARS-side stat string the caller uses as the
/// [`crate::combat::types::BuffSet::static_buffs`] hash-map key.
pub fn compile_officer_static_buff(
    spec: &CombatEffectSpec,
    stat_key: &str,
) -> Option<StaticBuffContribution> {
    let value = spec.value.as_ref()?.scalar?;
    // Officer-rating MultiplyAdd values are fractions of one shared percentage
    // pool. Two officers granting .08 and .50 contribute .58, not .04.
    // Other static stat channels retain their existing multiplicative semantics.
    let op = if matches!(
        stat_key,
        "officer_attack" | "officer_defense" | "officer_health" | "officer_stat_all"
    ) {
        StaticBuffOp::Add
    } else {
        static_buff_op_from_lcars_op(&lcars_op_from_officer_spec(spec))
    };
    Some(StaticBuffContribution {
        stat_key: stat_key.to_string(),
        op,
        value,
    })
}

/// Compile an [`AbilityModifierSpec::ExtraAttackProc`] spec into a
/// [`BuffSetProcContribution`]. Returns `None` for any other modifier (the caller is expected
/// to dispatch on `spec.modifier` before calling this).
///
/// Chance is read from `spec.chance.scalar` (clamped to `[0.0, 1.0]`); multiplier from
/// `spec.value.scalar` (floored at `1.0`). Defaults match the legacy LCARS walker:
/// `chance = 0.0`, `multiplier = 2.0`.
pub fn compile_officer_buffset_proc(spec: &CombatEffectSpec) -> Option<BuffSetProcContribution> {
    if spec.modifier != AbilityModifierSpec::ExtraAttackProc {
        return None;
    }
    let chance = spec
        .chance
        .as_ref()
        .and_then(|c| c.scalar)
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let multiplier = spec
        .value
        .as_ref()
        .and_then(|v| v.scalar)
        .unwrap_or(2.0)
        .max(1.0);
    Some(BuffSetProcContribution { chance, multiplier })
}

/// Research conditional attack-phase row: `weapon_damage` / `crit_*`, `add`, scalar fraction.
pub fn compile_research_attack_effect(
    modifier: AbilityModifierSpec,
    operation: AbilityOperationSpec,
    value: &ValueSpec,
) -> Result<AbilityEffect, EffectSpecCompileError> {
    if operation != AbilityOperationSpec::Add {
        return Err(EffectSpecCompileError::UnsupportedModifierOperation {
            modifier,
            operation,
        });
    }
    if value.by_rank.is_some() {
        return Err(EffectSpecCompileError::UnsupportedValueShape);
    }
    let v = scalar_fraction(value)?;
    match modifier {
        AbilityModifierSpec::WeaponDamage => Ok(AbilityEffect::AttackMultiplier(v)),
        AbilityModifierSpec::HullHp => Ok(AbilityEffect::HullHpMultiplier(v)),
        AbilityModifierSpec::ShieldHp => Ok(AbilityEffect::ShieldHpMultiplier(v)),
        AbilityModifierSpec::CritChance => Ok(AbilityEffect::CritChanceBonus(
            ship_ability_resolve::normalize_probability(v),
        )),
        AbilityModifierSpec::CritDamage => Ok(AbilityEffect::CritDamageMultiplier(
            (1.0 + v).max(crate::combat::EPSILON),
        )),
        AbilityModifierSpec::CritDamageFlat => Ok(AbilityEffect::BaseCritDamageBonus(v)),
        AbilityModifierSpec::ApexShred => Ok(AbilityEffect::ApexShredBonus(v)),
        AbilityModifierSpec::ApexBarrier => Ok(AbilityEffect::ApexBarrierBonus(v)),
        AbilityModifierSpec::CritMitigationRating => {
            Ok(AbilityEffect::CritMitigationRating(v.max(0.0)))
        }
        AbilityModifierSpec::InfusionCapacitors => {
            Ok(AbilityEffect::InfusionCapacitors(v.max(0.0)))
        }
        AbilityModifierSpec::InfusionCapacitorSpike => {
            Ok(AbilityEffect::InfusionCapacitorSpike(v.max(0.0)))
        }
        AbilityModifierSpec::PolaronMitigation => Ok(AbilityEffect::PolaronMitigation(v.max(0.0))),
        AbilityModifierSpec::PolaronMitigationMultiplier => {
            Ok(AbilityEffect::PolaronMitigationMultiplier(v.max(0.0)))
        }
        AbilityModifierSpec::HostileCritDamageReduction => {
            Ok(AbilityEffect::HostileCritDamageReduction {
                reduction: v.clamp(0.0, 0.95),
                duration_rounds: crate::combat::types::MAX_COMBAT_ROUNDS,
                additive_percentage_points: false,
                stacks: false,
            })
        }
        _ => Err(EffectSpecCompileError::UnsupportedModifierOperation {
            modifier,
            operation,
        }),
    }
}

/// Whether the target applies to the attacking ship (self-buff semantics).
pub fn target_is_attacker_self(t: AbilityTargetSpec) -> bool {
    matches!(
        t,
        AbilityTargetSpec::AttackerSelf | AbilityTargetSpec::SelfShip
    )
}

/// Full compile for a research-derived attack-phase [`CombatEffectSpec`] row.
pub fn compile_research_attack_phase_spec(
    spec: &CombatEffectSpec,
) -> Result<Ability, EffectSpecCompileError> {
    if !target_is_attacker_self(spec.target) {
        // Research attack rows are attacker self-buffs; other targets are unsupported here.
        return Err(EffectSpecCompileError::UnsupportedModifierOperation {
            modifier: spec.modifier,
            operation: spec.operation,
        });
    }
    let timing = compile_trigger(spec.trigger)?;
    if timing != TimingWindow::AttackPhase {
        return Err(EffectSpecCompileError::UnsupportedTrigger(spec.trigger));
    }
    let effect = compile_research_attack_effect(
        spec.modifier,
        spec.operation,
        spec.value
            .as_ref()
            .ok_or(EffectSpecCompileError::MissingScalarValue)?,
    )?;
    let condition = compile_conditions_and(&spec.conditions)?;
    let Some(cond) = condition else {
        return Err(EffectSpecCompileError::EmptyConditionParts);
    };
    Ok(Ability {
        weapon_scope: Default::default(),
        name: spec.id.clone(),
        class: AbilityClass::ShipAbility,
        timing,
        boostable: false,
        effect,
        condition: Some(cond),
    })
}

/// [`compile_research_attack_phase_spec`] wrapped as a ship [`CrewSeatContext`] (research conditional rows).
pub fn compile_research_attack_phase_spec_to_seat(
    spec: &CombatEffectSpec,
) -> Result<CrewSeatContext, EffectSpecCompileError> {
    let ability = compile_research_attack_phase_spec(spec)?;
    Ok(CrewSeatContext {
        seat: CrewSeat::Ship,
        ability,
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::abilities::AbilityCondition;
    use crate::data::combat_effect_spec::{
        CombatEffectSpec, EffectCategory, EffectConfidence, EffectSource, OfficerSpecAttrs,
    };

    #[test]
    fn compile_condition_tal_not_on_bridge() {
        let c = compile_condition(&AbilityConditionSpec::AttackerOfficerTalNotOnBridge).unwrap();
        assert!(matches!(c, AbilityCondition::AttackerOfficerTalNotOnBridge));
    }

    #[test]
    fn compile_condition_attacker_ship_id_is() {
        let c = compile_condition(&AbilityConditionSpec::AttackerShipIdIs {
            ship_id: "borg_cube".into(),
        })
        .unwrap();
        assert_eq!(c, AbilityCondition::AttackerShipIdIs("borg_cube".into()));
    }

    #[test]
    fn compile_condition_stfc_cc_token_errors() {
        let e = compile_condition(&AbilityConditionSpec::StfcCcToken {
            token: "TargetMaxLevel".into(),
        })
        .unwrap_err();
        assert!(matches!(
            e,
            EffectSpecCompileError::StfcCcTokenNotCompilable { .. }
        ));
    }

    #[test]
    fn ship_launched_maps_to_combat_begin() {
        assert_eq!(
            compile_trigger(AbilityTriggerSpec::ShipLaunched).unwrap(),
            TimingWindow::CombatBegin
        );
    }

    fn shield_mitigation_spec(target: AbilityTargetSpec, value: f64) -> CombatEffectSpec {
        CombatEffectSpec {
            id: "lcars:test:shield_mitigation".into(),
            source: EffectSource::LcarsOfficer,
            source_ref: None,
            text: None,
            trigger: AbilityTriggerSpec::CombatBegin,
            target,
            modifier: AbilityModifierSpec::ShieldMitigation,
            operation: AbilityOperationSpec::Add,
            value: Some(ValueSpec {
                scalar: Some(value),
                by_rank: None,
                unit: None,
                officer_stat_scaling: None,
            }),
            chance: None,
            duration: None,
            decay: None,
            accumulate: None,
            conditions: vec![],
            attributes: serde_json::Map::new(),
            officer: OfficerSpecAttrs::default(),
            stacking: None,
            category: Some(EffectCategory::Combat),
            confidence: Some(EffectConfidence::Authoritative),
        }
    }

    #[test]
    fn raw_enemy_piercing_reduction_preserves_uncapped_source_fraction() {
        let mut spec = shield_mitigation_spec(AbilityTargetSpec::DefenderOpponent, 2.1);
        spec.modifier = AbilityModifierSpec::HostileBasePiercingStatsReduction;
        let (timing, effect, _) = compile_officer_combat_spec(&spec).unwrap();
        assert_eq!(timing, TimingWindow::CombatBegin);
        assert_eq!(
            effect,
            AbilityEffect::HostileBasePiercingStatsReduction(2.1)
        );
        let mut boosted = AbilityEffect::HostileBasePiercingStatsReduction(0.7);
        crate::combat::abilities::scale_bridge_officer_ability_effect(&mut boosted, 2.0);
        assert!(
            matches!(boosted,AbilityEffect::HostileBasePiercingStatsReduction(v) if (v-2.1).abs()<1e-12)
        );
    }

    #[test]
    fn base_mitigation_stats_requires_self_round_start_and_preserves_large_fractions() {
        let mut spec = shield_mitigation_spec(AbilityTargetSpec::AttackerSelf, 5.0);
        spec.modifier = AbilityModifierSpec::BaseMitigationStatsBonus;
        spec.trigger = AbilityTriggerSpec::RoundStart;
        let (timing, effect, _) = compile_officer_combat_spec(&spec).unwrap();
        assert_eq!(timing, TimingWindow::RoundStart);
        assert_eq!(effect, AbilityEffect::BaseMitigationStatsBonus(5.0));
        spec.trigger = AbilityTriggerSpec::AttackPhase;
        assert!(compile_officer_combat_spec(&spec).is_err());
        spec.trigger = AbilityTriggerSpec::RoundStart;
        spec.target = AbilityTargetSpec::DefenderOpponent;
        assert!(compile_officer_combat_spec(&spec).is_err());
        spec.target = AbilityTargetSpec::AttackerSelf;
        spec.operation = AbilityOperationSpec::Multiply;
        assert!(compile_officer_combat_spec(&spec).is_err());
    }

    fn seska_shaped_crit_damage_spec() -> CombatEffectSpec {
        CombatEffectSpec {
            id: "lcars:test:on_hit_crit_damage".into(),
            source: EffectSource::LcarsOfficer,
            source_ref: None,
            text: None,
            trigger: AbilityTriggerSpec::AttackPhase,
            target: AbilityTargetSpec::SelfShip,
            modifier: AbilityModifierSpec::CritDamage,
            operation: AbilityOperationSpec::Add,
            value: Some(ValueSpec {
                scalar: Some(0.4),
                by_rank: None,
                unit: None,
                officer_stat_scaling: None,
            }),
            chance: None,
            duration: Some(DurationSpec::Rounds { rounds: 4 }),
            decay: None,
            accumulate: None,
            conditions: vec![],
            attributes: serde_json::Map::new(),
            officer: OfficerSpecAttrs::default(),
            stacking: None,
            category: Some(EffectCategory::Combat),
            confidence: Some(EffectConfidence::Authoritative),
        }
    }

    #[test]
    fn attack_phase_crit_damage_with_finite_duration_compiles_to_on_hit_stack() {
        let spec = seska_shaped_crit_damage_spec();
        let (timing, effect, condition) =
            compile_officer_combat_spec(&spec).expect("seska-shaped row compiles");
        assert_eq!(timing, TimingWindow::AttackPhase);
        assert!(
            matches!(
                effect,
                AbilityEffect::OnHitCritDamageStack {
                    bonus,
                    duration_rounds: 4,
                } if (bonus - 0.4).abs() < 1e-12
            ),
            "expected OnHitCritDamageStack, got {effect:?}"
        );
        // Intrinsic duration: no RoundRange gate may clip the per-weapon expiry.
        fn has_round_range(c: &AbilityCondition) -> bool {
            match c {
                AbilityCondition::RoundRange { .. } => true,
                AbilityCondition::And(cs) | AbilityCondition::Or(cs) => {
                    cs.iter().any(has_round_range)
                }
                AbilityCondition::Not(inner) => has_round_range(inner),
                _ => false,
            }
        }
        assert!(
            !condition.as_ref().is_some_and(has_round_range),
            "OnHitCritDamageStack must not get a RoundRange gate: {condition:?}"
        );
    }

    #[test]
    fn attack_phase_crit_damage_without_duration_stays_flat_multiplier() {
        let mut spec = seska_shaped_crit_damage_spec();
        spec.duration = None;
        let (_, effect, _) = compile_officer_combat_spec(&spec).expect("compiles");
        assert!(
            matches!(effect, AbilityEffect::CritDamageMultiplier(m) if (m - 1.4).abs() < 1e-12),
            "no duration -> classic flat multiplier, got {effect:?}"
        );
    }

    #[test]
    fn weapon_scope_extracted_from_conditions_top_level_and_and() {
        let kinetic = AbilityConditionSpec::AttackerWeaponScope {
            scope: "kinetic".into(),
        };
        assert_eq!(
            weapon_scope_from_conditions(std::slice::from_ref(&kinetic)),
            WeaponTypeScope::KineticOnly
        );
        assert_eq!(
            weapon_scope_from_conditions(&[AbilityConditionSpec::And {
                all: vec![AbilityConditionSpec::MoraleActive, kinetic.clone()],
            }]),
            WeaponTypeScope::KineticOnly
        );
        assert_eq!(
            weapon_scope_from_conditions(&[AbilityConditionSpec::AttackerWeaponScope {
                scope: "energy".into(),
            }]),
            WeaponTypeScope::EnergyOnly
        );
        assert_eq!(weapon_scope_from_conditions(&[]), WeaponTypeScope::All);
        // Conflicting scopes collapse to All (no known upstream row carries both).
        assert_eq!(
            weapon_scope_from_conditions(&[
                kinetic,
                AbilityConditionSpec::AttackerWeaponScope {
                    scope: "energy".into(),
                },
            ]),
            WeaponTypeScope::All
        );
    }

    #[test]
    fn compile_condition_weapon_scope_is_literal_true_in_tree() {
        let c = compile_condition(&AbilityConditionSpec::AttackerWeaponScope {
            scope: "kinetic".into(),
        })
        .unwrap();
        assert_eq!(c, AbilityCondition::LiteralBool(true));
    }

    #[test]
    fn shield_mitigation_compile_attacker_self_emits_attacker_bonus_variant() {
        // target=AttackerSelf shieldmitigation effects buff the attacker's own mitigation on
        // counter-fire. They must NOT compile to `ShieldMitigationBonus`, which the engine
        // adds to the *defender's* mitigation (would buff the defender and hurt the attacker).
        let spec = shield_mitigation_spec(AbilityTargetSpec::AttackerSelf, 0.18);
        let (_, effect, _) = compile_officer_combat_spec(&spec).expect("self mitigation compiles");
        assert!(
            matches!(effect, AbilityEffect::AttackerShieldMitigationBonus(v) if (v - 0.18).abs() < 1e-12),
            "AttackerSelf target must emit AttackerShieldMitigationBonus, got {effect:?}"
        );
    }

    #[test]
    fn combat_begin_intrinsic_duration_effect_does_not_add_round_range_gate() {
        // Effects that carry their own `duration_rounds` field (compiled `ShotsBonus`,
        // `DefenderFireDelay`, `Burning`, etc.) must NOT also be AND'd with a `RoundRange`
        // condition — that would clip the engine-managed duration to round 1.
        let spec = CombatEffectSpec {
            id: "lcars:test:shots_bonus".into(),
            source: EffectSource::LcarsOfficer,
            source_ref: None,
            text: None,
            trigger: AbilityTriggerSpec::CombatBegin,
            target: AbilityTargetSpec::AttackerSelf,
            modifier: AbilityModifierSpec::ShotsBonus,
            operation: AbilityOperationSpec::Multiply,
            value: Some(ValueSpec {
                scalar: Some(1.3),
                by_rank: None,
                unit: None,
                officer_stat_scaling: None,
            }),
            chance: None,
            duration: Some(DurationSpec::Rounds { rounds: 3 }),
            decay: None,
            accumulate: None,
            conditions: vec![],
            attributes: serde_json::Map::new(),
            officer: OfficerSpecAttrs::default(),
            stacking: None,
            category: Some(EffectCategory::Combat),
            confidence: Some(EffectConfidence::Authoritative),
        };
        let (_, effect, condition) =
            compile_officer_combat_spec(&spec).expect("combat begin shots bonus");
        assert!(
            matches!(
                effect,
                AbilityEffect::ShotsBonus {
                    duration_rounds: 3,
                    ..
                }
            ),
            "ShotsBonus should carry duration_rounds=3 on the effect; got {effect:?}"
        );
        assert!(
            !matches!(condition, Some(AbilityCondition::RoundRange { .. })),
            "Effect with intrinsic duration_rounds should not get a RoundRange gate; got {condition:?}"
        );
    }

    #[test]
    fn combat_begin_scalar_effect_with_duration_adds_round_range_gate() {
        // Scalar effects (no intrinsic duration field) buffed into per-round accumulators at
        // `CombatBegin` need an explicit `RoundRange { 1, duration }` gate so they don't leak
        // into the accumulator for the rest of the fight. Regression test for the Harrison
        // Sabotage `ShieldMitigationBypassFraction` first-round-only semantic.
        let mut spec = shield_mitigation_spec(AbilityTargetSpec::DefenderOpponent, 0.7);
        spec.modifier = AbilityModifierSpec::ShieldMitigationBypass;
        spec.duration = Some(DurationSpec::Rounds { rounds: 1 });
        spec.trigger = AbilityTriggerSpec::CombatBegin;
        let (_, _, condition) =
            compile_officer_combat_spec(&spec).expect("combat begin shield mitigation");
        assert!(
            condition_contains_round_range_1_1(condition.as_ref()),
            "CombatBegin scalar effect with duration_rounds=1 should get RoundRange {{1,1}}; got {condition:?}"
        );
    }

    #[test]
    fn shield_mitigation_bypass_emits_bypass_fraction() {
        // Harrison's "Sabotage": canonical `op: MultiplySub, value 0.7 (rank 2), target EnemyShip`
        // → the LCARS adapter emits the explicit `ShieldMitigationBypass` modifier, which compiles
        // to multiplicative bypass `mitigation × (1 - 0.7)`. Regression test for the
        // `harrison-56cc6c` fidelity gap.
        let mut spec = shield_mitigation_spec(AbilityTargetSpec::DefenderOpponent, 0.7);
        spec.modifier = AbilityModifierSpec::ShieldMitigationBypass;
        spec.duration = Some(DurationSpec::Rounds { rounds: 1 });
        let (_, effect, condition) =
            compile_officer_combat_spec(&spec).expect("defender shield mitigation");
        assert!(
            matches!(effect, AbilityEffect::ShieldMitigationBypassFraction(v) if (v - 0.7).abs() < 1e-12),
            "DefenderOpponent target should emit ShieldMitigationBypassFraction(0.7), got {effect:?}"
        );
        // The bypass effect has no intrinsic `duration_rounds` field, so the compiler MUST add a
        // `RoundRange { 1, 1 }` gate from the spec's `duration_rounds: 1` — without it the
        // accumulator would stay buffed for the entire fight (Harrison "first round only").
        assert!(
            condition_contains_round_range_1_1(condition.as_ref()),
            "Scalar bypass effect at CombatBegin with duration_rounds=1 should be gated by RoundRange {{1,1}}; got {condition:?}"
        );
    }

    /// True when the condition is `RoundRange { 1, 1 }` directly, or is an `And` whose immediate
    /// children include such a node. Used by Sabotage / Harrison regression assertions.
    fn condition_contains_round_range_1_1(condition: Option<&AbilityCondition>) -> bool {
        let Some(c) = condition else {
            return false;
        };
        match c {
            AbilityCondition::RoundRange { min: 1, max: 1 } => true,
            AbilityCondition::And(parts) => parts.iter().any(|child| {
                matches!(child, AbilityCondition::RoundRange { min: 1, max: 1 })
                    || matches!(child, AbilityCondition::And(_))
                        && condition_contains_round_range_1_1(Some(child))
            }),
            _ => false,
        }
    }

    #[test]
    fn round_start_finite_duration_adds_round_range_gate_unless_regranted_each_round() {
        let mut spec = shield_mitigation_spec(AbilityTargetSpec::DefenderOpponent, 0.7);
        spec.duration = Some(DurationSpec::Rounds { rounds: 1 });
        spec.trigger = AbilityTriggerSpec::RoundStart;
        // TOS Uhura: "as long as the ship has Morale" cuts enemy shield mitigation every round.
        let (_, _, condition) =
            compile_officer_combat_spec(&spec).expect("round start shield mitigation");
        assert_eq!(condition, None);

        spec.modifier = AbilityModifierSpec::ShieldMitigationBypass;
        let (_, _, condition) = compile_officer_combat_spec(&spec).expect("round start bypass");
        assert!(
            matches!(
                condition,
                Some(AbilityCondition::RoundRange { min: 1, max: 1 })
            ),
            "RoundStart finite duration should add RoundRange gate, got {condition:?}"
        );
    }

    #[test]
    fn shield_mitigation_bypass_clamps_at_100pct() {
        // Belt-and-suspenders clamp: a single source with value > 1.0 must not bypass more than
        // 100% of the defender's mitigation. (The engine also clamps the *total* across sources.)
        let mut spec = shield_mitigation_spec(AbilityTargetSpec::DefenderOpponent, 1.4);
        spec.modifier = AbilityModifierSpec::ShieldMitigationBypass;
        let (_, effect, _) =
            compile_officer_combat_spec(&spec).expect("shield mitigation bypass > 100%");
        assert!(
            matches!(effect, AbilityEffect::ShieldMitigationBypassFraction(v) if (v - 1.0).abs() < 1e-12),
            "Bypass > 100% must clamp to 1.0; got {effect:?}"
        );
    }

    #[test]
    fn enemy_shield_regen_sub_at_round_start_compiles_defender_drain() {
        let spec = CombatEffectSpec {
            id: "lcars:test:sam_kirk_drain".into(),
            source: EffectSource::LcarsOfficer,
            source_ref: None,
            text: None,
            trigger: AbilityTriggerSpec::RoundStart,
            target: AbilityTargetSpec::DefenderOpponent,
            modifier: AbilityModifierSpec::OfficerShieldRegenFlat,
            operation: AbilityOperationSpec::Add,
            value: Some(ValueSpec {
                scalar: Some(0.1),
                by_rank: None,
                unit: None,
                officer_stat_scaling: None,
            }),
            chance: None,
            duration: Some(DurationSpec::Permanent),
            decay: None,
            accumulate: None,
            conditions: vec![],
            attributes: serde_json::Map::new(),
            officer: OfficerSpecAttrs {
                lcars_op: Some("sub".into()),
                ..Default::default()
            },
            stacking: None,
            category: Some(EffectCategory::Combat),
            confidence: Some(EffectConfidence::Authoritative),
        };
        let (_, effect, _) = compile_officer_combat_spec(&spec).expect("enemy drain");
        assert!(
            matches!(
                effect,
                AbilityEffect::DefenderShieldDrainPerRound {
                    fraction,
                    duration_rounds
                } if (fraction - 0.1).abs() < 1e-12 && duration_rounds >= 10
            ),
            "enemy sub shield_regen at round start → DefenderShieldDrainPerRound, got {effect:?}"
        );
    }

    #[test]
    fn officer_max_fraction_regen_compiles_to_distinct_effects() {
        let mut spec = CombatEffectSpec {
            id: "lcars:test:max_shield_regen".into(),
            source: EffectSource::LcarsOfficer,
            source_ref: None,
            text: None,
            trigger: AbilityTriggerSpec::RoundStart,
            target: AbilityTargetSpec::SelfShip,
            modifier: AbilityModifierSpec::OfficerShieldRegenMaxFraction,
            operation: AbilityOperationSpec::Add,
            value: Some(ValueSpec {
                scalar: Some(0.12),
                by_rank: None,
                unit: None,
                officer_stat_scaling: None,
            }),
            chance: None,
            duration: None,
            decay: None,
            accumulate: None,
            conditions: vec![],
            attributes: serde_json::Map::new(),
            officer: OfficerSpecAttrs::default(),
            stacking: None,
            category: Some(EffectCategory::Combat),
            confidence: Some(EffectConfidence::Authoritative),
        };
        let (_, effect, _) = compile_officer_combat_spec(&spec).expect("shield max fraction");
        assert!(
            matches!(effect, AbilityEffect::ShieldRegenMaxFraction(v) if (v - 0.12).abs() < 1e-12)
        );

        spec.id = "lcars:test:max_hull_regen".into();
        spec.modifier = AbilityModifierSpec::OfficerHullRegenMaxFraction;
        spec.value.as_mut().unwrap().scalar = Some(0.25);
        let (_, effect, _) = compile_officer_combat_spec(&spec).expect("hull max fraction");
        assert!(
            matches!(effect, AbilityEffect::HullRegenMaxFraction(v) if (v - 0.25).abs() < 1e-12)
        );
    }

    #[test]
    fn conditional_max_hull_compiles_to_max_health_not_regeneration() {
        let mut spec = shield_mitigation_spec(AbilityTargetSpec::SelfShip, 1.4);
        spec.modifier = AbilityModifierSpec::HullHp;
        spec.trigger = AbilityTriggerSpec::ShipLaunched;
        spec.officer.lcars_op = Some("multiply".into());
        let (timing, effect, _) = compile_officer_combat_spec(&spec).unwrap();
        assert_eq!(timing, TimingWindow::CombatBegin);
        assert!(matches!(effect, AbilityEffect::HullHpMultiplier(v) if (v - 0.4).abs() < 1e-12));

        // Explicit hull repair is a separate modifier and must remain repair.
        spec.modifier = AbilityModifierSpec::OfficerHullRegenMaxFraction;
        spec.value.as_mut().unwrap().scalar = Some(0.2);
        let (_, effect, _) = compile_officer_combat_spec(&spec).unwrap();
        assert!(
            matches!(effect, AbilityEffect::HullRegenMaxFraction(v) if (v - 0.2).abs() < 1e-12)
        );
    }

    #[test]
    fn research_attack_phase_compiles_ns_burning_example() {
        let spec = CombatEffectSpec {
            id: "research:wd:1".into(),
            source: EffectSource::ResearchCatalog,
            source_ref: None,
            text: None,
            trigger: AbilityTriggerSpec::AttackPhase,
            target: AbilityTargetSpec::SelfShip,
            modifier: AbilityModifierSpec::WeaponDamage,
            operation: AbilityOperationSpec::Add,
            value: Some(ValueSpec {
                scalar: Some(0.01),
                by_rank: None,
                unit: None,
                officer_stat_scaling: None,
            }),
            chance: None,
            duration: None,
            decay: None,
            accumulate: None,
            conditions: vec![AbilityConditionSpec::DefenderBurning],
            attributes: serde_json::Map::new(),
            officer: OfficerSpecAttrs::default(),
            stacking: None,
            category: Some(EffectCategory::Combat),
            confidence: Some(EffectConfidence::Authoritative),
        };
        let a = compile_research_attack_phase_spec(&spec).unwrap();
        assert_eq!(a.timing, TimingWindow::AttackPhase);
        assert!(matches!(a.effect, AbilityEffect::AttackMultiplier(x) if (x - 0.01).abs() < 1e-12));
    }
}
