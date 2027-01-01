//! Slot-by-slot Diversity Beam Search over full legal officer pools (roadmap §2.1).
//!
//! Unlike the enumerative generator (which narrows large pools to ~10 captains and ~12 bridge
//! officers before enumeration), diversity beam search scores **every** legal officer directly
//! from their compiled LCARS abilities folded against the scenario's static combat gates
//! ([`fold_static_condition`]), then expands 6 parallel tactical beams slot-by-slot:
//!
//! 0. `damage` — weapon/crit/isolytic/apex-shred/shots/proc offense
//! 1. `survivability` — mitigation/dodge/armor/shield-deflection/enemy-crit-reduction/regen
//! 2. `r1_burst` — CombatBegin / early-round burst, shield bypass, shots, flat crit/isolytic
//! 3. `sustain_chain` — hull/shield regeneration, prev-round repair, on-kill regen, ramp
//! 4. `anti_dodge_pierce` — piercing, accuracy, morale (+10% all piercing), enemy pierce debuff
//! 5. `captain_diversity` — distinct captain groups paired via native [`OfficerSynergyIdentity`]
//!
//! Beam search **only proposes** legal, constraint-compliant crews; Monte Carlo racing and
//! independent confirmation remain the sole judge of crew quality.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::combat::condition::{fold_static_condition, FoldedCondition};
use crate::combat::{
    AbilityClass, AbilityCondition, AbilityEffect, CombatContext, CrewSeat, EnemyType,
    TimingWindow, NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use crate::data::data_registry::DataRegistry;
use crate::data::heuristics::BelowDecksPoolMode;
use crate::data::synergy::{captain_synergy_indices, OfficerSynergyIdentity};
use crate::lcars::{resolve_officer_ability, LcarsOfficer};
use crate::optimizer::constraints::{
    filter_candidates, normalize_officer_name, CrewSearchConstraints,
};
use crate::optimizer::crew_generator::{CrewCandidate, OfficerPools, BRIDGE_SLOTS};
use crate::optimizer::monte_carlo::crew_candidate_stable_hash;
use crate::optimizer::monte_carlo::scenario::SharedScenarioData;
use crate::optimizer::qd_archive::{captain_group_lookup_from_registry, resolve_captain_group};

/// Method-provenance label for crews proposed by diversity beam search.
pub const METHOD_BEAM_DIVERSITY: &str = "beam_diversity";

const NUM_BEAMS: usize = 6;
const BEAM_DAMAGE: usize = 0;
const BEAM_SURVIVABILITY: usize = 1;
const BEAM_R1_BURST: usize = 2;
const BEAM_SUSTAIN_CHAIN: usize = 3;
const BEAM_ANTI_DODGE_PIERCE: usize = 4;
const BEAM_CAPTAIN_DIVERSITY: usize = 5;

const STATE_MORALE: u8 = 1 << 0;
const STATE_BURNING: u8 = 1 << 1;
const STATE_HULL_BREACH: u8 = 1 << 2;
const STATE_ASSIMILATED: u8 = 1 << 3;

/// Parameters controlling diversity beam proposal generation.
#[derive(Debug, Clone)]
pub struct BeamSearchParams<'a> {
    /// Target number of distinct crews to propose across all 6 beams.
    pub target_count: usize,
    pub below_decks_slots: usize,
    pub below_decks_pool_mode: BelowDecksPoolMode,
    pub enemy_type: EnemyType,
    pub profile_id: Option<&'a str>,
    pub constraints: Option<&'a CrewSearchConstraints>,
}

#[derive(Debug, Clone)]
struct RoleProfile {
    name: String,
    norm: String,
    group_slug: String,
    synergy: Option<OfficerSynergyIdentity>,
    loot: crate::optimizer::loot::SeatLoot,
    /// Tactical scores along the 6 beam objectives (unconditional / statically true / non-state).
    scores: [f64; NUM_BEAMS],
    /// Tactical scores gated on dynamic combat states (`needs_state != 0`), discounted when unmet.
    state_gated_scores: [f64; NUM_BEAMS],
    /// Bridge ability effectiveness amplifier (e.g., Pike/Janeway captain maneuver).
    bridge_effectiveness_boost: f64,
    /// Captain maneuver amplifier.
    captain_maneuver_boost: f64,
    /// Combat states this officer can inflict/trigger in this role.
    provides_state: u8,
    /// Combat states this officer's conditional abilities reward in this role.
    needs_state: u8,
    /// Curated below-decks priority bonus (only used for below-decks ranking).
    curated_bd_bonus: f64,
    /// Raw LCARS Attack+Defense+Health tiebreaker.
    officer_power: f64,
}

impl RoleProfile {
    // Preserve the five other combat strategies. On loot searches, dedicate
    // the sustain beam to finding high-payout cores before combat tiebreaks.
    fn reward(&self, beam: usize) -> f64 {
        if beam == BEAM_SUSTAIN_CHAIN {
            self.loot.reward
        } else {
            0.0
        }
    }

    #[inline]
    fn standalone_score(&self, beam: usize) -> f64 {
        if beam == BEAM_CAPTAIN_DIVERSITY {
            self.scores[BEAM_DAMAGE]
                + self.scores[BEAM_SURVIVABILITY]
                + 0.35
                    * (self.state_gated_scores[BEAM_DAMAGE]
                        + self.state_gated_scores[BEAM_SURVIVABILITY])
        } else {
            self.scores[beam] + 0.35 * self.state_gated_scores[beam]
        }
    }

    #[inline]
    fn effective_score(&self, beam: usize, provided_states: u8) -> f64 {
        let (base, gated) = if beam == BEAM_CAPTAIN_DIVERSITY {
            (
                self.scores[BEAM_DAMAGE] + self.scores[BEAM_SURVIVABILITY],
                self.state_gated_scores[BEAM_DAMAGE] + self.state_gated_scores[BEAM_SURVIVABILITY],
            )
        } else {
            (self.scores[beam], self.state_gated_scores[beam])
        };
        let state_factor = if self.needs_state == 0 || (self.needs_state & provided_states) != 0 {
            1.0
        } else {
            0.15
        };
        base + gated * state_factor
    }
}

pub(crate) fn static_context_from_shared(shared: &SharedScenarioData) -> CombatContext {
    let defender_faction = shared.defender_faction_for_combat();
    let defender_hull_faction_id = shared
        .hostile_rec
        .as_ref()
        .and_then(|h| h.faction.as_ref().map(|f| f.id))
        .unwrap_or(0);
    let defender_hull_grade = shared
        .hostile_rec
        .as_ref()
        .and_then(|h| h.hull_grade)
        .unwrap_or(0);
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
        defender_faction,
        attacker_owner_faction: shared.attacker_owner_faction,
        defender_hull_faction_id,
        defender_hull_grade,
        defender_ship_type: shared.defender_ship_type_for_combat(),
        attacker_ship_type: shared.attacker_ship_type_for_combat(),
        attacker_ship_id: Arc::from(shared.ship.as_str()),
        defender_is_npc_hostile: shared.defender_opponent.defender_is_npc_hostile(),
        defender_is_player_ship: shared.defender_opponent.defender_is_player_ship(),
        attacker_tal_assigned_captain_or_bridge: false,
        defender_hostile_tag_mask: shared.defender_hostile_tag_mask_for_combat(),
        engagement_enemy_types: Arc::new(shared.engagement_enemy_types.clone()),
        combat_battle_type_id: shared.combat_context.combat_battle_type_id,
        defender_level: shared.defender_level,
        combat_game_context: shared.combat_context.combat_game_context,
        attacker_is_defending: shared.combat_context.attacker_is_defending,
        attacker_at_station: shared.combat_context.attacker_at_station,
    }
}

fn collect_needed_states(cond: &AbilityCondition) -> u8 {
    match cond {
        AbilityCondition::MoraleActive => STATE_MORALE,
        AbilityCondition::DefenderBurning => STATE_BURNING,
        AbilityCondition::DefenderHullBreach => STATE_HULL_BREACH,
        AbilityCondition::DefenderAssimilated => STATE_ASSIMILATED,
        AbilityCondition::And(parts) | AbilityCondition::Or(parts) => parts
            .iter()
            .fold(0u8, |acc, c| acc | collect_needed_states(c)),
        AbilityCondition::Not(inner) => collect_needed_states(inner),
        _ => 0,
    }
}

/// Saturating magnitude helper so huge raw stat numbers (e.g. flat Armor +5000) and fractional
/// multipliers (e.g. +0.50 weapon damage) map onto comparable dimensionless tactical units.
#[inline]
fn soft_mag(v: f64, scale: f64) -> f64 {
    if !v.is_finite() || v <= 0.0 {
        return 0.0;
    }
    (v / scale).min(4.0)
}

#[derive(Debug, Clone, Copy, Default)]
struct BeamPolaronContext {
    defender_has_polaron_weapons: bool,
    defender_requires_infusion: bool,
}

fn polaron_context_from_shared(shared: &SharedScenarioData) -> BeamPolaronContext {
    let defender_has_polaron_weapons = shared.cached_defender.as_ref().is_some_and(|d| {
        d.weapons
            .iter()
            .any(|w| w.weapon_type == crate::combat::WeaponType::Polaron)
    });
    let defender_requires_infusion = shared.hostile_rec.as_ref().is_some_and(|hostile| {
        let def_crew = crate::data::hostile_ability_resolve::hostile_abilities_to_defender_crew(
            &hostile.ability,
            crate::data::hostile_ability_resolve::hostile_ability_catalog_for_default_path(),
            hostile.level,
        );
        crate::combat::abilities::hostile_negates_standard_damage_active(&def_crew)
            || crate::combat::abilities::hostile_shield_restore_on_deplete_active(&def_crew)
    });
    BeamPolaronContext {
        defender_has_polaron_weapons,
        defender_requires_infusion,
    }
}

#[allow(clippy::too_many_arguments)]
fn score_single_effect(
    effect: AbilityEffect,
    timing: TimingWindow,
    weight: f64,
    polaron_ctx: BeamPolaronContext,
    scores: &mut [f64; NUM_BEAMS],
    provides_state: &mut u8,
    bridge_boost: &mut f64,
    captain_boost: &mut f64,
) {
    let early_mult = match timing {
        TimingWindow::CombatBegin => 1.35,
        TimingWindow::RoundStart | TimingWindow::AttackPhase | TimingWindow::DefensePhase => 1.0,
        _ => 0.75,
    };
    let w = weight;

    match effect {
        AbilityEffect::AttackMultiplier(v)
        | AbilityEffect::BaseWeaponDamageBonus(v)
        | AbilityEffect::ComponentBaseWeaponDamageBonus(v) => {
            let m = soft_mag(v, 0.25);
            scores[BEAM_DAMAGE] += w * m * 2.2;
            scores[BEAM_R1_BURST] += w * m * 2.0 * early_mult;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.4;
        }
        AbilityEffect::GalaxyAdditiveWeaponDamageGrowth {
            growth_per_round,
            ceiling,
        } => {
            let m = soft_mag(growth_per_round * 5.0 + ceiling, 0.50);
            scores[BEAM_DAMAGE] += w * m * 2.0;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.8;
        }
        AbilityEffect::CritChanceBonus(v) => {
            let m = soft_mag(v, 0.15);
            scores[BEAM_DAMAGE] += w * m * 2.1;
            scores[BEAM_R1_BURST] += w * m * 2.1 * early_mult;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.2;
        }
        AbilityEffect::CritDamageMultiplier(v) => {
            let bonus = if v > 1.0 { v - 1.0 } else { v };
            let m = soft_mag(bonus, 0.30);
            scores[BEAM_DAMAGE] += w * m * 2.0;
            scores[BEAM_R1_BURST] += w * m * 1.8 * early_mult;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.1;
        }
        AbilityEffect::BaseCritDamageBonus(v) => {
            let m = soft_mag(v, 0.30);
            scores[BEAM_DAMAGE] += w * m * 1.9;
            scores[BEAM_R1_BURST] += w * m * 1.7 * early_mult;
        }
        AbilityEffect::OnHitCritDamageStack { bonus, .. } => {
            let m = soft_mag(bonus, 0.10);
            scores[BEAM_DAMAGE] += w * m * 2.0;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.2;
        }
        AbilityEffect::OnHitTimedBonus {
            crit_chance,
            cascade_damage,
            ..
        } => {
            let m = soft_mag(crit_chance, 0.10) + soft_mag(cascade_damage, 0.08);
            scores[BEAM_DAMAGE] += w * m * 2.0;
            scores[BEAM_R1_BURST] += w * m * 1.5;
        }
        AbilityEffect::IsolyticDamageBonus(v) | AbilityEffect::IsolyticCascadeDamageBonus(v) => {
            let m = soft_mag(v, 0.15);
            scores[BEAM_DAMAGE] += w * m * 2.6;
            scores[BEAM_R1_BURST] += w * m * 2.3 * early_mult;
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 1.8;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.6;
        }
        AbilityEffect::IsolyticDefenseBonus(v) => {
            let m = soft_mag(v, 0.15);
            scores[BEAM_SURVIVABILITY] += w * m * 2.0;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.5;
        }
        AbilityEffect::ApexShredBonus(v) => {
            let m = soft_mag(v, 0.25);
            scores[BEAM_DAMAGE] += w * m * 2.3;
            scores[BEAM_R1_BURST] += w * m * 2.0 * early_mult;
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 1.4;
        }
        AbilityEffect::ApexBarrierBonus(v) => {
            let m = soft_mag(v, 1000.0);
            scores[BEAM_SURVIVABILITY] += w * m * 2.8;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.2;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.5;
        }
        AbilityEffect::ShotsBonus {
            chance, bonus_pct, ..
        } => {
            let m = soft_mag(chance.clamp(0.0, 1.0) * bonus_pct, 0.20);
            scores[BEAM_DAMAGE] += w * m * 2.5;
            scores[BEAM_R1_BURST] += w * m * 2.6 * early_mult;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.5;
        }
        AbilityEffect::FlatShotsBonus(_) | AbilityEffect::TimedFlatShotsBonus { .. } => {
            let shots = match effect {
                AbilityEffect::TimedFlatShotsBonus { chance, shots, .. } => {
                    chance.clamp(0.0, 1.0) * shots
                }
                AbilityEffect::FlatShotsBonus(v) => v,
                _ => 0.0,
            };
            let m = soft_mag(shots, 2.0);
            scores[BEAM_DAMAGE] += w * m * 2.5;
            scores[BEAM_R1_BURST] += w * m * 2.6 * early_mult;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.5;
        }
        AbilityEffect::ProcAttackMultiplier { chance, multiplier } => {
            let bonus = (multiplier - 1.0).max(0.0) * chance.clamp(0.0, 1.0);
            let m = soft_mag(bonus, 0.20);
            scores[BEAM_DAMAGE] += w * m * 2.0;
            scores[BEAM_R1_BURST] += w * m * 1.8 * early_mult;
        }
        AbilityEffect::ProcPierceBonus { chance, bonus } => {
            let m = soft_mag(bonus * chance.clamp(0.0, 1.0), 0.15);
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.2;
            scores[BEAM_DAMAGE] += w * m * 1.1;
        }
        AbilityEffect::AccumulatingAttackMultiplier {
            growth_per_round,
            ceiling,
            ..
        } => {
            let m = soft_mag(growth_per_round * 5.0 + (ceiling - 1.0).max(0.0), 0.50);
            scores[BEAM_DAMAGE] += w * m * 1.8;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.0;
        }
        AbilityEffect::DecayingAttackMultiplier { initial, .. } => {
            let m = soft_mag((initial - 1.0).max(0.0), 0.30);
            scores[BEAM_R1_BURST] += w * m * 2.4;
            scores[BEAM_DAMAGE] += w * m * 1.5;
        }
        AbilityEffect::Morale(chance) | AbilityEffect::TimedMorale { chance, .. } => {
            *provides_state |= STATE_MORALE;
            let c = chance.clamp(0.0, 1.0);
            scores[BEAM_ANTI_DODGE_PIERCE] += w * c * 2.4;
            scores[BEAM_DAMAGE] += w * c * 1.6;
            scores[BEAM_R1_BURST] += w * c * 1.6;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * c * 1.5;
        }
        AbilityEffect::HullBreach { chance, .. } => {
            *provides_state |= STATE_HULL_BREACH;
            let c = chance.clamp(0.0, 1.0);
            scores[BEAM_DAMAGE] += w * c * 2.4;
            scores[BEAM_R1_BURST] += w * c * 1.9;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * c * 1.4;
        }
        AbilityEffect::Burning { chance, .. } => {
            *provides_state |= STATE_BURNING;
            let c = chance.clamp(0.0, 1.0);
            let mult = if polaron_ctx.defender_requires_infusion {
                2.2
            } else {
                1.0
            };
            scores[BEAM_DAMAGE] += w * c * 1.8 * mult;
            scores[BEAM_SUSTAIN_CHAIN] += w * c * 1.7 * mult;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * c * 1.2 * mult;
        }
        AbilityEffect::Assimilated { chance, .. } => {
            *provides_state |= STATE_ASSIMILATED;
            let c = chance.clamp(0.0, 1.0);
            scores[BEAM_SURVIVABILITY] += w * c * 1.5;
            scores[BEAM_DAMAGE] += w * c * 1.2;
        }
        AbilityEffect::MitigationAdditive(v)
        | AbilityEffect::HostileEngagementDefensiveBonus(v) => {
            let m = soft_mag(v, 0.15);
            scores[BEAM_SURVIVABILITY] += w * m * 3.0;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.4;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.6;
        }
        AbilityEffect::BaseMitigationStatsBonus(v)
        | AbilityEffect::CumulativeBaseMitigationStatsBonus(v)
        | AbilityEffect::BaseArmorBonus(v)
        | AbilityEffect::BaseDodgeBonus(v)
        | AbilityEffect::HostileIsolyticDamageReduction(v) => {
            let m = soft_mag(v, 0.25);
            scores[BEAM_SURVIVABILITY] += w * m * 2.4;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.8;
        }
        AbilityEffect::ChanceBaseMitigationStatsBonus { bonus, chance } => {
            let m = soft_mag(bonus * chance.clamp(0.0, 1.0), 0.25);
            scores[BEAM_SURVIVABILITY] += w * m * 2.4;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.8;
        }
        AbilityEffect::BaseMitigationStatsAdd(v) => {
            let m = soft_mag(v, 500.0);
            scores[BEAM_SURVIVABILITY] += w * m * 2.0;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.4;
        }
        AbilityEffect::DodgeBonus(v) => {
            let m = soft_mag(v, 0.25);
            scores[BEAM_SURVIVABILITY] += w * m * 2.1;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.5;
        }
        AbilityEffect::HostileCritDamageReduction { reduction, .. } => {
            let m = soft_mag(reduction, 0.20);
            scores[BEAM_SURVIVABILITY] += w * m * 2.7;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.2;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.4;
        }
        AbilityEffect::HostileCritChanceReduction(v)
        | AbilityEffect::TimedHostileCritChanceReduction { reduction: v, .. } => {
            let m = soft_mag(v, 0.15);
            scores[BEAM_SURVIVABILITY] += w * m * 2.2;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.6;
        }
        AbilityEffect::OpponentWeaponDamageReduction { reduction, .. } => {
            let m = soft_mag(reduction, 0.20);
            scores[BEAM_SURVIVABILITY] += w * m * 3.0;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.5;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.4;
        }
        AbilityEffect::HostileBasePiercingStatsReduction(v)
        | AbilityEffect::HostileBaseArmorPiercingReduction(v)
        | AbilityEffect::HostileCounterStatDebuff { reduction: v, .. } => {
            let m = soft_mag(v, 0.20);
            scores[BEAM_SURVIVABILITY] += w * m * 2.6;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.0;
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 1.2;
        }
        AbilityEffect::HostileBaseDefenseStatsReduction(v)
        | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(v)
        | AbilityEffect::BasePiercingStatsBonus(v)
        | AbilityEffect::BaseArmorPiercingBonus(v)
        | AbilityEffect::BaseShieldPiercingBonus(v)
        | AbilityEffect::BaseAccuracyBonus(v)
        | AbilityEffect::CumulativeBaseAccuracyBonus(v)
        | AbilityEffect::CumulativeHostileBaseDodgeReduction(v)
        | AbilityEffect::OnHitBaseArmorPiercingBonus(v)
        | AbilityEffect::CumulativeBasePiercingStatsBonus(v) => {
            let m = soft_mag(v, 0.35);
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.7;
            scores[BEAM_DAMAGE] += w * m * 1.6;
            scores[BEAM_R1_BURST] += w * m * 1.4 * early_mult;
        }
        AbilityEffect::ChanceHostileBaseDefenseStatsReduction { reduction, chance } => {
            let m = soft_mag(reduction * chance.clamp(0.0, 1.0), 0.35);
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.7;
            scores[BEAM_DAMAGE] += w * m * 1.6;
            scores[BEAM_R1_BURST] += w * m * 1.4 * early_mult;
        }
        AbilityEffect::ChanceAttackerShieldMitigationBonus { bonus, chance, .. } => {
            let m = soft_mag(bonus * chance.clamp(0.0, 1.0), 0.15);
            scores[BEAM_SURVIVABILITY] += w * m * 3.0;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.4;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.6;
        }
        AbilityEffect::HostileAllDefensesFlatSub { amount, .. }
        | AbilityEffect::OnHitHostileAllDefensesFlatSub(amount) => {
            let m = soft_mag(amount, 5_000.0);
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.6;
            scores[BEAM_DAMAGE] += w * m * 1.6;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.3;
        }
        AbilityEffect::PierceBonus(v) | AbilityEffect::AccuracyBonus(v) => {
            let m = soft_mag(v, 0.20);
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.8;
            scores[BEAM_DAMAGE] += w * m * 1.5;
            scores[BEAM_R1_BURST] += w * m * 1.5 * early_mult;
        }
        AbilityEffect::BaseArmorPiercingAdd(v) => {
            let m = soft_mag(v, 500.0);
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.2;
            scores[BEAM_DAMAGE] += w * m * 1.2;
        }
        AbilityEffect::ShieldMitigationBypassFraction(v) => {
            let m = soft_mag(v, 0.25);
            scores[BEAM_R1_BURST] += w * m * 2.6 * early_mult;
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.2;
            scores[BEAM_DAMAGE] += w * m * 1.7;
        }
        AbilityEffect::ChanceShieldRegenMaxFraction { chance, fraction } => {
            let m = soft_mag(chance.clamp(0.0, 1.0) * fraction, 0.10);
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 3.0;
            scores[BEAM_SURVIVABILITY] += w * m * 2.4;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.3;
        }
        AbilityEffect::ShieldRegenMaxFraction(f)
        | AbilityEffect::HullRegenMaxFraction(f)
        | AbilityEffect::HullRegenPrevRoundFraction(f)
        | AbilityEffect::ShieldRegenPrevRoundFraction(f)
        | AbilityEffect::OnKillHullRegen(f) => {
            let m = soft_mag(f, 0.10);
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 3.0;
            scores[BEAM_SURVIVABILITY] += w * m * 2.4;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.3;
        }
        AbilityEffect::ShieldRegen(v) | AbilityEffect::HullRegen(v) => {
            let m = soft_mag(v, 10_000.0);
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.8;
            scores[BEAM_SURVIVABILITY] += w * m * 1.5;
        }
        AbilityEffect::HullHpMultiplier(v) | AbilityEffect::ShieldHpMultiplier(v) => {
            let m = soft_mag(v, 0.25);
            scores[BEAM_SURVIVABILITY] += w * m * 2.2;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.0;
        }
        AbilityEffect::IncomingShotDeflection(shots) => {
            let m = (shots as f64).min(4.0);
            scores[BEAM_SURVIVABILITY] += w * m * 2.6;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.0;
        }
        AbilityEffect::DefenderFireDelay {
            chance,
            delay_rounds,
            ..
        } => {
            let m = chance.clamp(0.0, 1.0) * (delay_rounds.max(1) as f64).min(3.0);
            scores[BEAM_SURVIVABILITY] += w * m * 2.4;
            scores[BEAM_R1_BURST] += w * m * 1.8;
        }
        AbilityEffect::BridgeAbilityEffectivenessBonus(v) => {
            if v.is_finite() && v > 0.0 {
                *bridge_boost += v * w;
                let m = soft_mag(v, 0.35);
                for s in scores.iter_mut() {
                    *s += w * m * 2.5;
                }
            }
        }
        AbilityEffect::CaptainManeuverMultiplier(v) => {
            let bonus = (v - 1.0).max(0.0);
            if bonus.is_finite() && bonus > 0.0 {
                *captain_boost += bonus * w;
                let m = soft_mag(bonus, 0.35);
                for s in scores.iter_mut() {
                    *s += w * m * 1.8;
                }
            }
        }
        AbilityEffect::DamageTakenCritStack {
            amount,
            reduce_opponent,
            ..
        } => {
            let m = soft_mag(amount, 0.20);
            if reduce_opponent {
                scores[BEAM_SURVIVABILITY] += w * m * 2.2;
                scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.8;
            } else {
                scores[BEAM_DAMAGE] += w * m * 2.0;
                scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.5;
            }
        }
        AbilityEffect::ReactiveDamageTaken {
            kind,
            chance,
            duration_rounds,
            ..
        } => {
            let p = chance.clamp(0.0, 1.0);
            let dur_boost = if duration_rounds == 0 { 1.4 } else { 1.0 };
            match kind {
                crate::combat::ReactiveDamageTakenKind::CritChanceBonus(v) => {
                    let m = soft_mag(v * p * dur_boost, 0.10);
                    scores[BEAM_DAMAGE] += w * m * 2.1;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.6;
                }
                crate::combat::ReactiveDamageTakenKind::BaseCritDamageBonus(v) => {
                    let m = soft_mag(v * p * dur_boost, 0.20);
                    scores[BEAM_DAMAGE] += w * m * 1.9;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.4;
                }
                crate::combat::ReactiveDamageTakenKind::BaseWeaponDamageBonus(v) => {
                    let m = soft_mag(v * p * dur_boost, 0.20);
                    scores[BEAM_DAMAGE] += w * m * 2.0;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.5;
                }
                crate::combat::ReactiveDamageTakenKind::AttackerShieldMitigationBonus(v) => {
                    let m = soft_mag(v * p, 0.10);
                    scores[BEAM_SURVIVABILITY] += w * m * 2.2;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.0;
                }
                crate::combat::ReactiveDamageTakenKind::OpponentWeaponDamageReduction(v) => {
                    let m = soft_mag(v * p, 0.20);
                    scores[BEAM_SURVIVABILITY] += w * m * 2.3;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.0;
                }
                crate::combat::ReactiveDamageTakenKind::HostileCritChanceReduction(v) => {
                    let m = soft_mag(v * p * dur_boost, 0.15);
                    scores[BEAM_SURVIVABILITY] += w * m * 1.9;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.5;
                }
                crate::combat::ReactiveDamageTakenKind::ApexBarrierFlatBonus(v) => {
                    let m = soft_mag(v * p * dur_boost, 2_500.0);
                    scores[BEAM_SURVIVABILITY] += w * m * 2.3;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.0;
                }
                crate::combat::ReactiveDamageTakenKind::ApexBarrierMultiplierBonus(v) => {
                    let m = soft_mag(v * p, 0.50);
                    scores[BEAM_SURVIVABILITY] += w * m * 2.1;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.8;
                }
                crate::combat::ReactiveDamageTakenKind::DrainOpponentShieldFlat(v) => {
                    let m = soft_mag(v * p, 50_000.0);
                    scores[BEAM_DAMAGE] += w * m * 1.5;
                    scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 1.6;
                }
                crate::combat::ReactiveDamageTakenKind::ApplyDefenderBurning => {
                    *provides_state |= STATE_BURNING;
                    let m = soft_mag(p, 0.35);
                    let mult = if polaron_ctx.defender_requires_infusion {
                        2.2
                    } else {
                        1.0
                    };
                    scores[BEAM_DAMAGE] += w * m * 1.4 * mult;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.3 * mult;
                    if polaron_ctx.defender_requires_infusion {
                        scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.2 * mult;
                    }
                }
                crate::combat::ReactiveDamageTakenKind::ApplyDefenderHullBreach => {
                    *provides_state |= STATE_HULL_BREACH;
                    let m = soft_mag(p, 0.35);
                    scores[BEAM_DAMAGE] += w * m * 1.6;
                    scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.2;
                }
                crate::combat::ReactiveDamageTakenKind::ApplyAttackerMorale => {
                    *provides_state |= STATE_MORALE;
                    let m = soft_mag(p, 0.35);
                    scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 1.5;
                    scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.2;
                }
                crate::combat::ReactiveDamageTakenKind::PreAllAllDefensesAdd(v) => {
                    let m = soft_mag(v * p, 5_000.0);
                    scores[BEAM_SURVIVABILITY] += w * m * 2.5;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.0;
                }
                crate::combat::ReactiveDamageTakenKind::PreAllAllPiercingAdd(v) => {
                    let m = soft_mag(v * p, 5_000.0);
                    scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.5;
                    scores[BEAM_DAMAGE] += w * m * 1.6;
                }
                crate::combat::ReactiveDamageTakenKind::BridgeOfficerDefenseFlat(v) => {
                    let m = soft_mag(v * p, 500.0);
                    scores[BEAM_SURVIVABILITY] += w * m * 1.6;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.4;
                }
                crate::combat::ReactiveDamageTakenKind::BaseDodgeBonus(v) => {
                    let m = soft_mag(v * p, 0.25);
                    scores[BEAM_SURVIVABILITY] += w * m * 2.4;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.8;
                }
            }
        }
        AbilityEffect::ReactiveDefenseDelta { coefficient, .. } => {
            let m = soft_mag(coefficient, 1.0);
            scores[BEAM_SURVIVABILITY] += w * m * 0.5;
            scores[BEAM_DAMAGE] += w * m * 0.5;
        }
        AbilityEffect::CrewStatScaledDeferred {
            target,
            coefficient,
            chance,
            ..
        } => {
            use crate::combat::CrewStatScaledTarget;
            let p = chance.clamp(0.0, 1.0);
            let m = soft_mag(coefficient * p, 2.0);
            match target {
                CrewStatScaledTarget::AllDefensesPreAll
                | CrewStatScaledTarget::BaseArmorPreAll
                | CrewStatScaledTarget::BaseShieldDeflectionPreAll
                | CrewStatScaledTarget::BaseDodgePreAll => {
                    scores[BEAM_SURVIVABILITY] += w * m * 2.6;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.1;
                    scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.2;
                }
                CrewStatScaledTarget::AllPiercingPreAll
                | CrewStatScaledTarget::BaseArmorPiercingPreAll
                | CrewStatScaledTarget::BaseShieldPiercingPreAll
                | CrewStatScaledTarget::BaseAccuracyPreAll => {
                    scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.6;
                    scores[BEAM_DAMAGE] += w * m * 1.6;
                    scores[BEAM_R1_BURST] += w * m * 1.4 * early_mult;
                }
                CrewStatScaledTarget::ShieldRepairFlat => {
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.4;
                    scores[BEAM_SURVIVABILITY] += w * m * 2.1;
                    scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.2;
                }
                CrewStatScaledTarget::WeaponDamageFlatPreCrit => {
                    scores[BEAM_DAMAGE] += w * m * 2.4;
                    scores[BEAM_R1_BURST] += w * m * 2.0 * early_mult;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.5;
                }
                CrewStatScaledTarget::DefenderShieldDrainFlat => {
                    scores[BEAM_DAMAGE] += w * m * 1.8;
                    scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 1.8;
                    scores[BEAM_R1_BURST] += w * m * 1.4 * early_mult;
                }
                CrewStatScaledTarget::DefenderAllDefensesFlatSub => {
                    scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.6;
                    scores[BEAM_DAMAGE] += w * m * 1.7;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.4;
                }
                CrewStatScaledTarget::BridgeOfficerDefense => {
                    scores[BEAM_SURVIVABILITY] += w * m * 1.6;
                    scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.4;
                }
            }
        }
        AbilityEffect::PreAllDefenseAdd {
            armor,
            shield_deflection,
            dodge,
            ..
        } => {
            let m = soft_mag(armor.max(shield_deflection).max(dodge), 5_000.0);
            scores[BEAM_SURVIVABILITY] += w * m * 2.6;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.0;
        }
        AbilityEffect::PreAllPiercingAdd {
            armor_piercing,
            shield_piercing,
            accuracy,
            ..
        }
        | AbilityEffect::OnHitPreAllPiercingAdd {
            armor_piercing,
            shield_piercing,
            accuracy,
        } => {
            let m = soft_mag(armor_piercing.max(shield_piercing).max(accuracy), 5_000.0);
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 2.6;
            scores[BEAM_DAMAGE] += w * m * 1.6;
        }
        AbilityEffect::FlatWeaponDamagePreCrit { amount, chance, .. } => {
            let m = soft_mag(amount * chance.clamp(0.0, 1.0), 50_000.0);
            scores[BEAM_DAMAGE] += w * m * 2.4;
            scores[BEAM_R1_BURST] += w * m * 2.0 * early_mult;
        }
        AbilityEffect::DefenderShieldDrainPerRound { fraction, .. } => {
            let m = soft_mag(fraction, 0.15);
            scores[BEAM_DAMAGE] += w * m * 1.6;
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 1.8;
        }
        AbilityEffect::DefenderShieldDrainFlat(v)
        | AbilityEffect::OnHitDefenderShieldDrainFlat(v) => {
            let m = soft_mag(v, 50_000.0);
            scores[BEAM_DAMAGE] += w * m * 1.6;
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 1.8;
        }
        AbilityEffect::DefenderHullMaxDrainPerRound(v) => {
            let m = soft_mag(v, 0.08);
            scores[BEAM_DAMAGE] += w * m * 3.0;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.4;
        }
        AbilityEffect::AttackerShieldMitigationBonus(v) => {
            let m = soft_mag(v, 0.10);
            scores[BEAM_SURVIVABILITY] += w * m * 2.0;
            scores[BEAM_SUSTAIN_CHAIN] += w * m * 1.8;
        }
        AbilityEffect::InfusionCapacitors(v) => {
            let m = soft_mag(v, 1_500.0);
            let mult = if polaron_ctx.defender_requires_infusion {
                2.5
            } else {
                1.0
            };
            scores[BEAM_DAMAGE] += w * m * 2.4 * mult;
            scores[BEAM_R1_BURST] += w * m * 2.3 * early_mult * mult;
            scores[BEAM_ANTI_DODGE_PIERCE] += w * m * 1.6 * mult;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.8 * mult;
        }
        AbilityEffect::InfusionCapacitorSpike(v) => {
            let m = soft_mag(v, 0.50);
            let mult = if polaron_ctx.defender_requires_infusion {
                2.2
            } else {
                1.0
            };
            scores[BEAM_DAMAGE] += w * m * 2.1 * mult;
            scores[BEAM_R1_BURST] += w * m * 2.0 * early_mult * mult;
            scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.5 * mult;
        }
        AbilityEffect::PolaronMitigation(v) => {
            if polaron_ctx.defender_has_polaron_weapons {
                let m = soft_mag(v, 2_500.0);
                scores[BEAM_SURVIVABILITY] += w * m * 3.2;
                scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.8;
                scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.6;
            } else {
                scores[BEAM_CAPTAIN_DIVERSITY] += w * 0.25;
            }
        }
        AbilityEffect::PolaronMitigationMultiplier(v) => {
            if polaron_ctx.defender_has_polaron_weapons {
                let m = soft_mag(v, 0.30);
                scores[BEAM_SURVIVABILITY] += w * m * 2.8;
                scores[BEAM_SUSTAIN_CHAIN] += w * m * 2.4;
                scores[BEAM_CAPTAIN_DIVERSITY] += w * m * 1.4;
            } else {
                scores[BEAM_CAPTAIN_DIVERSITY] += w * 0.25;
            }
        }
        _ => {
            // Any other statically-passing combat ability gets a modest positive baseline.
            scores[BEAM_CAPTAIN_DIVERSITY] += w * 0.25;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_role_profile(
    name: &str,
    seat_role: CrewSeat,
    lcars_by_norm: &HashMap<String, &LcarsOfficer>,
    shared: &SharedScenarioData,
    static_ctx: &CombatContext,
    polaron_ctx: BeamPolaronContext,
    group_lookup: &HashMap<String, String>,
    curated_bd_rank: &HashMap<String, u32>,
) -> RoleProfile {
    let norm = normalize_officer_name(name);
    let group_slug = resolve_captain_group(name, group_lookup);
    let mut scores = [0.0_f64; NUM_BEAMS];
    let mut state_gated_scores = [0.0_f64; NUM_BEAMS];
    let mut provides_state = 0u8;
    let mut needs_state = 0u8;
    let mut bridge_boost = 0.0_f64;
    let mut captain_boost = 0.0_f64;
    let mut synergy = None;
    let mut officer_power = 0.0_f64;

    if let Some(officer) = lcars_by_norm.get(&norm) {
        synergy = officer.native_synergy.as_ref().map(|ns| ns.identity);
        let level = officer.resolve_level(None, None).unwrap_or(1);
        officer_power = officer
            .stats_at_level(level)
            .map(|s| s.attack + s.defense + s.health)
            .unwrap_or(0.0);

        let mut abilities_to_eval: Vec<(&crate::lcars::LcarsAbility, CrewSeat, AbilityClass)> =
            Vec::new();
        match seat_role {
            CrewSeat::Captain => {
                if let Some(ref cap) = officer.captain_ability {
                    abilities_to_eval.push((cap, CrewSeat::Captain, AbilityClass::CaptainManeuver));
                }
                if let Some(ref br) = officer.bridge_ability {
                    abilities_to_eval.push((br, CrewSeat::Bridge, AbilityClass::BridgeAbility));
                }
            }
            CrewSeat::Bridge => {
                if let Some(ref br) = officer.bridge_ability {
                    abilities_to_eval.push((br, CrewSeat::Bridge, AbilityClass::BridgeAbility));
                }
            }
            CrewSeat::BelowDeck => {
                if let Some(ref bd) = officer.below_decks_ability {
                    abilities_to_eval.push((bd, CrewSeat::BelowDeck, AbilityClass::BelowDeck));
                }
            }
            CrewSeat::Ship => {}
        }

        for (ability, seat, class) in abilities_to_eval {
            let compiled = resolve_officer_ability(
                officer,
                ability,
                seat,
                class,
                &shared.resolve_options,
                NO_EXPLICIT_CONTRIBUTION_BATCH,
            );
            for seat_ctx in compiled {
                let mut is_state_gated = false;
                let cond_weight = match seat_ctx.ability.condition.as_ref() {
                    None => 1.0,
                    Some(cond) => match fold_static_condition(cond, static_ctx) {
                        FoldedCondition::AlwaysTrue => 1.05,
                        FoldedCondition::AlwaysFalse => 0.0,
                        FoldedCondition::Dynamic(dyn_cond) => {
                            let needed = collect_needed_states(&dyn_cond);
                            needs_state |= needed;
                            if needed != 0 {
                                is_state_gated = true;
                                0.80
                            } else {
                                0.65
                            }
                        }
                    },
                };
                if cond_weight <= 0.0 {
                    continue;
                }
                let target_scores = if is_state_gated {
                    &mut state_gated_scores
                } else {
                    &mut scores
                };
                score_single_effect(
                    seat_ctx.ability.effect,
                    seat_ctx.ability.timing,
                    cond_weight,
                    polaron_ctx,
                    target_scores,
                    &mut provides_state,
                    &mut bridge_boost,
                    &mut captain_boost,
                );
            }
        }
    }

    // Small power tiebreaker so officers with unmodeled or equal abilities rank by real stats.
    let power_tie = (officer_power / 50_000.0).min(0.40);
    for s in &mut scores {
        *s += power_tie;
    }

    let curated_bd_bonus = curated_bd_rank
        .get(&norm)
        .map(|&rank| 2.5 - (rank as f64 * 0.06).min(1.8))
        .unwrap_or(0.0);
    if seat_role == CrewSeat::BelowDeck {
        for s in &mut scores {
            *s += curated_bd_bonus;
        }
    }

    RoleProfile {
        name: name.to_string(),
        norm,
        group_slug,
        synergy,
        loot: Default::default(),
        scores,
        state_gated_scores,
        bridge_effectiveness_boost: bridge_boost,
        captain_maneuver_boost: captain_boost,
        provides_state,
        needs_state,
        curated_bd_bonus,
        officer_power,
    }
}

/// Scenario-ranked officer lists per seat produced by the LCARS static-folded scorer.
/// Portfolio's climbing rounds and deep polish take their officer swaps from it, so they try
/// high-value officers first without recompiling LCARS profiles.
#[derive(Debug, Clone, Default)]
pub(crate) struct RankedOfficerSeats {
    pub captains: Vec<String>,
    pub bridge: Vec<String>,
    pub below_decks: Vec<String>,
    /// Native synergy bridge partners keyed by normalized captain name, ordered distinct-class first.
    pub captain_synergy_partners: HashMap<String, Vec<String>>,
}

/// Portfolio interleaves all six beams. Other search strategies can reserve
/// one beam's share of their existing budget for loot proposals alone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BeamMode {
    Combat,
    Loot,
    LootSeeds,
}

impl BeamMode {
    pub(super) fn portfolio(loot: bool) -> Self {
        if loot {
            Self::Loot
        } else {
            Self::Combat
        }
    }
}

pub(super) fn loot_seed_count(budget: usize) -> usize {
    budget.div_ceil(NUM_BEAMS)
}

/// Propose legal, constraint-compliant, tactically diverse crews using slot-by-slot beam search
/// over the full legal officer pools, also returning scenario-ranked per-seat officer lists.
pub(super) fn propose_diversity_beam_crews_with_seats(
    registry: &DataRegistry,
    shared: &SharedScenarioData,
    mode: BeamMode,
    params: &BeamSearchParams<'_>,
) -> (Vec<CrewCandidate>, RankedOfficerSeats) {
    if params.target_count == 0 {
        return (Vec::new(), RankedOfficerSeats::default());
    }
    let mut tags = shared.engagement_enemy_types.0.clone();
    if !tags.contains(&params.enemy_type) {
        tags.push(params.enemy_type);
    }
    let Some(pools) = crate::optimizer::crew_generator::build_officer_pools_from_registry_for_tags(
        registry,
        params.below_decks_pool_mode,
        Some(tags.as_slice()),
        params.profile_id,
        params.below_decks_slots,
        params.constraints,
    ) else {
        return (Vec::new(), RankedOfficerSeats::default());
    };
    let pools = crate::optimizer::crew_generator::filter_officer_pools_for_scenario(
        registry,
        shared,
        pools,
        params.below_decks_pool_mode,
        params.below_decks_slots,
        mode != BeamMode::Combat,
        params.constraints,
    );
    propose_diversity_beam_crews_from_pools_with_seats(registry, shared, &pools, mode, params)
}

pub(super) fn propose_diversity_beam_crews_from_pools_with_seats(
    registry: &DataRegistry,
    shared: &SharedScenarioData,
    pools: &OfficerPools,
    mode: BeamMode,
    params: &BeamSearchParams<'_>,
) -> (Vec<CrewCandidate>, RankedOfficerSeats) {
    if params.target_count == 0 || pools.captains.is_empty() {
        return (Vec::new(), RankedOfficerSeats::default());
    }
    if pools.bridge.len() < BRIDGE_SLOTS && pools.captains.len() + pools.bridge.len() < 3 {
        return (Vec::new(), RankedOfficerSeats::default());
    }

    let profiles = seat_profiles(registry, shared, pools, mode != BeamMode::Combat);
    let (captain_profiles, bridge_profiles, below_profiles) =
        (&profiles.captains, &profiles.bridge, &profiles.below_decks);

    if captain_profiles.is_empty() || bridge_profiles.len() < BRIDGE_SLOTS {
        return (Vec::new(), RankedOfficerSeats::default());
    }

    let bridge_by_synergy_group = bridge_by_synergy_group(bridge_profiles);

    // Must-include officers from constraints (if any) so beam search actively seats them.
    let must_include_norms: HashSet<String> = params
        .constraints
        .map(|c| {
            c.must_include
                .iter()
                .map(|s| normalize_officer_name(s))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();

    let per_beam_target = if mode == BeamMode::LootSeeds {
        params.target_count
    } else {
        params.target_count / NUM_BEAMS
    }
    .max(8);
    let cap_width = (per_beam_target / 2)
        .clamp(10, 32)
        .min(captain_profiles.len());
    let bridge_core_width = per_beam_target.clamp(12, 96);
    let max_cores_per_captain = (bridge_core_width / 4).clamp(2, 6);

    // Pre-sort bridge and below-decks officer indices once per beam objective.
    let bridge_order_by_beam: [Vec<usize>; NUM_BEAMS] = std::array::from_fn(|beam| {
        let mut idxs: Vec<usize> = (0..bridge_profiles.len()).collect();
        idxs.sort_by(|&a, &b| {
            bridge_profiles[b]
                .reward(beam)
                .total_cmp(&bridge_profiles[a].reward(beam))
                .then_with(|| {
                    bridge_profiles[b]
                        .standalone_score(beam)
                        .total_cmp(&bridge_profiles[a].standalone_score(beam))
                })
                .then_with(|| {
                    bridge_profiles[b]
                        .officer_power
                        .total_cmp(&bridge_profiles[a].officer_power)
                })
                .then_with(|| bridge_profiles[a].name.cmp(&bridge_profiles[b].name))
        });
        idxs
    });

    let below_order_by_beam: [Vec<usize>; NUM_BEAMS] = std::array::from_fn(|beam| {
        let mut idxs: Vec<usize> = (0..below_profiles.len()).collect();
        idxs.sort_by(|&a, &b| {
            below_profiles[b]
                .reward(beam)
                .total_cmp(&below_profiles[a].reward(beam))
                .then_with(|| {
                    below_profiles[b]
                        .standalone_score(beam)
                        .total_cmp(&below_profiles[a].standalone_score(beam))
                })
                .then_with(|| {
                    below_profiles[b]
                        .curated_bd_bonus
                        .total_cmp(&below_profiles[a].curated_bd_bonus)
                })
                .then_with(|| {
                    below_profiles[b]
                        .officer_power
                        .total_cmp(&below_profiles[a].officer_power)
                })
                .then_with(|| below_profiles[a].name.cmp(&below_profiles[b].name))
        });
        idxs
    });

    // Global bridge staples (top 6 damage + top 6 survivability) so cross-role synergies always pair.
    let mut universal_bridge_staples: Vec<usize> = Vec::new();
    for &idx in bridge_order_by_beam[BEAM_DAMAGE]
        .iter()
        .take(6)
        .chain(bridge_order_by_beam[BEAM_SURVIVABILITY].iter().take(6))
        .chain(bridge_order_by_beam[BEAM_ANTI_DODGE_PIERCE].iter().take(4))
    {
        if !universal_bridge_staples.contains(&idx) {
            universal_bridge_staples.push(idx);
        }
    }

    let mut beam_outputs: [Vec<CrewCandidate>; NUM_BEAMS] = Default::default();

    for beam in 0..NUM_BEAMS {
        if mode == BeamMode::LootSeeds && beam != BEAM_SUSTAIN_CHAIN {
            continue;
        }
        // Step 1: Select beam captains.
        let mut cap_order: Vec<usize> = (0..captain_profiles.len()).collect();
        cap_order.sort_by(|&a, &b| {
            let sa = if beam == BEAM_CAPTAIN_DIVERSITY {
                captain_profiles[a].standalone_score(BEAM_CAPTAIN_DIVERSITY)
                    + captain_profiles[a].scores[BEAM_CAPTAIN_DIVERSITY]
                    + 0.35 * captain_profiles[a].state_gated_scores[BEAM_CAPTAIN_DIVERSITY]
            } else {
                captain_profiles[a].standalone_score(beam)
            };
            let sb = if beam == BEAM_CAPTAIN_DIVERSITY {
                captain_profiles[b].standalone_score(BEAM_CAPTAIN_DIVERSITY)
                    + captain_profiles[b].scores[BEAM_CAPTAIN_DIVERSITY]
                    + 0.35 * captain_profiles[b].state_gated_scores[BEAM_CAPTAIN_DIVERSITY]
            } else {
                captain_profiles[b].standalone_score(beam)
            };
            captain_profiles[b]
                .reward(beam)
                .total_cmp(&captain_profiles[a].reward(beam))
                .then_with(|| sb.total_cmp(&sa))
                .then_with(|| {
                    captain_profiles[b]
                        .officer_power
                        .total_cmp(&captain_profiles[a].officer_power)
                })
                .then_with(|| captain_profiles[a].name.cmp(&captain_profiles[b].name))
        });

        let selected_captains: Vec<usize> = if beam == BEAM_CAPTAIN_DIVERSITY {
            // Pick at most 1 captain per distinct group first to maximize captain-family coverage.
            let mut chosen = Vec::with_capacity(cap_width);
            let mut seen_groups: HashSet<&str> = HashSet::new();
            for &cidx in &cap_order {
                if chosen.len() >= cap_width {
                    break;
                }
                if seen_groups.insert(captain_profiles[cidx].group_slug.as_str()) {
                    chosen.push(cidx);
                }
            }
            for &cidx in &cap_order {
                if chosen.len() >= cap_width {
                    break;
                }
                if !chosen.contains(&cidx) {
                    chosen.push(cidx);
                }
            }
            chosen
        } else {
            // Allow at most 2 captains per group in specialist beams so one family doesn't crowd out others.
            let mut chosen = Vec::with_capacity(cap_width);
            let mut group_counts: HashMap<&str, usize> = HashMap::new();
            for &cidx in &cap_order {
                if chosen.len() >= cap_width {
                    break;
                }
                let cnt = group_counts
                    .entry(captain_profiles[cidx].group_slug.as_str())
                    .or_insert(0);
                if *cnt < 2 {
                    *cnt += 1;
                    chosen.push(cidx);
                }
            }
            for &cidx in &cap_order {
                if chosen.len() >= cap_width {
                    break;
                }
                if !chosen.contains(&cidx) {
                    chosen.push(cidx);
                }
            }
            chosen
        };

        // Step 2: Expand (captain, bridge1, bridge2) cores.
        // Within a payout tier, give each captain a turn before repeating one.
        let mut scored_cores = Vec::new();
        for &cidx in &selected_captains {
            let cap = &captain_profiles[cidx];
            let mut shortlist: Vec<usize> = Vec::with_capacity(28);
            let push_br = |bidx: usize, list: &mut Vec<usize>| {
                if bridge_profiles[bidx].norm != cap.norm && !list.contains(&bidx) {
                    list.push(bidx);
                }
            };

            // (a) Must-include bridge officers first.
            if !must_include_norms.is_empty() {
                for (bidx, bp) in bridge_profiles.iter().enumerate() {
                    if must_include_norms.contains(&bp.norm) {
                        push_br(bidx, &mut shortlist);
                    }
                }
            }
            // (b) Native synergy partners of this captain, prioritizing distinct officer classes.
            if let Some(syn) = cap.synergy {
                if let Some(partners) = bridge_by_synergy_group.get(&syn.group_id) {
                    let mut sorted_partners: Vec<usize> = partners
                        .iter()
                        .copied()
                        .filter(|&pidx| bridge_profiles[pidx].norm != cap.norm)
                        .collect();
                    sorted_partners.sort_by(|&a, &b| {
                        bridge_profiles[b]
                            .reward(beam)
                            .total_cmp(&bridge_profiles[a].reward(beam))
                            .then_with(|| {
                                bridge_profiles[b]
                                    .standalone_score(beam)
                                    .total_cmp(&bridge_profiles[a].standalone_score(beam))
                            })
                            .then_with(|| {
                                bridge_profiles[b]
                                    .officer_power
                                    .total_cmp(&bridge_profiles[a].officer_power)
                            })
                            .then_with(|| bridge_profiles[a].name.cmp(&bridge_profiles[b].name))
                    });
                    let mut picked: Vec<usize> = Vec::with_capacity(6);
                    let mut seen_classes: HashSet<u32> = HashSet::new();
                    for &pidx in &sorted_partners {
                        if picked.len() >= 6 {
                            break;
                        }
                        if let Some(psyn) = bridge_profiles[pidx].synergy {
                            if psyn.officer_class != syn.officer_class
                                && seen_classes.insert(psyn.officer_class)
                            {
                                picked.push(pidx);
                            }
                        }
                    }
                    if picked.len() < 6 {
                        for &pidx in &sorted_partners {
                            if let Some(psyn) = bridge_profiles[pidx].synergy {
                                if psyn.officer_class == syn.officer_class
                                    && seen_classes.insert(psyn.officer_class)
                                {
                                    picked.push(pidx);
                                    break;
                                }
                            }
                        }
                    }
                    for &pidx in &sorted_partners {
                        if picked.len() >= 6 {
                            break;
                        }
                        if !picked.contains(&pidx) {
                            picked.push(pidx);
                        }
                    }
                    for pidx in picked {
                        push_br(pidx, &mut shortlist);
                    }
                }
            }
            // (c) Top bridge specialists for this beam.
            for &bidx in bridge_order_by_beam[beam].iter().take(12) {
                push_br(bidx, &mut shortlist);
            }
            // (d) Universal staples (cross-pollination of damage + survivability + pierce).
            for &bidx in &universal_bridge_staples {
                push_br(bidx, &mut shortlist);
            }
            // (e) State enablers/payoffs matching this captain's state bits.
            if cap.needs_state != 0 || cap.provides_state != 0 {
                let mut added_state = 0usize;
                for &bidx in &bridge_order_by_beam[beam] {
                    if added_state >= 4 {
                        break;
                    }
                    let bp = &bridge_profiles[bidx];
                    if (bp.provides_state & cap.needs_state) != 0
                        || (bp.needs_state & cap.provides_state) != 0
                    {
                        let before = shortlist.len();
                        push_br(bidx, &mut shortlist);
                        if shortlist.len() > before {
                            added_state += 1;
                        }
                    }
                }
            }

            shortlist.truncate(22);
            if shortlist.len() < BRIDGE_SLOTS {
                continue;
            }

            let bridge_mult = 1.0 + cap.bridge_effectiveness_boost.clamp(0.0, 2.0);

            let mut per_cap_pairs = Vec::new();
            for i in 0..shortlist.len() {
                let b1_idx = shortlist[i];
                let b1 = &bridge_profiles[b1_idx];
                for &b2_idx in &shortlist[(i + 1)..] {
                    let b2 = &bridge_profiles[b2_idx];
                    if b1.norm == b2.norm {
                        continue;
                    }
                    let provided = cap.provides_state | b1.provides_state | b2.provides_state;
                    let needed = cap.needs_state | b1.needs_state | b2.needs_state;
                    let cap_base = cap.effective_score(beam, provided);
                    let idx = cap.synergy.map_or([0, 0], |cap_syn| {
                        captain_synergy_indices(cap_syn, [b1.synergy, b2.synergy])
                    });
                    let syn_bonus = (idx[0] + idx[1]) as f64 / 4.0;
                    let cap_amp = 1.0
                        + 0.85 * syn_bonus
                        + (b1.captain_maneuver_boost + b2.captain_maneuver_boost).clamp(0.0, 1.5)
                            * 0.35;
                    let syn_floor = if cap_base > 0.05 {
                        0.45 * syn_bonus
                    } else {
                        0.0
                    };
                    let b1_s = b1.effective_score(beam, provided);
                    let b2_s = b2.effective_score(beam, provided);

                    // State enabler <-> payoff combo bonus across the 3-officer bridge.
                    let state_matches = (provided & needed).count_ones() as f64;
                    let state_bonus = state_matches * 1.15;

                    let must_bonus = (usize::from(must_include_norms.contains(&b1.norm))
                        + usize::from(must_include_norms.contains(&b2.norm)))
                        as f64
                        * 4.0;

                    let joint = cap_base * cap_amp
                        + syn_floor
                        + (b1_s + b2_s) * bridge_mult
                        + state_bonus
                        + must_bonus;
                    let reward = if beam == BEAM_SUSTAIN_CHAIN {
                        cap.loot.reward
                            + cap.loot.synergy[idx[0]]
                            + cap.loot.synergy[idx[1]]
                            + b1.loot.reward
                            + b2.loot.reward
                    } else {
                        0.0
                    };
                    per_cap_pairs.push((joint, b1_idx, b2_idx, reward));
                }
            }

            per_cap_pairs.sort_by(|a, b| {
                b.3.total_cmp(&a.3)
                    .then_with(|| b.0.total_cmp(&a.0))
                    .then_with(|| bridge_profiles[a.1].name.cmp(&bridge_profiles[b.1].name))
                    .then_with(|| bridge_profiles[a.2].name.cmp(&bridge_profiles[b.2].name))
            });
            for (per_cap_rank, (score, b1_idx, b2_idx, reward)) in per_cap_pairs
                .into_iter()
                .take(max_cores_per_captain)
                .enumerate()
            {
                scored_cores.push((per_cap_rank, score, cidx, b1_idx, b2_idx, reward));
            }
        }

        scored_cores.sort_by(|a, b| {
            b.5.total_cmp(&a.5)
                .then_with(|| a.0.cmp(&b.0))
                .then_with(|| b.1.total_cmp(&a.1))
                .then_with(|| captain_profiles[a.2].name.cmp(&captain_profiles[b.2].name))
                .then_with(|| bridge_profiles[a.3].name.cmp(&bridge_profiles[b.3].name))
                .then_with(|| bridge_profiles[a.4].name.cmp(&bridge_profiles[b.4].name))
        });
        scored_cores.truncate(bridge_core_width);

        // Step 3: Fill below-decks slots for each bridge core (primary + optional shifted variant).
        let bd_order = &below_order_by_beam[beam];
        let mut beam_crews: Vec<CrewCandidate> = Vec::with_capacity(scored_cores.len() * 2);
        for (core_rank, &(_, _, cidx, b1_idx, b2_idx, _)) in scored_cores.iter().enumerate() {
            let cap_name = &captain_profiles[cidx].name;
            let b1_name = &bridge_profiles[b1_idx].name;
            let b2_name = &bridge_profiles[b2_idx].name;
            let cap_norm = &captain_profiles[cidx].norm;
            let b1_norm = &bridge_profiles[b1_idx].norm;
            let b2_norm = &bridge_profiles[b2_idx].norm;

            // Variant 0: best below-decks fill for this beam (honoring must_include first).
            // Variant 1 (for top half of cores): offset by 1–2 slots so racing explores alternative BD combos.
            let num_variants = if params.below_decks_slots > 0 && core_rank < bridge_core_width / 2
            {
                2
            } else {
                1
            };

            for variant in 0..num_variants {
                let mut used: HashSet<&str> = HashSet::with_capacity(3 + params.below_decks_slots);
                used.insert(cap_norm.as_str());
                used.insert(b1_norm.as_str());
                used.insert(b2_norm.as_str());

                let mut bd: Vec<String> = Vec::with_capacity(params.below_decks_slots);
                if !must_include_norms.is_empty() {
                    for &didx in bd_order {
                        if bd.len() >= params.below_decks_slots {
                            break;
                        }
                        let dp = &below_profiles[didx];
                        if must_include_norms.contains(&dp.norm) && used.insert(dp.norm.as_str()) {
                            bd.push(dp.name.clone());
                        }
                    }
                }
                let skip = if variant == 0 {
                    0
                } else {
                    ((core_rank % 3) + 1)
                        .min(bd_order.len().saturating_sub(params.below_decks_slots))
                };
                for &didx in bd_order.iter().skip(skip).chain(bd_order.iter().take(skip)) {
                    if bd.len() >= params.below_decks_slots {
                        break;
                    }
                    let dp = &below_profiles[didx];
                    if used.insert(dp.norm.as_str()) {
                        bd.push(dp.name.clone());
                    }
                }
                if bd.len() == params.below_decks_slots {
                    beam_crews.push(CrewCandidate {
                        captain: cap_name.clone(),
                        bridge: vec![b1_name.clone(), b2_name.clone()],
                        below_decks: bd,
                    });
                }
            }
        }

        // Enforce explicit constraints per beam before interleaving.
        beam_outputs[beam] = match params.constraints {
            Some(c) if !c.is_empty() => filter_candidates(beam_crews, c),
            _ => beam_crews,
        };
    }

    // Round-robin interleave across the 6 beams + deduplicate by canonical stable hash.
    let mut out: Vec<CrewCandidate> = Vec::with_capacity(params.target_count);
    let mut seen: HashSet<u64> = HashSet::with_capacity(params.target_count * 2);
    let mut cursors = [0usize; NUM_BEAMS];

    while out.len() < params.target_count {
        let mut progressed = false;
        for beam in 0..NUM_BEAMS {
            if out.len() >= params.target_count {
                break;
            }
            while cursors[beam] < beam_outputs[beam].len() {
                let candidate = beam_outputs[beam][cursors[beam]].clone();
                cursors[beam] += 1;
                if seen.insert(crew_candidate_stable_hash(&candidate)) {
                    out.push(candidate);
                    progressed = true;
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
    }

    if mode == BeamMode::LootSeeds {
        return (out, RankedOfficerSeats::default());
    }
    let ranked_seats = ranked_seats_from_profiles(&profiles, &bridge_by_synergy_group);

    (out, ranked_seats)
}

/// LCARS role profiles for every pooled officer, per seat. Captains are profiled only when they
/// can also sit on the bridge.
struct SeatProfiles {
    captains: Vec<RoleProfile>,
    bridge: Vec<RoleProfile>,
    below_decks: Vec<RoleProfile>,
}

fn seat_profiles(
    registry: &DataRegistry,
    shared: &SharedScenarioData,
    pools: &OfficerPools,
    loot_active: bool,
) -> SeatProfiles {
    let static_ctx = static_context_from_shared(shared);
    let polaron_ctx = polaron_context_from_shared(shared);
    let group_lookup = captain_group_lookup_from_registry(registry);
    let curated_bd_rank: HashMap<String, u32> =
        crate::data::below_decks_priority::curated_below_decks_priority()
            .iter()
            .enumerate()
            .map(|(i, n)| (normalize_officer_name(n), i as u32))
            .collect();

    let mut lcars_by_norm: HashMap<String, &LcarsOfficer> = HashMap::new();
    if let Some(lcars) = registry.lcars_officers() {
        for officer in lcars {
            let key = normalize_officer_name(&officer.name);
            if !key.is_empty() {
                lcars_by_norm.insert(key, officer);
            }
        }
    }

    let bridge_norm_set: HashSet<String> = pools
        .bridge
        .iter()
        .map(|name| normalize_officer_name(name))
        .collect();
    let captain_profiles: Vec<RoleProfile> = pools
        .captains
        .iter()
        .filter(|name| bridge_norm_set.contains(&normalize_officer_name(name)))
        .map(|name| {
            build_role_profile(
                name,
                CrewSeat::Captain,
                &lcars_by_norm,
                shared,
                &static_ctx,
                polaron_ctx,
                &group_lookup,
                &curated_bd_rank,
            )
        })
        .collect();
    let bridge_profiles: Vec<RoleProfile> = pools
        .bridge
        .iter()
        .map(|name| {
            build_role_profile(
                name,
                CrewSeat::Bridge,
                &lcars_by_norm,
                shared,
                &static_ctx,
                polaron_ctx,
                &group_lookup,
                &curated_bd_rank,
            )
        })
        .collect();
    let below_profiles: Vec<RoleProfile> = pools
        .below_decks
        .iter()
        .map(|name| {
            build_role_profile(
                name,
                CrewSeat::BelowDeck,
                &lcars_by_norm,
                shared,
                &static_ctx,
                polaron_ctx,
                &group_lookup,
                &curated_bd_rank,
            )
        })
        .collect();
    let mut profiles = SeatProfiles {
        captains: captain_profiles,
        bridge: bridge_profiles,
        below_decks: below_profiles,
    };
    if loot_active {
        for (seats, slots) in [
            (&mut profiles.captains, &["captain", "officer"][..]),
            (&mut profiles.bridge, &["officer"][..]),
            (&mut profiles.below_decks, &["below_decks"][..]),
        ] {
            for p in seats {
                let key = crate::data::officer::normalize_officer_lookup_key(&p.name);
                if let Some(officer) = shared.officer_index.get(&key) {
                    p.loot = crate::optimizer::loot::officer_seat_loot(officer, slots, shared);
                    let bonus = p.loot.tactical_bonus;
                    p.scores[BEAM_SUSTAIN_CHAIN] += bonus;
                    p.scores[BEAM_SURVIVABILITY] += bonus * 0.65;
                    p.scores[BEAM_CAPTAIN_DIVERSITY] += bonus * 0.85;
                }
            }
        }
    }
    profiles
}

fn bridge_by_synergy_group(bridge_profiles: &[RoleProfile]) -> HashMap<u64, Vec<usize>> {
    // Index bridge officers by native synergy group_id for O(1) synergy partner lookup.
    let mut bridge_by_synergy_group: HashMap<u64, Vec<usize>> = HashMap::new();
    for (idx, bp) in bridge_profiles.iter().enumerate() {
        if let Some(syn) = bp.synergy {
            bridge_by_synergy_group
                .entry(syn.group_id)
                .or_default()
                .push(idx);
        }
    }
    bridge_by_synergy_group
}

/// Scenario-ranked officer lists per seat from the role profiles.
fn ranked_seats_from_profiles(
    profiles: &SeatProfiles,
    bridge_by_synergy_group: &HashMap<u64, Vec<usize>>,
) -> RankedOfficerSeats {
    let (captain_profiles, bridge_profiles, below_profiles) =
        (&profiles.captains, &profiles.bridge, &profiles.below_decks);
    // Build scenario-ranked officer lists per seat (best across all specialist tactical axes).
    let composite_score = |p: &RoleProfile, include_curated: bool| -> f64 {
        let best_axis = (0..5)
            .map(|b| p.standalone_score(b))
            .fold(0.0_f64, f64::max);
        let sum_axes: f64 = (0..5).map(|b| p.standalone_score(b)).sum();
        best_axis
            + 0.15 * sum_axes
            + if include_curated {
                p.curated_bd_bonus
            } else {
                0.0
            }
    };
    let rank_profiles = |profiles: &[RoleProfile], include_curated: bool| -> Vec<String> {
        let mut idxs: Vec<usize> = (0..profiles.len()).collect();
        idxs.sort_by(|&a, &b| {
            composite_score(&profiles[b], include_curated)
                .total_cmp(&composite_score(&profiles[a], include_curated))
                .then_with(|| {
                    profiles[b]
                        .officer_power
                        .total_cmp(&profiles[a].officer_power)
                })
                .then_with(|| profiles[a].name.cmp(&profiles[b].name))
        });
        idxs.into_iter().map(|i| profiles[i].name.clone()).collect()
    };
    let mut captain_synergy_partners: HashMap<String, Vec<String>> = HashMap::new();
    for cap in captain_profiles {
        let Some(cap_syn) = cap.synergy else {
            continue;
        };
        let Some(partners) = bridge_by_synergy_group.get(&cap_syn.group_id) else {
            continue;
        };
        let mut sorted: Vec<usize> = partners
            .iter()
            .copied()
            .filter(|&pidx| bridge_profiles[pidx].norm != cap.norm)
            .collect();
        sorted.sort_by(|&a, &b| {
            composite_score(&bridge_profiles[b], false)
                .total_cmp(&composite_score(&bridge_profiles[a], false))
                .then_with(|| {
                    bridge_profiles[b]
                        .officer_power
                        .total_cmp(&bridge_profiles[a].officer_power)
                })
                .then_with(|| bridge_profiles[a].name.cmp(&bridge_profiles[b].name))
        });
        let mut ordered: Vec<String> = Vec::with_capacity(sorted.len());
        let mut used_idx: HashSet<usize> = HashSet::new();
        let mut seen_classes: HashSet<u32> = HashSet::new();
        for &pidx in &sorted {
            if let Some(psyn) = bridge_profiles[pidx].synergy {
                if psyn.officer_class != cap_syn.officer_class
                    && seen_classes.insert(psyn.officer_class)
                    && used_idx.insert(pidx)
                {
                    ordered.push(bridge_profiles[pidx].name.clone());
                }
            }
        }
        for &pidx in &sorted {
            if let Some(psyn) = bridge_profiles[pidx].synergy {
                if psyn.officer_class == cap_syn.officer_class
                    && seen_classes.insert(psyn.officer_class)
                    && used_idx.insert(pidx)
                {
                    ordered.push(bridge_profiles[pidx].name.clone());
                    break;
                }
            }
        }
        for &pidx in &sorted {
            if used_idx.insert(pidx) {
                ordered.push(bridge_profiles[pidx].name.clone());
            }
        }
        if !ordered.is_empty() {
            captain_synergy_partners.insert(cap.norm.clone(), ordered);
        }
    }
    RankedOfficerSeats {
        captains: rank_profiles(captain_profiles, false),
        bridge: rank_profiles(bridge_profiles, false),
        below_decks: rank_profiles(below_profiles, true),
        captain_synergy_partners,
    }
}

/// Scenario-ranked officer lists per seat, without proposing crews: the same ranking
/// [`propose_diversity_beam_crews_from_pools_with_seats`] returns for these pools. Empty when the
/// pools cannot form a crew (no profiled captain, or fewer bridge officers than bridge seats).
pub(crate) fn rank_officer_seats_from_pools(
    registry: &DataRegistry,
    shared: &SharedScenarioData,
    pools: &OfficerPools,
    loot_active: bool,
) -> RankedOfficerSeats {
    if pools.captains.is_empty() {
        return RankedOfficerSeats::default();
    }
    let profiles = seat_profiles(registry, shared, pools, loot_active);
    if profiles.captains.is_empty() || profiles.bridge.len() < BRIDGE_SLOTS {
        return RankedOfficerSeats::default();
    }
    ranked_seats_from_profiles(&profiles, &bridge_by_synergy_group(&profiles.bridge))
}

/// Compact LCARS tactical summary for one officer in one specific seat role, folded against the
/// scenario's static combat gates. Reused by counterfactual explanations & substitute search.
#[derive(Debug, Clone)]
pub(crate) struct OfficerRoleSummary {
    pub provides_state: u8,
    pub needs_state: u8,
    pub bridge_effectiveness_boost: f64,
    pub captain_maneuver_boost: f64,
    pub synergy: Option<OfficerSynergyIdentity>,
}

/// Human-readable names for trigger-state bitmasks (`STATE_*`).
pub(crate) fn state_bit_labels(mask: u8) -> Vec<&'static str> {
    let mut out = Vec::new();
    if mask & STATE_MORALE != 0 {
        out.push("Morale");
    }
    if mask & STATE_BURNING != 0 {
        out.push("Burning");
    }
    if mask & STATE_HULL_BREACH != 0 {
        out.push("Hull Breach");
    }
    if mask & STATE_ASSIMILATED != 0 {
        out.push("Assimilated");
    }
    out
}

/// Score one officer in a specific seat role using the exact static-folded beam profiler.
pub(crate) fn summarize_officer_role(
    registry: &DataRegistry,
    shared: &SharedScenarioData,
    name: &str,
    seat_role: CrewSeat,
) -> OfficerRoleSummary {
    let static_ctx = static_context_from_shared(shared);
    let polaron_ctx = polaron_context_from_shared(shared);
    let group_lookup = captain_group_lookup_from_registry(registry);
    let curated_bd_rank: HashMap<String, u32> = HashMap::new();
    let mut lcars_by_norm: HashMap<String, &LcarsOfficer> = HashMap::new();
    if let Some(lcars) = registry.lcars_officers() {
        for officer in lcars {
            let key = normalize_officer_name(&officer.name);
            if !key.is_empty() {
                lcars_by_norm.insert(key, officer);
            }
        }
    }
    let p = build_role_profile(
        name,
        seat_role,
        &lcars_by_norm,
        shared,
        &static_ctx,
        polaron_ctx,
        &group_lookup,
        &curated_bd_rank,
    );
    OfficerRoleSummary {
        provides_state: p.provides_state,
        needs_state: p.needs_state,
        bridge_effectiveness_boost: p.bridge_effectiveness_boost,
        captain_maneuver_boost: p.captain_maneuver_boost,
        synergy: p.synergy,
    }
}

/// Rank legal replacement candidates for a single seat, rewarding officers that preserve required
/// trigger states (`desired_states`), match captain synergy (`captain_synergy`), and score strongly
/// on static-folded LCARS abilities for the scenario.
#[allow(clippy::too_many_arguments)]
pub(crate) fn rank_replacement_names_for_seat(
    registry: &DataRegistry,
    shared: &SharedScenarioData,
    pool_names: &[String],
    seat_role: CrewSeat,
    desired_states: u8,
    captain_synergy: Option<OfficerSynergyIdentity>,
    other_bridge_synergies: &[OfficerSynergyIdentity],
    limit: usize,
) -> Vec<String> {
    if pool_names.is_empty() || limit == 0 {
        return Vec::new();
    }
    let static_ctx = static_context_from_shared(shared);
    let polaron_ctx = polaron_context_from_shared(shared);
    let group_lookup = captain_group_lookup_from_registry(registry);
    let curated_bd_rank: HashMap<String, u32> = HashMap::new();
    let mut lcars_by_norm: HashMap<String, &LcarsOfficer> = HashMap::new();
    if let Some(lcars) = registry.lcars_officers() {
        for officer in lcars {
            let key = normalize_officer_name(&officer.name);
            if !key.is_empty() {
                lcars_by_norm.insert(key, officer);
            }
        }
    }

    let mut scored: Vec<(String, f64, f64)> = pool_names
        .iter()
        .map(|name| {
            let p = build_role_profile(
                name,
                seat_role,
                &lcars_by_norm,
                shared,
                &static_ctx,
                polaron_ctx,
                &group_lookup,
                &curated_bd_rank,
            );
            let best_axis = (0..5)
                .map(|b| p.standalone_score(b))
                .fold(0.0_f64, f64::max);
            let sum_axes: f64 = (0..5).map(|b| p.standalone_score(b)).sum();
            let mut rank_score = best_axis + 0.15 * sum_axes;
            // Reward covering combat states consumed by remaining crewmates.
            let matched_states = (p.provides_state & desired_states).count_ones() as f64;
            rank_score += matched_states * 2.2;
            // Reward matching captain synergy for bridge seats or preserving synergy for captain.
            if let Some(cand_syn) = p.synergy {
                match seat_role {
                    CrewSeat::Bridge => {
                        if let Some(cap_syn) = captain_synergy {
                            if cand_syn.group_id == cap_syn.group_id {
                                let same_class_used = other_bridge_synergies.iter().any(|s| {
                                    s.group_id == cap_syn.group_id
                                        && s.officer_class == cand_syn.officer_class
                                });
                                if !same_class_used {
                                    rank_score += 1.8;
                                }
                            }
                        }
                    }
                    CrewSeat::Captain => {
                        let matching_bridge = other_bridge_synergies
                            .iter()
                            .filter(|s| s.group_id == cand_syn.group_id)
                            .count() as f64;
                        rank_score += matching_bridge * 1.4;
                    }
                    _ => {}
                }
            }
            (p.name, rank_score, p.officer_power)
        })
        .collect();

    scored.sort_by(|a, b| {
        b.1.total_cmp(&a.1)
            .then_with(|| b.2.total_cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    scored.into_iter().take(limit).map(|(n, _, _)| n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::profile_index::DEMO_PROFILE_ID;
    use crate::data::support_buffs::SupportBuffScenarioRequest;
    use crate::optimizer::enforce_candidate_optimization_eligibility_with_registry;
    use crate::optimizer::monte_carlo::scenario::{
        build_shared_scenario_data_from_registry, DefenderOpponent,
    };

    #[test]
    fn diversity_beam_produces_legal_diverse_and_deterministic_crews() {
        let registry = DataRegistry::load().expect("registry loads");
        let shared = build_shared_scenario_data_from_registry(
            &registry,
            "uss_saladin",
            "2918121098",
            None,
            None,
            Some(DEMO_PROFILE_ID),
            SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        let params = BeamSearchParams {
            target_count: 96,
            below_decks_slots: 3,
            below_decks_pool_mode: BelowDecksPoolMode::Strict,
            enemy_type: EnemyType::RedMovingSpace,
            profile_id: Some(DEMO_PROFILE_ID),
            constraints: None,
        };
        let c1 =
            propose_diversity_beam_crews_with_seats(&registry, &shared, BeamMode::Combat, &params)
                .0;
        let c2 =
            propose_diversity_beam_crews_with_seats(&registry, &shared, BeamMode::Combat, &params)
                .0;
        assert_eq!(c1.len(), c2.len());
        assert!(
            c1.len() >= 48,
            "expected broad beam output, got {}",
            c1.len()
        );
        for (a, b) in c1.iter().zip(c2.iter()) {
            assert_eq!(crew_candidate_stable_hash(a), crew_candidate_stable_hash(b));
        }

        // Distinct captain diversity across proposed crews.
        let distinct_captains: HashSet<&str> = c1.iter().map(|c| c.captain.as_str()).collect();
        assert!(
            distinct_captains.len() >= 10,
            "expected >= 10 distinct captains, got {}",
            distinct_captains.len()
        );

        // Strict legality & eligibility check.
        let (legal, summary) = enforce_candidate_optimization_eligibility_with_registry(
            &registry,
            Some(DEMO_PROFILE_ID),
            3,
            EnemyType::RedMovingSpace,
            c1.clone(),
        );
        assert_eq!(legal.len(), c1.len(), "legality dropped: {summary:?}");
    }

    #[test]
    fn diversity_beam_respects_captain_and_exclude_constraints() {
        let registry = DataRegistry::load().expect("registry loads");
        let shared = build_shared_scenario_data_from_registry(
            &registry,
            "uss_saladin",
            "2918121098",
            None,
            None,
            Some(DEMO_PROFILE_ID),
            SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        let constraints = CrewSearchConstraints {
            captain_must_be: vec!["Kirk".to_string()],
            exclude: vec!["Spock".to_string()],
            ..CrewSearchConstraints::default()
        };
        let params = BeamSearchParams {
            target_count: 32,
            below_decks_slots: 3,
            below_decks_pool_mode: BelowDecksPoolMode::Strict,
            enemy_type: EnemyType::RedMovingSpace,
            profile_id: Some(DEMO_PROFILE_ID),
            constraints: Some(&constraints),
        };
        let crews =
            propose_diversity_beam_crews_with_seats(&registry, &shared, BeamMode::Combat, &params)
                .0;
        assert!(!crews.is_empty());
        for c in &crews {
            assert_eq!(normalize_officer_name(&c.captain), "kirk");
            assert!(c
                .bridge
                .iter()
                .chain(c.below_decks.iter())
                .all(|o| normalize_officer_name(o) != "spock"));
        }
    }

    #[test]
    fn role_profile_effective_score_discounts_unmet_state_gated_scores() {
        let mut p = RoleProfile {
            loot: Default::default(),
            name: "Gated Officer".to_string(),
            norm: "gated officer".to_string(),
            group_slug: "test".to_string(),
            synergy: None,
            scores: [2.0; NUM_BEAMS],
            state_gated_scores: [4.0; NUM_BEAMS],
            bridge_effectiveness_boost: 0.0,
            captain_maneuver_boost: 0.0,
            provides_state: 0,
            needs_state: STATE_HULL_BREACH,
            curated_bd_bonus: 0.0,
            officer_power: 0.0,
        };
        // Unmet Hull Breach -> 0.15x on state_gated_scores: 2.0 + 0.15 * 4.0 = 2.6
        assert!((p.effective_score(BEAM_DAMAGE, 0) - 2.6).abs() < 1e-9);
        // Satisfied Hull Breach -> 1.0x on state_gated_scores: 2.0 + 4.0 = 6.0
        assert!((p.effective_score(BEAM_DAMAGE, STATE_HULL_BREACH) - 6.0).abs() < 1e-9);
        // Unconditional officer ignores provided_states
        p.needs_state = 0;
        assert!((p.effective_score(BEAM_DAMAGE, 0) - 6.0).abs() < 1e-9);
    }

    #[test]
    fn diversity_beam_prefers_full_snw_synergy_over_unmet_tilly_vs_acrocanth() {
        use crate::optimizer::crew_generator::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS;
        use crate::optimizer::monte_carlo::scenario::{
            build_shared_scenario_data_from_registry_with_context, ScenarioEngagementOverride,
        };

        let registry = DataRegistry::load().expect("registry loads");
        let profile = Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS);
        let shared = build_shared_scenario_data_from_registry_with_context(
            &registry,
            "gorn_eviscerator",
            "3493239177", // L70 Acrocanth (Battleship)
            Some(12),
            Some(56),
            profile,
            SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
            ScenarioEngagementOverride::default(),
        );
        let constraints = CrewSearchConstraints {
            captain_must_be: vec!["SNW Pike".to_string()],
            ..CrewSearchConstraints::default()
        };
        let params = BeamSearchParams {
            target_count: 64,
            below_decks_slots: 7,
            below_decks_pool_mode: BelowDecksPoolMode::Strict,
            enemy_type: EnemyType::RedMovingSpace,
            profile_id: profile,
            constraints: Some(&constraints),
        };
        let (crews, ranked_seats) =
            propose_diversity_beam_crews_with_seats(&registry, &shared, BeamMode::Combat, &params);
        let snw_partners = ranked_seats
            .captain_synergy_partners
            .get("snw pike")
            .expect("snw pike synergy partners");
        assert!(
            snw_partners.iter().any(|n| {
                let norm = normalize_officer_name(n);
                norm == "snw una" || norm == "snw hemmer" || norm == "snw pelia"
            }),
            "SNW Pike synergy partners must include Engineering SNW officers, got {snw_partners:?}"
        );
        // Distinct-class partners (Science + Engineering, and Command if eligible) lead the partner list.
        assert!(
            snw_partners.iter().take(4).any(|n| {
                let norm = normalize_officer_name(n);
                norm == "snw pelia" || norm == "snw una" || norm == "snw hemmer"
            }),
            "Engineering SNW partner should appear in the top 4 distinct-class synergy partners, got {snw_partners:?}"
        );

        let pos_snw_synergy = crews.iter().position(|c| {
            let snw_count = c
                .bridge
                .iter()
                .filter(|n| {
                    let norm = normalize_officer_name(n);
                    snw_partners
                        .iter()
                        .any(|p| normalize_officer_name(p) == norm)
                })
                .count();
            snw_count >= 2
        });
        let pos_tilly = crews.iter().position(|c| {
            c.bridge
                .iter()
                .any(|n| normalize_officer_name(n) == "cap. tilly")
        });
        let idx_snw =
            pos_snw_synergy.expect("expected multi-officer SNW synergy crew in beam output");
        if let Some(idx_tilly) = pos_tilly {
            assert!(
                idx_snw < idx_tilly,
                "SNW synergy crew (idx {idx_snw}) should rank ahead of unmet Cap. Tilly (idx {idx_tilly})"
            );
        }
    }

    #[test]
    fn planetfall_squadron_officers_reach_the_solo_armada_search() {
        let registry = DataRegistry::load().expect("registry loads");
        let profile = Some(crate::optimizer::crew_generator::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS);
        let shared = build_shared_scenario_data_from_registry(
            &registry,
            "uss_enterprise_d",
            "3798667077",
            Some(12),
            Some(60),
            profile,
            SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        let params = BeamSearchParams {
            target_count: 64,
            below_decks_slots: 7,
            below_decks_pool_mode: BelowDecksPoolMode::Strict,
            enemy_type: EnemyType::SoloArmadas,
            profile_id: profile,
            constraints: None,
        };
        let (crews, seats) =
            propose_diversity_beam_crews_with_seats(&registry, &shared, BeamMode::Combat, &params);
        assert!(crews.iter().any(|c| c.captain == "Planetfall Una"));
        let partners = &seats.captain_synergy_partners["planetfall una"];
        for officer in ["Planetfall M'Benga", "Planetfall Ush'Yn"] {
            assert!(partners.iter().any(|p| p == officer), "{partners:?}");
            assert!(seats.bridge.iter().any(|p| p == officer));
        }
        assert!(seats.below_decks.iter().any(|p| p == "Planetfall Ush'Yn"));
    }

    #[test]
    fn diversity_beam_ranks_planetfall_infusion_and_polaron_officers_vs_polaron_prototype() {
        use crate::optimizer::crew_generator::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS;
        use crate::optimizer::monte_carlo::scenario::{
            build_shared_scenario_data_from_registry_with_context, ScenarioEngagementOverride,
        };

        let registry = DataRegistry::load().expect("registry loads");
        let profile = Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS);
        let shared = build_shared_scenario_data_from_registry_with_context(
            &registry,
            "uss_enterprise_d",
            "210011678", // L51 Klingon Polaron Prototype ∃ (Interceptor)
            Some(12),
            Some(60),
            profile,
            SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
            ScenarioEngagementOverride::default(),
        );
        let params = BeamSearchParams {
            target_count: 64,
            below_decks_slots: 7,
            below_decks_pool_mode: BelowDecksPoolMode::Strict,
            enemy_type: EnemyType::RedMovingSpace,
            profile_id: profile,
            constraints: None,
        };
        let (crews, ranked_seats) =
            propose_diversity_beam_crews_with_seats(&registry, &shared, BeamMode::Combat, &params);
        let top_cap_norms: Vec<String> = ranked_seats
            .captains
            .iter()
            .take(15)
            .map(|n| normalize_officer_name(n))
            .collect();
        let top_br_norms: Vec<String> = ranked_seats
            .bridge
            .iter()
            .take(15)
            .map(|n| normalize_officer_name(n))
            .collect();
        assert!(
            top_cap_norms.contains(&"planetfall kirk".to_string()),
            "Planetfall Kirk should rank in top 15 captains vs Polaron Prototype, got {top_cap_norms:?}"
        );
        for name in ["planetfall kirk", "planetfall uhura", "planetfall ortegas"] {
            assert!(
                top_br_norms.contains(&name.to_string()),
                "{name} should rank in top 15 bridge vs Polaron Prototype, got {top_br_norms:?}"
            );
        }
        assert!(
            crews.iter().any(|c| {
                let cap = normalize_officer_name(&c.captain);
                let br: Vec<String> = c.bridge.iter().map(|n| normalize_officer_name(n)).collect();
                cap.starts_with("planetfall ") || br.iter().any(|b| b.starts_with("planetfall "))
            }),
            "beam crews should propose Planetfall Infusion/Polaron crews against Polaron Prototypes"
        );
    }

    #[test]
    fn diversity_beam_ranks_burning_officers_vs_polaron_war_stronghold() {
        use crate::optimizer::crew_generator::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS;
        use crate::optimizer::monte_carlo::scenario::{
            build_shared_scenario_data_from_registry_with_context, ScenarioEngagementOverride,
        };

        let registry = DataRegistry::load().expect("registry loads");
        let profile = Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS);
        let shared = build_shared_scenario_data_from_registry_with_context(
            &registry,
            "uss_enterprise_d",
            "25478842", // L51 Federation Polaron War Stronghold ∃
            Some(12),
            Some(60),
            profile,
            SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
            ScenarioEngagementOverride::default(),
        );
        let params = BeamSearchParams {
            target_count: 64,
            below_decks_slots: 7,
            below_decks_pool_mode: BelowDecksPoolMode::Strict,
            enemy_type: EnemyType::GroupArmadas,
            profile_id: profile,
            constraints: None,
        };
        let (crews, ranked_seats) =
            propose_diversity_beam_crews_with_seats(&registry, &shared, BeamMode::Combat, &params);
        let top_br_norms: Vec<String> = ranked_seats
            .bridge
            .iter()
            .take(25)
            .map(|n| normalize_officer_name(n))
            .collect();
        let top_bd_norms: Vec<String> = ranked_seats
            .below_decks
            .iter()
            .take(25)
            .map(|n| normalize_officer_name(n))
            .collect();
        let burning_officers = [
            "nero",
            "georgiou",
            "b'elanna torres",
            "neelix",
            "wok joachim",
        ];
        assert!(
            burning_officers
                .iter()
                .any(|o| top_br_norms.contains(&(*o).to_string()) || top_bd_norms.contains(&(*o).to_string())),
            "Expected at least one Burning officer in top 25 bridge/below-decks vs Polaron War Stronghold; bridge={top_br_norms:?}, bd={top_bd_norms:?}"
        );
        assert!(
            crews.iter().any(|c| {
                let all: Vec<String> = std::iter::once(&c.captain)
                    .chain(c.bridge.iter())
                    .chain(c.below_decks.iter())
                    .map(|n| normalize_officer_name(n))
                    .collect();
                burning_officers
                    .iter()
                    .any(|o| all.contains(&(*o).to_string()))
            }),
            "beam crews should propose Burning-capable crews against Polaron War Strongholds"
        );
    }
}
