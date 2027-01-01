//! Effect scaling and stacking for the combat loop.

use serde_json::{Map, Value};

use crate::combat::abilities::{AbilityClass, AbilityEffect, ActiveAbilityEffect, TimingWindow};
use crate::combat::events::round_f64;
use crate::combat::stacking::CategoryTotals;
use crate::combat::types::{
    CombatEvent, Combatant, EventSource, TraceCollector, ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
};

pub(crate) struct MaxHpMultiplierUpdate<'a> {
    pub(crate) base_hull_max: f64,
    pub(crate) base_shield_max: f64,
    pub(crate) previous_hull_factor: f64,
    pub(crate) previous_shield_factor: f64,
    pub(crate) hull_fraction_sum: f64,
    pub(crate) shield_fraction_sum: f64,
    pub(crate) attacker_shield_remaining: &'a mut f64,
}

/// Copy of the sums that a single counter-fire shot can change.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ShotChannels {
    pre_attack_modifier_sum: f64,
    crit_chance_bonus: f64,
    pre_attack_pierce_bonus: f64,
}

#[derive(Debug, Clone)]
pub(crate) struct EffectAccumulator {
    stacks: EffectStatStacks,
    pre_attack_modifier_sum: f64,
    /// Native base weapon percentage additions, including Galaxy-class hull
    /// growth; applied in the engine as `×(1+g/(1+p))`.
    galaxy_additive_weapon_frac: f64,
    component_base_weapon_damage_frac: f64,
    attack_phase_damage_modifier_sum: f64,
    round_end_modifier_sum: f64,
    /// Sum of timed [`AbilityEffect::CritChanceBonus`] for the current shot stack.
    crit_chance_bonus: f64,
    /// Product of timed [`AbilityEffect::CritDamageMultiplier`] for the current shot stack.
    crit_damage_multiplier: f64,
    base_crit_damage_bonus: f64,
    /// Additive max-hull fractions from conditional seats this stack (research/LCARS `hull_hp` `add` rows).
    hull_hp_multiplier_sum: f64,
    /// Additive max-shield fractions from conditional seats this stack.
    shield_hp_multiplier_sum: f64,
    /// When true, each applied effect appends a row to [`Self::contribution_lines`] for `stack_resolution` traces.
    trace_contributions: bool,
    contribution_lines: Vec<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub(crate) enum EffectStatKey {
    PreAttackPierceBonus = 0,
    DefenseMitigationBonus = 1,
    PreAttackDamage = 2,
    AttackPhaseDamage = 3,
    RoundEndDamage = 4,
    ApexShredBonus = 5,
    ApexBarrierBonus = 6,
    ShieldRegen = 7,
    HullRegen = 8,
    ShieldRegenMaxFraction = 9,
    HullRegenMaxFraction = 10,
    IsolyticDamageBonus = 11,
    IsolyticDefenseBonus = 12,
    IsolyticCascadeDamageBonus = 13,
    ShieldMitigationBonus = 14,
    /// Multiplicative bypass of defender's shield mitigation; engine clamps total to `[0, 1]`
    /// and applies as `mitigation × (1 - bypass)` (see [`AbilityEffect::ShieldMitigationBypassFraction`]).
    ShieldMitigationBypass = 15,
    /// Attacker-self shield mitigation buff applied on counter-fire / inbound damage
    /// (see [`AbilityEffect::AttackerShieldMitigationBonus`]). Engine reads via
    /// [`EffectAccumulator::composed_attacker_shield_mitigation_bonus`] and adds to
    /// `attacker.shield_mitigation` in `effective_incoming_shield_mitigation`.
    AttackerShieldMitigationBonus = 16,
    InfusionCapacitors = 17,
    InfusionCapacitorSpike = 18,
    PolaronMitigation = 19,
    PolaronMitigationMultiplier = 20,
    InfusionMitigation = 21,
}

/// Number of [`EffectStatKey`] variants. Kept in sync with the enum manually — a unit test below
/// asserts every variant in [`EffectStatKey::ALL`] is present and that no index exceeds this.
pub(crate) const EFFECT_STAT_KEY_COUNT: usize = 22;

impl EffectStatKey {
    /// All variants in declaration order (matches discriminant). Used for trace iteration and
    /// for the [`EffectAccumulator::Default`] base seeding.
    pub(crate) const ALL: [EffectStatKey; EFFECT_STAT_KEY_COUNT] = [
        EffectStatKey::PreAttackPierceBonus,
        EffectStatKey::DefenseMitigationBonus,
        EffectStatKey::PreAttackDamage,
        EffectStatKey::AttackPhaseDamage,
        EffectStatKey::RoundEndDamage,
        EffectStatKey::ApexShredBonus,
        EffectStatKey::ApexBarrierBonus,
        EffectStatKey::ShieldRegen,
        EffectStatKey::HullRegen,
        EffectStatKey::ShieldRegenMaxFraction,
        EffectStatKey::HullRegenMaxFraction,
        EffectStatKey::IsolyticDamageBonus,
        EffectStatKey::IsolyticDefenseBonus,
        EffectStatKey::IsolyticCascadeDamageBonus,
        EffectStatKey::ShieldMitigationBonus,
        EffectStatKey::ShieldMitigationBypass,
        EffectStatKey::AttackerShieldMitigationBonus,
        EffectStatKey::InfusionCapacitors,
        EffectStatKey::InfusionCapacitorSpike,
        EffectStatKey::PolaronMitigation,
        EffectStatKey::PolaronMitigationMultiplier,
        EffectStatKey::InfusionMitigation,
    ];

    /// Discriminant as index into a fixed-size array.
    #[inline]
    pub(crate) fn index(self) -> usize {
        self as usize
    }
}

/// Fixed-size stacking accumulator specialized for [`EffectStatKey`].
///
/// Every key takes flat additions only, except [`EffectStatKey::PreAttackDamage`], whose one base
/// value the engine sets per shot. Storing exactly that keeps the accumulator small: the fight
/// loop clears, copies and merges it for every weapon.
#[derive(Debug, Clone, Default)]
pub(crate) struct EffectStatStacks {
    flat: [f64; EFFECT_STAT_KEY_COUNT],
    pre_attack_damage_base: f64,
}

impl EffectStatStacks {
    #[inline]
    pub(crate) fn add_flat(&mut self, key: EffectStatKey, value: f64) {
        self.flat[key.index()] += value;
    }

    #[inline]
    pub(crate) fn totals_for(&self, key: EffectStatKey) -> CategoryTotals {
        CategoryTotals {
            base: match key {
                EffectStatKey::PreAttackDamage => self.pre_attack_damage_base,
                _ => 0.0,
            },
            modifier: 0.0,
            flat: self.flat[key.index()],
        }
    }

    #[inline]
    pub(crate) fn composed_for(&self, key: EffectStatKey) -> f64 {
        self.totals_for(key).compose()
    }

    /// Reset a single key back to zero.
    /// (Downstream `composed_for` returns 0 for either a missing-key or a zero-stack slot.)
    #[inline]
    pub(crate) fn reset(&mut self, key: EffectStatKey) {
        self.flat[key.index()] = 0.0;
        if key == EffectStatKey::PreAttackDamage {
            self.pre_attack_damage_base = 0.0;
        }
    }

    /// Additive merge of every channel from `other`.
    #[inline]
    pub(crate) fn merge_from(&mut self, other: &EffectStatStacks) {
        for (total, add) in self.flat.iter_mut().zip(&other.flat) {
            *total += add;
        }
        self.pre_attack_damage_base += other.pre_attack_damage_base;
    }

    /// Iterate `(key, totals)` in discriminant order. Trace consumers filter near-zero entries
    /// themselves, so iterating every key produces identical observable output.
    #[inline]
    pub(crate) fn iter_totals(&self) -> impl Iterator<Item = (EffectStatKey, CategoryTotals)> + '_ {
        EffectStatKey::ALL
            .iter()
            .copied()
            .map(move |k| (k, self.totals_for(k)))
    }
}

impl EffectStatKey {
    pub(crate) fn as_trace_key(self) -> &'static str {
        match self {
            EffectStatKey::PreAttackPierceBonus => "pre_attack_pierce_bonus",
            EffectStatKey::DefenseMitigationBonus => "defense_mitigation_bonus",
            EffectStatKey::PreAttackDamage => "pre_attack_damage",
            EffectStatKey::AttackPhaseDamage => "attack_phase_damage",
            EffectStatKey::RoundEndDamage => "round_end_damage",
            EffectStatKey::ApexShredBonus => "apex_shred_bonus",
            EffectStatKey::ApexBarrierBonus => "apex_barrier_bonus",
            EffectStatKey::ShieldRegen => "shield_regen",
            EffectStatKey::HullRegen => "hull_regen",
            EffectStatKey::ShieldRegenMaxFraction => "shield_regen_max_fraction",
            EffectStatKey::HullRegenMaxFraction => "hull_regen_max_fraction",
            EffectStatKey::IsolyticDamageBonus => "isolytic_damage_bonus",
            EffectStatKey::IsolyticDefenseBonus => "isolytic_defense_bonus",
            EffectStatKey::IsolyticCascadeDamageBonus => "isolytic_cascade_damage_bonus",
            EffectStatKey::ShieldMitigationBonus => "shield_mitigation_bonus",
            EffectStatKey::ShieldMitigationBypass => "shield_mitigation_bypass",
            EffectStatKey::AttackerShieldMitigationBonus => "attacker_shield_mitigation_bonus",
            EffectStatKey::InfusionCapacitors => "infusion_capacitors",
            EffectStatKey::InfusionCapacitorSpike => "infusion_capacitor_spike",
            EffectStatKey::PolaronMitigation => "polaron_mitigation",
            EffectStatKey::PolaronMitigationMultiplier => "polaron_mitigation_multiplier",
            EffectStatKey::InfusionMitigation => "infusion_mitigation",
        }
    }
}

impl Default for EffectAccumulator {
    fn default() -> Self {
        Self {
            stacks: EffectStatStacks::default(),
            pre_attack_modifier_sum: 0.0,
            galaxy_additive_weapon_frac: 0.0,
            component_base_weapon_damage_frac: 0.0,
            attack_phase_damage_modifier_sum: 0.0,
            round_end_modifier_sum: 0.0,
            crit_chance_bonus: 0.0,
            crit_damage_multiplier: 1.0,
            base_crit_damage_bonus: 0.0,
            hull_hp_multiplier_sum: 0.0,
            shield_hp_multiplier_sum: 0.0,
            trace_contributions: false,
            contribution_lines: Vec::new(),
        }
    }
}

fn timing_trace_id(timing: TimingWindow) -> &'static str {
    match timing {
        TimingWindow::CombatBegin => "combat_begin",
        TimingWindow::RoundStart => "round_start",
        TimingWindow::AttackPhase => "attack_phase",
        TimingWindow::AfterSubround => "after_subround",
        TimingWindow::DefensePhase => "defense_phase",
        TimingWindow::RoundEnd => "round_end",
        TimingWindow::ShieldBreak => "shield_break",
        TimingWindow::SelfShieldBreak => "self_shield_break",
        TimingWindow::Kill => "kill",
        TimingWindow::HullBreach => "hull_breach",
        TimingWindow::ReceiveDamage => "receive_damage",
        TimingWindow::CombatEnd => "combat_end",
    }
}

impl EffectAccumulator {
    pub(crate) fn set_trace_contributions(&mut self, on: bool) {
        self.trace_contributions = on;
    }

    fn push_contribution_line(
        &mut self,
        ability: &str,
        officer_id: Option<&str>,
        timing: TimingWindow,
        effect_kind: &'static str,
        target: &str,
        value: f64,
    ) {
        if !self.trace_contributions {
            return;
        }
        let mut m = Map::new();
        m.insert("ability".to_string(), Value::String(ability.to_string()));
        if let Some(o) = officer_id {
            m.insert("officer_id".to_string(), Value::String(o.to_string()));
        }
        m.insert(
            "timing".to_string(),
            Value::String(timing_trace_id(timing).to_string()),
        );
        m.insert("effect".to_string(), Value::String(effect_kind.to_string()));
        m.insert("target".to_string(), Value::String(target.to_string()));
        m.insert("value".to_string(), Value::from(round_f64(value)));
        self.contribution_lines.push(Value::Object(m));
    }

    fn add_stack_flat_traced(
        &mut self,
        key: EffectStatKey,
        flat_value: f64,
        timing: TimingWindow,
        source: Option<(&str, Option<&str>)>,
        effect_kind: &'static str,
    ) {
        self.stacks.add_flat(key, flat_value);
        if self.trace_contributions {
            if let Some((ab, oid)) = source {
                let target = format!("stack:{}:flat", key.as_trace_key());
                self.push_contribution_line(ab, oid, timing, effect_kind, &target, flat_value);
            }
        }
    }

    fn trace_add_pre_mod(
        &mut self,
        source: Option<(&str, Option<&str>)>,
        timing: TimingWindow,
        effect_kind: &'static str,
        delta: f64,
    ) {
        self.pre_attack_modifier_sum += delta;
        if self.trace_contributions {
            if let Some((ab, oid)) = source {
                self.push_contribution_line(
                    ab,
                    oid,
                    timing,
                    effect_kind,
                    "pre_attack_modifier_sum",
                    delta,
                );
            }
        }
    }

    fn trace_add_attack_phase_mod(
        &mut self,
        source: Option<(&str, Option<&str>)>,
        timing: TimingWindow,
        effect_kind: &'static str,
        delta: f64,
    ) {
        self.attack_phase_damage_modifier_sum += delta;
        if self.trace_contributions {
            if let Some((ab, oid)) = source {
                self.push_contribution_line(
                    ab,
                    oid,
                    timing,
                    effect_kind,
                    "attack_phase_damage_modifier_sum",
                    delta,
                );
            }
        }
    }

    fn trace_add_round_end_mod(
        &mut self,
        source: Option<(&str, Option<&str>)>,
        timing: TimingWindow,
        effect_kind: &'static str,
        delta: f64,
    ) {
        self.round_end_modifier_sum += delta;
        if self.trace_contributions {
            if let Some((ab, oid)) = source {
                self.push_contribution_line(
                    ab,
                    oid,
                    timing,
                    effect_kind,
                    "round_end_modifier_sum",
                    delta,
                );
            }
        }
    }

    fn trace_crit_chance(
        &mut self,
        source: Option<(&str, Option<&str>)>,
        timing: TimingWindow,
        v: f64,
    ) {
        self.crit_chance_bonus += v;
        if self.trace_contributions {
            if let Some((ab, oid)) = source {
                self.push_contribution_line(
                    ab,
                    oid,
                    timing,
                    "CritChanceBonus",
                    "crit_chance_bonus",
                    v,
                );
            }
        }
    }

    fn trace_crit_damage_mult(
        &mut self,
        source: Option<(&str, Option<&str>)>,
        timing: TimingWindow,
        factor: f64,
    ) {
        if factor.is_finite() && factor > 0.0 {
            self.crit_damage_multiplier *= factor;
            if self.trace_contributions {
                if let Some((ab, oid)) = source {
                    self.push_contribution_line(
                        ab,
                        oid,
                        timing,
                        "CritDamageMultiplier",
                        "crit_damage_multiplier",
                        factor,
                    );
                }
            }
        }
    }

    pub(crate) fn pre_attack_multiplier(&self) -> f64 {
        (1.0 + self.pre_attack_modifier_sum).max(0.0)
    }

    #[inline]
    pub(crate) fn galaxy_additive_weapon_frac(&self) -> f64 {
        self.galaxy_additive_weapon_frac
    }

    #[inline]
    pub(crate) fn component_base_weapon_damage_frac(&self) -> f64 {
        self.component_base_weapon_damage_frac
    }

    pub(crate) fn pre_attack_pierce_bonus(&self) -> f64 {
        self.stacks
            .composed_for(EffectStatKey::PreAttackPierceBonus)
    }

    pub(crate) fn defense_mitigation_bonus(&self) -> f64 {
        self.stacks
            .composed_for(EffectStatKey::DefenseMitigationBonus)
    }

    pub(crate) fn composed_apex_shred_bonus(&self) -> f64 {
        self.stacks.composed_for(EffectStatKey::ApexShredBonus)
    }

    pub(crate) fn composed_shield_regen(&self) -> f64 {
        self.stacks.composed_for(EffectStatKey::ShieldRegen)
    }

    pub(crate) fn composed_hull_regen(&self) -> f64 {
        self.stacks.composed_for(EffectStatKey::HullRegen)
    }

    pub(crate) fn composed_shield_regen_max_fraction(&self) -> f64 {
        self.stacks
            .composed_for(EffectStatKey::ShieldRegenMaxFraction)
    }

    pub(crate) fn composed_hull_regen_max_fraction(&self) -> f64 {
        self.stacks
            .composed_for(EffectStatKey::HullRegenMaxFraction)
    }

    /// Sum flat shield restoration from timed effects (used for defender round-start before the main phase accumulator runs).
    pub(crate) fn sum_shield_regen_from_effects<'a>(
        effects: impl IntoIterator<Item = &'a ActiveAbilityEffect>,
        assimilated_active: bool,
    ) -> f64 {
        effects
            .into_iter()
            .filter_map(|e| {
                if let AbilityEffect::ShieldRegen(v) = scale_effect(e.effect, assimilated_active) {
                    Some(v)
                } else {
                    None
                }
            })
            .sum()
    }

    /// Sum flat hull restoration from timed effects (not [`AbilityEffect::OnKillHullRegen`]).
    pub(crate) fn sum_hull_regen_from_effects<'a>(
        effects: impl IntoIterator<Item = &'a ActiveAbilityEffect>,
        assimilated_active: bool,
    ) -> f64 {
        effects
            .into_iter()
            .filter_map(|e| {
                if let AbilityEffect::HullRegen(v) = scale_effect(e.effect, assimilated_active) {
                    Some(v)
                } else {
                    None
                }
            })
            .sum()
    }

    pub(crate) fn sum_shield_regen_max_fraction_from_effects<'a>(
        effects: impl IntoIterator<Item = &'a ActiveAbilityEffect>,
        assimilated_active: bool,
    ) -> f64 {
        effects
            .into_iter()
            .filter_map(|e| {
                if let AbilityEffect::ShieldRegenMaxFraction(f) =
                    scale_active_effect(e, assimilated_active)
                {
                    Some(f)
                } else {
                    None
                }
            })
            .sum()
    }

    pub(crate) fn sum_hull_regen_max_fraction_from_effects<'a>(
        effects: impl IntoIterator<Item = &'a ActiveAbilityEffect>,
        assimilated_active: bool,
    ) -> f64 {
        effects
            .into_iter()
            .filter_map(|e| {
                if let AbilityEffect::HullRegenMaxFraction(f) =
                    scale_effect(e.effect, assimilated_active)
                {
                    Some(f)
                } else {
                    None
                }
            })
            .sum()
    }

    /// Sum `fraction` values for [`AbilityEffect::HullRegenPrevRoundFraction`] (PIC Hugh–style heal).
    pub(crate) fn sum_hull_regen_prev_round_fraction<'a>(
        effects: impl IntoIterator<Item = &'a ActiveAbilityEffect>,
        assimilated_active: bool,
    ) -> f64 {
        effects
            .into_iter()
            .filter_map(|e| {
                if let AbilityEffect::HullRegenPrevRoundFraction(f) =
                    scale_effect(e.effect, assimilated_active)
                {
                    Some(f)
                } else {
                    None
                }
            })
            .sum()
    }

    /// Sum `fraction` values for [`AbilityEffect::ShieldRegenPrevRoundFraction`] (Mara Dalen below decks vs armadas).
    pub(crate) fn sum_shield_regen_prev_round_fraction<'a>(
        effects: impl IntoIterator<Item = &'a ActiveAbilityEffect>,
        assimilated_active: bool,
    ) -> f64 {
        effects
            .into_iter()
            .filter_map(|e| {
                if let AbilityEffect::ShieldRegenPrevRoundFraction(f) =
                    scale_effect(e.effect, assimilated_active)
                {
                    Some(f)
                } else {
                    None
                }
            })
            .sum()
    }

    /// Remove shield/hull regen stacks so values from CombatBegin/RoundStart are not applied again at round end.
    pub(crate) fn clear_shield_hull_regen_stacks(&mut self) {
        self.stacks.reset(EffectStatKey::ShieldRegen);
        self.stacks.reset(EffectStatKey::HullRegen);
        self.stacks.reset(EffectStatKey::ShieldRegenMaxFraction);
        self.stacks.reset(EffectStatKey::HullRegenMaxFraction);
    }

    pub(crate) fn composed_isolytic_damage_bonus(&self) -> f64 {
        self.stacks.composed_for(EffectStatKey::IsolyticDamageBonus)
    }

    pub(crate) fn composed_isolytic_defense_bonus(&self) -> f64 {
        self.stacks
            .composed_for(EffectStatKey::IsolyticDefenseBonus)
    }

    pub(crate) fn composed_isolytic_cascade_damage_bonus(&self) -> f64 {
        self.stacks
            .composed_for(EffectStatKey::IsolyticCascadeDamageBonus)
    }

    pub(crate) fn composed_shield_mitigation_bonus(&self) -> f64 {
        self.stacks
            .composed_for(EffectStatKey::ShieldMitigationBonus)
    }

    /// Sum of multiplicative shield-mitigation bypass contributions. Not clamped here — the
    /// engine sums attacker-side and defender-side bypass at the apply site and clamps the
    /// total to `[0, 1]` so a single contribution exceeding 100% still caps cleanly.
    pub(crate) fn composed_shield_mitigation_bypass(&self) -> f64 {
        self.stacks
            .composed_for(EffectStatKey::ShieldMitigationBypass)
    }

    /// Sum of attacker-self shield-mitigation bonuses (target=SelfShip officer effects).
    /// Engine consumes this in `effective_incoming_shield_mitigation` (counter-fire path)
    /// and clamps the final `attacker.shield_mitigation + bonus` to `[0, 1]` at the apply
    /// site, so this getter is intentionally unclamped.
    pub(crate) fn composed_attacker_shield_mitigation_bonus(&self) -> f64 {
        self.stacks
            .composed_for(EffectStatKey::AttackerShieldMitigationBonus)
    }

    pub(crate) fn infusion_damage_share(&self) -> f64 {
        let points = self
            .stacks
            .composed_for(EffectStatKey::InfusionCapacitors)
            .max(0.0);
        let spike = self
            .stacks
            .composed_for(EffectStatKey::InfusionCapacitorSpike)
            .max(0.0);
        points * (1.0 + spike) / 100_000.0
    }

    pub(crate) fn composed_infusion_mitigation(&self) -> f64 {
        self.stacks.composed_for(EffectStatKey::InfusionMitigation)
    }

    pub(crate) fn composed_polaron_mitigation(&self) -> f64 {
        self.stacks.composed_for(EffectStatKey::PolaronMitigation)
    }

    pub(crate) fn composed_polaron_mitigation_multiplier(&self) -> f64 {
        self.stacks
            .composed_for(EffectStatKey::PolaronMitigationMultiplier)
    }

    #[inline]
    pub(crate) fn crit_chance_bonus(&self) -> f64 {
        self.crit_chance_bonus
    }

    #[inline]
    pub(crate) fn base_crit_damage_bonus(&self) -> f64 {
        self.base_crit_damage_bonus
    }

    pub(crate) fn crit_damage_multiplier(&self) -> f64 {
        self.crit_damage_multiplier
    }

    pub(crate) fn compose_attack_phase_damage(&self, pre_attack_damage: f64) -> f64 {
        self.compose_damage_channel(EffectStatKey::AttackPhaseDamage, pre_attack_damage)
    }

    /// Isolytic and Infusion use the weapon roll with attack-phase multipliers.
    /// The flat AttackPhaseDamage contribution represents conventional piercing.
    pub(crate) fn compose_unmitigated_weapon_damage(&self, unmitigated_damage: f64) -> f64 {
        unmitigated_damage * (1.0 + self.attack_phase_damage_modifier_sum)
    }

    pub(crate) fn compose_round_end_damage(&self, round_end_damage: f64) -> f64 {
        self.compose_damage_channel(EffectStatKey::RoundEndDamage, round_end_damage)
    }

    fn compose_damage_channel(&self, key: EffectStatKey, base: f64) -> f64 {
        let flat = self.stacks.totals_for(key).flat;
        let multiplier = match key {
            EffectStatKey::AttackPhaseDamage => 1.0 + self.attack_phase_damage_modifier_sum,
            EffectStatKey::RoundEndDamage => 1.0 + self.round_end_modifier_sum,
            _ => 1.0,
        };

        base * multiplier + flat
    }

    /// Replace the PreAttackDamage base for the current hit. Called once per shot inside the
    /// per-hit loop, so the key must be reset first — accumulating across hits would make hit N
    /// of a multi-shot weapon deal N× base damage. Only this method writes to the key, so the
    /// reset cannot drop ability contributions.
    pub(crate) fn set_pre_attack_damage_base(&mut self, base: f64) {
        self.stacks.reset(EffectStatKey::PreAttackDamage);
        self.stacks.pre_attack_damage_base += base;
    }

    pub(crate) fn composed_pre_attack_damage(&self) -> f64 {
        self.stacks.composed_for(EffectStatKey::PreAttackDamage)
    }

    /// Sum additive max-HP fractions from timed effects (after condition filtering).
    pub(crate) fn sum_max_hp_multipliers_from_effects<'a>(
        effects: impl IntoIterator<Item = &'a ActiveAbilityEffect>,
        assimilated_active: bool,
    ) -> (f64, f64) {
        let mut hull = 0.0_f64;
        let mut shield = 0.0_f64;
        for e in effects {
            match scale_effect(e.effect, assimilated_active) {
                AbilityEffect::HullHpMultiplier(f) if f.is_finite() && f != 0.0 => hull += f,
                AbilityEffect::ShieldHpMultiplier(f) if f.is_finite() && f != 0.0 => shield += f,
                _ => {}
            }
        }
        (hull, shield)
    }

    /// Update conditional max-HP fractions relative to the prior round's applied fraction.
    /// The attacker combatant is reused across rounds, so multiplying its already-scaled max
    /// directly would compound a continuously active row once per round.
    pub(crate) fn apply_max_hp_multiplier_sums_to_attacker(
        attacker: &mut Combatant,
        update: MaxHpMultiplierUpdate<'_>,
    ) {
        let MaxHpMultiplierUpdate {
            base_hull_max,
            base_shield_max,
            previous_hull_factor,
            previous_shield_factor,
            hull_fraction_sum,
            shield_fraction_sum,
            attacker_shield_remaining,
        } = update;
        let next_hull_factor = if hull_fraction_sum.is_finite() {
            1.0 + hull_fraction_sum
        } else {
            previous_hull_factor
        };
        let next_shield_factor = if shield_fraction_sum.is_finite() {
            1.0 + shield_fraction_sum
        } else {
            previous_shield_factor
        };
        let hull_base = if previous_hull_factor.abs() > f64::EPSILON {
            attacker.hull_health / previous_hull_factor
        } else {
            base_hull_max.max(0.0)
        };
        let shield_base = if previous_shield_factor.abs() > f64::EPSILON {
            attacker.shield_health / previous_shield_factor
        } else {
            base_shield_max.max(0.0)
        };
        if next_hull_factor.is_finite() {
            attacker.hull_health = hull_base.max(0.0) * next_hull_factor;
        }
        if next_shield_factor.is_finite() {
            let old_max = attacker.shield_health.max(0.0);
            let new_max = shield_base.max(0.0) * next_shield_factor;
            attacker.shield_health = new_max;
            if old_max > 0.0 {
                *attacker_shield_remaining =
                    (*attacker_shield_remaining * (new_max / old_max)).min(new_max);
            }
        }
    }

    pub(crate) fn merge_from(&mut self, other: &EffectAccumulator) {
        self.stacks.merge_from(&other.stacks);
        self.pre_attack_modifier_sum = other.pre_attack_modifier_sum;
        self.galaxy_additive_weapon_frac = other.galaxy_additive_weapon_frac;
        self.component_base_weapon_damage_frac = other.component_base_weapon_damage_frac;
        self.attack_phase_damage_modifier_sum = other.attack_phase_damage_modifier_sum;
        self.round_end_modifier_sum = other.round_end_modifier_sum;
        self.crit_chance_bonus += other.crit_chance_bonus;
        self.crit_damage_multiplier *= other.crit_damage_multiplier;
        self.base_crit_damage_bonus += other.base_crit_damage_bonus;
        self.hull_hp_multiplier_sum += other.hull_hp_multiplier_sum;
        self.shield_hp_multiplier_sum += other.shield_hp_multiplier_sum;
        if self.trace_contributions {
            self.contribution_lines
                .extend(other.contribution_lines.iter().cloned());
        }
    }

    /// Become a copy of `source`, keeping this accumulator's contribution-line buffer.
    pub(crate) fn copy_from(&mut self, source: &EffectAccumulator) {
        let Self {
            stacks,
            pre_attack_modifier_sum,
            galaxy_additive_weapon_frac,
            component_base_weapon_damage_frac,
            attack_phase_damage_modifier_sum,
            round_end_modifier_sum,
            crit_chance_bonus,
            crit_damage_multiplier,
            base_crit_damage_bonus,
            hull_hp_multiplier_sum,
            shield_hp_multiplier_sum,
            trace_contributions,
            contribution_lines,
        } = self;
        *stacks = source.stacks.clone();
        *pre_attack_modifier_sum = source.pre_attack_modifier_sum;
        *galaxy_additive_weapon_frac = source.galaxy_additive_weapon_frac;
        *component_base_weapon_damage_frac = source.component_base_weapon_damage_frac;
        *attack_phase_damage_modifier_sum = source.attack_phase_damage_modifier_sum;
        *round_end_modifier_sum = source.round_end_modifier_sum;
        *crit_chance_bonus = source.crit_chance_bonus;
        *crit_damage_multiplier = source.crit_damage_multiplier;
        *base_crit_damage_bonus = source.base_crit_damage_bonus;
        *hull_hp_multiplier_sum = source.hull_hp_multiplier_sum;
        *shield_hp_multiplier_sum = source.shield_hp_multiplier_sum;
        *trace_contributions = source.trace_contributions;
        if !(contribution_lines.is_empty() && source.contribution_lines.is_empty()) {
            contribution_lines.clone_from(&source.contribution_lines);
        }
    }

    /// The sums that one counter-fire shot can change: on-hit stacks, `Proc*` rolls and the shot's
    /// own damage base. See [`Self::restore_shot_channels`].
    #[inline]
    pub(crate) fn shot_channels(&self) -> ShotChannels {
        ShotChannels {
            pre_attack_modifier_sum: self.pre_attack_modifier_sum,
            crit_chance_bonus: self.crit_chance_bonus,
            pre_attack_pierce_bonus: self.stacks.flat[EffectStatKey::PreAttackPierceBonus.index()],
        }
    }

    /// Undo the previous shot, so per-shot rolls do not accumulate across the shots of a volley.
    /// [`Self::set_pre_attack_damage_base`] replaces the damage base on its own.
    #[inline]
    pub(crate) fn restore_shot_channels(&mut self, channels: &ShotChannels) {
        self.pre_attack_modifier_sum = channels.pre_attack_modifier_sum;
        self.crit_chance_bonus = channels.crit_chance_bonus;
        self.stacks.flat[EffectStatKey::PreAttackPierceBonus.index()] =
            channels.pre_attack_pierce_bonus;
    }

    /// Additive merge for cross-sub-round carry (AfterSubround → next weapon) without overwriting round base sums.
    pub(crate) fn merge_carry_additive(&mut self, carry: &EffectAccumulator) {
        self.stacks.merge_from(&carry.stacks);
        self.pre_attack_modifier_sum += carry.pre_attack_modifier_sum;
        self.galaxy_additive_weapon_frac += carry.galaxy_additive_weapon_frac;
        self.component_base_weapon_damage_frac += carry.component_base_weapon_damage_frac;
        self.attack_phase_damage_modifier_sum += carry.attack_phase_damage_modifier_sum;
        self.round_end_modifier_sum += carry.round_end_modifier_sum;
        self.crit_chance_bonus += carry.crit_chance_bonus;
        self.crit_damage_multiplier *= carry.crit_damage_multiplier;
        self.base_crit_damage_bonus += carry.base_crit_damage_bonus;
        if self.trace_contributions {
            self.contribution_lines
                .extend(carry.contribution_lines.iter().cloned());
        }
    }

    /// JSON-friendly base / modifier / flat decomposition for trace (`stack_resolution` event).
    pub(crate) fn stack_resolution_values(&self) -> Map<String, Value> {
        const EPS: f64 = 1e-12;
        let mut out = Map::new();
        out.insert(
            "pre_attack_multiplier".to_string(),
            Value::from(round_f64(self.pre_attack_multiplier())),
        );
        if self.galaxy_additive_weapon_frac.abs() > EPS {
            out.insert(
                "galaxy_additive_weapon_frac".to_string(),
                Value::from(round_f64(self.galaxy_additive_weapon_frac)),
            );
        }
        out.insert(
            "attack_phase_damage_multiplier".to_string(),
            Value::from(round_f64(1.0 + self.attack_phase_damage_modifier_sum)),
        );
        out.insert(
            "round_end_damage_multiplier".to_string(),
            Value::from(round_f64(1.0 + self.round_end_modifier_sum)),
        );
        if self.crit_chance_bonus.abs() > EPS {
            out.insert(
                "crit_chance_bonus".to_string(),
                Value::from(round_f64(self.crit_chance_bonus)),
            );
        }
        if self.base_crit_damage_bonus.abs() > EPS {
            out.insert(
                "base_crit_damage_bonus".to_string(),
                Value::from(round_f64(self.base_crit_damage_bonus)),
            );
        }
        if (self.crit_damage_multiplier - 1.0).abs() > EPS {
            out.insert(
                "crit_damage_multiplier".to_string(),
                Value::from(round_f64(self.crit_damage_multiplier)),
            );
        }

        let mut stacks_obj = Map::new();
        for (key, totals) in self.stacks.iter_totals() {
            if totals.base.abs() <= EPS && totals.modifier.abs() <= EPS && totals.flat.abs() <= EPS
            {
                continue;
            }
            let composed = totals.compose();
            stacks_obj.insert(
                key.as_trace_key().to_string(),
                Value::Object(Map::from_iter([
                    ("base".to_string(), Value::from(round_f64(totals.base))),
                    (
                        "modifier_sum".to_string(),
                        Value::from(round_f64(totals.modifier)),
                    ),
                    ("flat".to_string(), Value::from(round_f64(totals.flat))),
                    ("composed".to_string(), Value::from(round_f64(composed))),
                ])),
            );
        }
        if !stacks_obj.is_empty() {
            out.insert("stacks".to_string(), Value::Object(stacks_obj));
        }
        if !self.contribution_lines.is_empty() {
            out.insert(
                "effect_contributions".to_string(),
                Value::Array(self.contribution_lines.clone()),
            );
        }
        out
    }

    /// Stacking channel summary for [`crate::combat::snapshot::CombatStateSnapshot`].
    pub fn stacking_summary_for_snapshot(&self) -> Map<String, Value> {
        self.stack_resolution_values()
    }

    pub(crate) fn add_effects<'a>(
        &mut self,
        timing: TimingWindow,
        effects: impl IntoIterator<Item = &'a ActiveAbilityEffect>,
        base_attack: f64,
        assimilated_active: bool,
        round_index: u32,
    ) {
        for effect in effects {
            let scaled = scale_active_effect(effect, assimilated_active);
            let src = Some((effect.ability_name.as_str(), effect.officer_id.as_deref()));
            self.add_effect(timing, scaled, base_attack, round_index, src);
        }
    }

    pub(crate) fn add_effect(
        &mut self,
        timing: TimingWindow,
        effect: AbilityEffect,
        base_attack: f64,
        round_index: u32,
        source: Option<(&str, Option<&str>)>,
    ) {
        if let AbilityEffect::BaseCritDamageBonus(value) = effect {
            if value.is_finite() {
                self.base_crit_damage_bonus += value;
                if self.trace_contributions {
                    if let Some((ability, officer_id)) = source {
                        self.push_contribution_line(
                            ability,
                            officer_id,
                            timing,
                            "BaseCritDamageBonus",
                            "base_crit_damage_bonus",
                            value,
                        );
                    }
                }
            }
            return;
        }
        if let AbilityEffect::ComponentBaseWeaponDamageBonus(value) = effect {
            if value.is_finite() {
                self.component_base_weapon_damage_frac += value;
                if self.trace_contributions {
                    if let Some((ability, officer_id)) = source {
                        self.push_contribution_line(
                            ability,
                            officer_id,
                            timing,
                            "ComponentBaseWeaponDamageBonus",
                            "component_base_weapon_damage_bonus",
                            value,
                        );
                    }
                }
            }
            return;
        }
        if let AbilityEffect::BaseWeaponDamageBonus(value) = effect {
            if value.is_finite() {
                self.galaxy_additive_weapon_frac += value;
                if self.trace_contributions {
                    if let Some((ability, officer_id)) = source {
                        self.push_contribution_line(
                            ability,
                            officer_id,
                            timing,
                            "BaseWeaponDamageBonus",
                            "base_weapon_damage_bonus",
                            value,
                        );
                    }
                }
            }
            return;
        }
        if matches!(
            timing,
            TimingWindow::CombatBegin
                | TimingWindow::RoundStart
                | TimingWindow::AttackPhase
                | TimingWindow::AfterSubround
                | TimingWindow::DefensePhase
        ) {
            if let AbilityEffect::CritChanceBonus(v) = &effect {
                self.trace_crit_chance(source, timing, *v);
                return;
            }
            if let AbilityEffect::CritDamageMultiplier(m) = &effect {
                self.trace_crit_damage_mult(source, timing, *m);
                return;
            }
            if let AbilityEffect::InfusionCapacitors(v) = effect {
                if v.is_finite() {
                    self.add_stack_flat_traced(
                        EffectStatKey::InfusionCapacitors,
                        v,
                        timing,
                        source,
                        "InfusionCapacitors",
                    );
                }
                return;
            }
            if let AbilityEffect::InfusionCapacitorSpike(v) = effect {
                if v.is_finite() {
                    self.add_stack_flat_traced(
                        EffectStatKey::InfusionCapacitorSpike,
                        v,
                        timing,
                        source,
                        "InfusionCapacitorSpike",
                    );
                }
                return;
            }
            if let AbilityEffect::InfusionMitigation(v) = effect {
                if v.is_finite() {
                    self.add_stack_flat_traced(
                        EffectStatKey::InfusionMitigation,
                        v,
                        timing,
                        source,
                        "InfusionMitigation",
                    );
                }
                return;
            }
            if let AbilityEffect::PolaronMitigation(v) = effect {
                if v.is_finite() {
                    self.add_stack_flat_traced(
                        EffectStatKey::PolaronMitigation,
                        v,
                        timing,
                        source,
                        "PolaronMitigation",
                    );
                }
                return;
            }
            if let AbilityEffect::PolaronMitigationMultiplier(v) = effect {
                if v.is_finite() {
                    self.add_stack_flat_traced(
                        EffectStatKey::PolaronMitigationMultiplier,
                        v,
                        timing,
                        source,
                        "PolaronMitigationMultiplier",
                    );
                }
                return;
            }
        }

        match timing {
            TimingWindow::CombatBegin | TimingWindow::RoundStart => match effect {
                AbilityEffect::AttackMultiplier(modifier) => {
                    self.trace_add_pre_mod(source, timing, "AttackMultiplier", modifier);
                }
                AbilityEffect::HullHpMultiplier(f) => {
                    if f.is_finite() {
                        self.hull_hp_multiplier_sum += f;
                    }
                }
                AbilityEffect::ShieldHpMultiplier(f) => {
                    if f.is_finite() {
                        self.shield_hp_multiplier_sum += f;
                    }
                }
                AbilityEffect::PierceBonus(value) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::PreAttackPierceBonus,
                        value,
                        timing,
                        source,
                        "PierceBonus",
                    );
                }
                AbilityEffect::ProcAttackMultiplier { .. } => {}
                AbilityEffect::ProcPierceBonus { .. } => {}
                AbilityEffect::HostileCounterPierceMultiplier { .. } => {}
                AbilityEffect::Morale(_) => {}
                AbilityEffect::Assimilated { .. } => {}
                AbilityEffect::HullBreach { .. } => {}
                AbilityEffect::Burning { .. } => {}
                AbilityEffect::ShotsBonus { .. } => {}
                AbilityEffect::ShieldRegen(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldRegen,
                        v,
                        timing,
                        source,
                        "ShieldRegen",
                    );
                }
                AbilityEffect::ShieldRegenMaxFraction(f) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldRegenMaxFraction,
                        f,
                        timing,
                        source,
                        "ShieldRegenMaxFraction",
                    );
                }
                AbilityEffect::HullRegen(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::HullRegen,
                        v,
                        timing,
                        source,
                        "HullRegen",
                    );
                }
                AbilityEffect::HullRegenMaxFraction(f) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::HullRegenMaxFraction,
                        f,
                        timing,
                        source,
                        "HullRegenMaxFraction",
                    );
                }
                AbilityEffect::HullRegenPrevRoundFraction(_) => {}
                AbilityEffect::ShieldRegenPrevRoundFraction(_) => {}
                AbilityEffect::ApexShredBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexShredBonus,
                        v,
                        timing,
                        source,
                        "ApexShredBonus",
                    );
                }
                AbilityEffect::ApexBarrierBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexBarrierBonus,
                        v,
                        timing,
                        source,
                        "ApexBarrierBonus",
                    );
                }
                AbilityEffect::IsolyticDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDamageBonus",
                    );
                }
                AbilityEffect::IsolyticDefenseBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDefenseBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDefenseBonus",
                    );
                }
                AbilityEffect::IsolyticCascadeDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticCascadeDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticCascadeDamageBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBypassFraction(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBypass,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBypassFraction",
                    );
                }
                AbilityEffect::AttackerShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::AttackerShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "AttackerShieldMitigationBonus",
                    );
                }
                AbilityEffect::MitigationAdditive(_)
                | AbilityEffect::BaseMitigationStatsAdd(_)
                | AbilityEffect::BaseArmorPiercingAdd(_)
                | AbilityEffect::BaseArmorPiercingPerCrewHealth(_)
                | AbilityEffect::BaseMitigationStatsPerCrewHealth(_)
                | AbilityEffect::CrewStatScaledDeferred { .. }
                | AbilityEffect::ReactiveDefenseDelta { .. }
                | AbilityEffect::PreAllDefenseAdd { .. }
                | AbilityEffect::PreAllPiercingAdd { .. }
                | AbilityEffect::OnHitPreAllPiercingAdd { .. }
                | AbilityEffect::FlatWeaponDamagePreCrit { .. }
                | AbilityEffect::HostileBasePiercingStatsReduction(_)
                | AbilityEffect::HostileBaseDefenseStatsReduction(_)
                | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(_)
                | AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                | AbilityEffect::ChanceAttackerShieldMitigationBonus { .. }
                | AbilityEffect::HostileAllDefensesFlatSub { .. }
                | AbilityEffect::OnHitHostileAllDefensesFlatSub(_)
                | AbilityEffect::FlatShotsBonus(_)
                | AbilityEffect::BasePiercingStatsBonus(_)
                | AbilityEffect::BaseArmorPiercingBonus(_)
                | AbilityEffect::BaseShieldPiercingBonus(_)
                | AbilityEffect::BaseAccuracyBonus(_)
                | AbilityEffect::CumulativeBaseAccuracyBonus(_)
                | AbilityEffect::BaseDodgeBonus(_)
                | AbilityEffect::CumulativeHostileBaseDodgeReduction(_)
                | AbilityEffect::HostileIsolyticDamageReduction(_)
                | AbilityEffect::TimedFlatShotsBonus { .. }
                | AbilityEffect::TimedMorale { .. }
                | AbilityEffect::OnHitBaseArmorPiercingBonus(_)
                | AbilityEffect::CumulativeBasePiercingStatsBonus(_)
                | AbilityEffect::HostileBaseArmorPiercingReduction(_)
                | AbilityEffect::DefenderShieldDrainFlat(_)
                | AbilityEffect::OnHitDefenderShieldDrainFlat(_)
                | AbilityEffect::DefenderHullMaxDrainPerRound(_)
                | AbilityEffect::BaseArmorBonus(_)
                | AbilityEffect::BaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceBaseMitigationStatsBonus { .. }
                | AbilityEffect::CumulativeBaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceShieldRegenMaxFraction { .. } => {}
                AbilityEffect::DodgeBonus(_) => {}
                AbilityEffect::OnKillHullRegen(_) => {}
                AbilityEffect::HostileCritDamageReduction { .. }
                | AbilityEffect::HostileLethalEndOfRound { .. }
                | AbilityEffect::HostileKemociteWeaponry { .. }
                | AbilityEffect::HostileDenticleBladeHeavyArtillery { .. }
                | AbilityEffect::HostileCounterStatDebuff { .. }
                | AbilityEffect::DefenderShieldDrainPerRound { .. }
                | AbilityEffect::HostileHyperthermicDecay { .. }
                | AbilityEffect::HostileDefenderMitigationMultiplier { .. }
                | AbilityEffect::HostileFinalDamageReduction { .. }
                | AbilityEffect::HostileCritDamageFloorBonus(_)
                | AbilityEffect::HostileEngagementDefensiveBonus(_)
                | AbilityEffect::BreachCumulativeCritChancePerHit(_)
                | AbilityEffect::BreachCumulativeCritDamagePerCrit(_)
                | AbilityEffect::HostileIsolyticVulnerability
                | AbilityEffect::HostileNegatesStandardDamage
                | AbilityEffect::HostileShieldRestoreOnDeplete
                | AbilityEffect::HostilePolaronDamageBonus { .. }
                | AbilityEffect::HostileLethalIfAttackerOfficer { .. }
                | AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer
                | AbilityEffect::CritMitigationRating(_)
                | AbilityEffect::InfusionCapacitors(_)
                | AbilityEffect::InfusionCapacitorSpike(_)
                | AbilityEffect::InfusionMitigation(_)
                | AbilityEffect::PolaronMitigation(_)
                | AbilityEffect::PolaronMitigationMultiplier(_)
                | AbilityEffect::HostileLethalUnlessAttackerFaction { .. }
                | AbilityEffect::HostileLethalCombatBegin { .. }
                | AbilityEffect::HostileSelfMorale { .. }
                | AbilityEffect::HostileEngagementRoundLimit { .. }
                | AbilityEffect::HostileAttackerShieldMitigationZero
                | AbilityEffect::HostileShieldDamageRouting { .. }
                | AbilityEffect::HostileFullRegenUnlessAttackerShip { .. }
                | AbilityEffect::ConquerorBorgBeamSuppression
                | AbilityEffect::DilithiumDestabilizationImmunity
                | AbilityEffect::BorgCuttingBeamSuppression
                | AbilityEffect::DefenderFireDelay { .. }
                | AbilityEffect::IncomingShotDeflection(_)
                | AbilityEffect::RandomDefenderState { .. }
                | AbilityEffect::OpponentCaptainManeuverMultiplier(_)
                | AbilityEffect::CaptainManeuverMultiplier(_)
                | AbilityEffect::BridgeAbilityEffectivenessBonus(_) => {}
                AbilityEffect::CritChanceBonus(_)
                | AbilityEffect::HostileCritChanceReduction(_)
                | AbilityEffect::TimedHostileCritChanceReduction { .. }
                | AbilityEffect::OpponentWeaponDamageReduction { .. }
                | AbilityEffect::UnsupportedOfficerEffect { .. } => {}
                AbilityEffect::CritDamageMultiplier(_)
                | AbilityEffect::BaseWeaponDamageBonus(_)
                | AbilityEffect::ComponentBaseWeaponDamageBonus(_)
                | AbilityEffect::BaseCritDamageBonus(_) => {}
                AbilityEffect::OnHitTimedBonus { .. }
                | AbilityEffect::DamageTakenCritStack { .. }
                | AbilityEffect::ReactiveDamageTaken { .. }
                | AbilityEffect::OnHitCritDamageStack { .. }
                | AbilityEffect::DefenderOnHitStack { .. } => {}
                AbilityEffect::DecayingAttackMultiplier {
                    initial,
                    decay_per_round,
                    floor,
                } => {
                    let r = round_index as f64;
                    let value = (initial - r * decay_per_round).max(floor);
                    self.trace_add_pre_mod(source, timing, "DecayingAttackMultiplier", value - 1.0);
                }
                AbilityEffect::AccumulatingAttackMultiplier {
                    initial,
                    growth_per_round,
                    ceiling,
                } => {
                    let r = round_index as f64;
                    let value = (initial + r * growth_per_round).min(ceiling);
                    self.trace_add_pre_mod(
                        source,
                        timing,
                        "AccumulatingAttackMultiplier",
                        value - 1.0,
                    );
                }
                AbilityEffect::CumulativeOpponentShieldMitigationDebuff { per_round, cap } => {
                    if matches!(timing, TimingWindow::RoundStart) {
                        let r = round_index as f64;
                        let debuff = (per_round * r).min(cap);
                        if debuff.is_finite() && debuff > 0.0 {
                            self.add_stack_flat_traced(
                                EffectStatKey::ShieldMitigationBonus,
                                -debuff,
                                timing,
                                source,
                                "CumulativeOpponentShieldMitigationDebuff",
                            );
                        }
                    }
                }
                // The fight loop applies the earned stacks to the additive weapon pool.
                AbilityEffect::GalaxyAdditiveWeaponDamageGrowth { .. } => {}
                AbilityEffect::AccuracyBonus(_) => {}
            },
            TimingWindow::AttackPhase => match effect {
                AbilityEffect::AttackMultiplier(modifier) => {
                    self.trace_add_attack_phase_mod(source, timing, "AttackMultiplier", modifier);
                }
                AbilityEffect::HullHpMultiplier(f) => {
                    if f.is_finite() {
                        self.hull_hp_multiplier_sum += f;
                    }
                }
                AbilityEffect::ShieldHpMultiplier(f) => {
                    if f.is_finite() {
                        self.shield_hp_multiplier_sum += f;
                    }
                }
                AbilityEffect::PierceBonus(value) => {
                    let flat = value * base_attack * 0.5;
                    self.add_stack_flat_traced(
                        EffectStatKey::AttackPhaseDamage,
                        flat,
                        timing,
                        source,
                        "PierceBonus",
                    );
                }
                AbilityEffect::ProcAttackMultiplier { .. } => {}
                AbilityEffect::ProcPierceBonus { .. } => {}
                AbilityEffect::HostileCounterPierceMultiplier { .. } => {}
                AbilityEffect::Morale(_) => {}
                AbilityEffect::Assimilated { .. } => {}
                AbilityEffect::HullBreach { .. } => {}
                AbilityEffect::Burning { .. } => {}
                AbilityEffect::ShotsBonus { .. } => {}
                AbilityEffect::ShieldRegen(_) => {}
                AbilityEffect::HullRegen(_) => {}
                AbilityEffect::ShieldRegenMaxFraction(_) => {}
                AbilityEffect::HullRegenMaxFraction(_) => {}
                AbilityEffect::HullRegenPrevRoundFraction(_) => {}
                AbilityEffect::ShieldRegenPrevRoundFraction(_) => {}
                AbilityEffect::ApexShredBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexShredBonus,
                        v,
                        timing,
                        source,
                        "ApexShredBonus",
                    );
                }
                AbilityEffect::ApexBarrierBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexBarrierBonus,
                        v,
                        timing,
                        source,
                        "ApexBarrierBonus",
                    );
                }
                AbilityEffect::IsolyticDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDamageBonus",
                    );
                }
                AbilityEffect::IsolyticDefenseBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDefenseBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDefenseBonus",
                    );
                }
                AbilityEffect::IsolyticCascadeDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticCascadeDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticCascadeDamageBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBypassFraction(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBypass,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBypassFraction",
                    );
                }
                AbilityEffect::AttackerShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::AttackerShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "AttackerShieldMitigationBonus",
                    );
                }
                AbilityEffect::MitigationAdditive(_)
                | AbilityEffect::BaseMitigationStatsAdd(_)
                | AbilityEffect::BaseArmorPiercingAdd(_)
                | AbilityEffect::BaseArmorPiercingPerCrewHealth(_)
                | AbilityEffect::BaseMitigationStatsPerCrewHealth(_)
                | AbilityEffect::CrewStatScaledDeferred { .. }
                | AbilityEffect::ReactiveDefenseDelta { .. }
                | AbilityEffect::PreAllDefenseAdd { .. }
                | AbilityEffect::PreAllPiercingAdd { .. }
                | AbilityEffect::OnHitPreAllPiercingAdd { .. }
                | AbilityEffect::FlatWeaponDamagePreCrit { .. }
                | AbilityEffect::HostileBasePiercingStatsReduction(_)
                | AbilityEffect::HostileBaseDefenseStatsReduction(_)
                | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(_)
                | AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                | AbilityEffect::ChanceAttackerShieldMitigationBonus { .. }
                | AbilityEffect::HostileAllDefensesFlatSub { .. }
                | AbilityEffect::OnHitHostileAllDefensesFlatSub(_)
                | AbilityEffect::FlatShotsBonus(_)
                | AbilityEffect::BasePiercingStatsBonus(_)
                | AbilityEffect::BaseArmorPiercingBonus(_)
                | AbilityEffect::BaseShieldPiercingBonus(_)
                | AbilityEffect::BaseAccuracyBonus(_)
                | AbilityEffect::CumulativeBaseAccuracyBonus(_)
                | AbilityEffect::BaseDodgeBonus(_)
                | AbilityEffect::CumulativeHostileBaseDodgeReduction(_)
                | AbilityEffect::HostileIsolyticDamageReduction(_)
                | AbilityEffect::TimedFlatShotsBonus { .. }
                | AbilityEffect::TimedMorale { .. }
                | AbilityEffect::OnHitBaseArmorPiercingBonus(_)
                | AbilityEffect::CumulativeBasePiercingStatsBonus(_)
                | AbilityEffect::HostileBaseArmorPiercingReduction(_)
                | AbilityEffect::DefenderShieldDrainFlat(_)
                | AbilityEffect::OnHitDefenderShieldDrainFlat(_)
                | AbilityEffect::DefenderHullMaxDrainPerRound(_)
                | AbilityEffect::BaseArmorBonus(_)
                | AbilityEffect::BaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceBaseMitigationStatsBonus { .. }
                | AbilityEffect::CumulativeBaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceShieldRegenMaxFraction { .. } => {}
                AbilityEffect::DodgeBonus(_) => {}
                AbilityEffect::OnKillHullRegen(_) => {}
                AbilityEffect::HostileCritDamageReduction { .. }
                | AbilityEffect::HostileLethalEndOfRound { .. }
                | AbilityEffect::HostileKemociteWeaponry { .. }
                | AbilityEffect::HostileDenticleBladeHeavyArtillery { .. }
                | AbilityEffect::HostileCounterStatDebuff { .. }
                | AbilityEffect::DefenderShieldDrainPerRound { .. }
                | AbilityEffect::HostileHyperthermicDecay { .. }
                | AbilityEffect::HostileDefenderMitigationMultiplier { .. }
                | AbilityEffect::HostileFinalDamageReduction { .. }
                | AbilityEffect::HostileCritDamageFloorBonus(_)
                | AbilityEffect::HostileEngagementDefensiveBonus(_)
                | AbilityEffect::BreachCumulativeCritChancePerHit(_)
                | AbilityEffect::BreachCumulativeCritDamagePerCrit(_)
                | AbilityEffect::HostileIsolyticVulnerability
                | AbilityEffect::HostileNegatesStandardDamage
                | AbilityEffect::HostileShieldRestoreOnDeplete
                | AbilityEffect::HostilePolaronDamageBonus { .. }
                | AbilityEffect::HostileLethalIfAttackerOfficer { .. }
                | AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer
                | AbilityEffect::CritMitigationRating(_)
                | AbilityEffect::InfusionCapacitors(_)
                | AbilityEffect::InfusionCapacitorSpike(_)
                | AbilityEffect::InfusionMitigation(_)
                | AbilityEffect::PolaronMitigation(_)
                | AbilityEffect::PolaronMitigationMultiplier(_)
                | AbilityEffect::HostileLethalUnlessAttackerFaction { .. }
                | AbilityEffect::HostileLethalCombatBegin { .. }
                | AbilityEffect::HostileSelfMorale { .. }
                | AbilityEffect::HostileEngagementRoundLimit { .. }
                | AbilityEffect::HostileAttackerShieldMitigationZero
                | AbilityEffect::HostileShieldDamageRouting { .. }
                | AbilityEffect::HostileFullRegenUnlessAttackerShip { .. }
                | AbilityEffect::ConquerorBorgBeamSuppression
                | AbilityEffect::DilithiumDestabilizationImmunity
                | AbilityEffect::BorgCuttingBeamSuppression
                | AbilityEffect::DefenderFireDelay { .. }
                | AbilityEffect::IncomingShotDeflection(_)
                | AbilityEffect::RandomDefenderState { .. }
                | AbilityEffect::OpponentCaptainManeuverMultiplier(_)
                | AbilityEffect::CaptainManeuverMultiplier(_)
                | AbilityEffect::BridgeAbilityEffectivenessBonus(_) => {}
                AbilityEffect::CritChanceBonus(_)
                | AbilityEffect::HostileCritChanceReduction(_)
                | AbilityEffect::TimedHostileCritChanceReduction { .. }
                | AbilityEffect::OpponentWeaponDamageReduction { .. }
                | AbilityEffect::UnsupportedOfficerEffect { .. } => {}
                AbilityEffect::CritDamageMultiplier(_)
                | AbilityEffect::BaseWeaponDamageBonus(_)
                | AbilityEffect::ComponentBaseWeaponDamageBonus(_)
                | AbilityEffect::BaseCritDamageBonus(_) => {}
                AbilityEffect::OnHitTimedBonus { .. }
                | AbilityEffect::DamageTakenCritStack { .. }
                | AbilityEffect::ReactiveDamageTaken { .. }
                | AbilityEffect::OnHitCritDamageStack { .. }
                | AbilityEffect::DefenderOnHitStack { .. } => {}
                AbilityEffect::DecayingAttackMultiplier {
                    initial,
                    decay_per_round,
                    floor,
                } => {
                    let r = round_index as f64;
                    let value = (initial - r * decay_per_round).max(floor);
                    self.trace_add_attack_phase_mod(
                        source,
                        timing,
                        "DecayingAttackMultiplier",
                        value - 1.0,
                    );
                }
                AbilityEffect::AccumulatingAttackMultiplier {
                    initial,
                    growth_per_round,
                    ceiling,
                } => {
                    let r = round_index as f64;
                    let value = (initial + r * growth_per_round).min(ceiling);
                    self.trace_add_attack_phase_mod(
                        source,
                        timing,
                        "AccumulatingAttackMultiplier",
                        value - 1.0,
                    );
                }
                AbilityEffect::CumulativeOpponentShieldMitigationDebuff { .. } => {}
                AbilityEffect::GalaxyAdditiveWeaponDamageGrowth { .. } => {}
                AbilityEffect::AccuracyBonus(_) => {}
            },
            // Same stacking rules as AttackPhase; evaluated once per sub-round end for carry into later weapons.
            TimingWindow::AfterSubround => match effect {
                AbilityEffect::AttackMultiplier(modifier) => {
                    self.trace_add_attack_phase_mod(source, timing, "AttackMultiplier", modifier);
                }
                AbilityEffect::HullHpMultiplier(_) | AbilityEffect::ShieldHpMultiplier(_) => {}
                AbilityEffect::PierceBonus(value) => {
                    let flat = value * base_attack * 0.5;
                    self.add_stack_flat_traced(
                        EffectStatKey::AttackPhaseDamage,
                        flat,
                        timing,
                        source,
                        "PierceBonus",
                    );
                }
                AbilityEffect::ProcAttackMultiplier { .. } => {}
                AbilityEffect::ProcPierceBonus { .. } => {}
                AbilityEffect::HostileCounterPierceMultiplier { .. } => {}
                AbilityEffect::Morale(_) => {}
                AbilityEffect::Assimilated { .. } => {}
                AbilityEffect::HullBreach { .. } => {}
                AbilityEffect::Burning { .. } => {}
                AbilityEffect::ShotsBonus { .. } => {}
                AbilityEffect::ShieldRegen(_) => {}
                AbilityEffect::HullRegen(_) => {}
                AbilityEffect::ShieldRegenMaxFraction(_) => {}
                AbilityEffect::HullRegenMaxFraction(_) => {}
                AbilityEffect::HullRegenPrevRoundFraction(_) => {}
                AbilityEffect::ShieldRegenPrevRoundFraction(_) => {}
                AbilityEffect::ApexShredBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexShredBonus,
                        v,
                        timing,
                        source,
                        "ApexShredBonus",
                    );
                }
                AbilityEffect::ApexBarrierBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexBarrierBonus,
                        v,
                        timing,
                        source,
                        "ApexBarrierBonus",
                    );
                }
                AbilityEffect::IsolyticDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDamageBonus",
                    );
                }
                AbilityEffect::IsolyticDefenseBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDefenseBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDefenseBonus",
                    );
                }
                AbilityEffect::IsolyticCascadeDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticCascadeDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticCascadeDamageBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBypassFraction(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBypass,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBypassFraction",
                    );
                }
                AbilityEffect::AttackerShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::AttackerShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "AttackerShieldMitigationBonus",
                    );
                }
                AbilityEffect::MitigationAdditive(_)
                | AbilityEffect::BaseMitigationStatsAdd(_)
                | AbilityEffect::BaseArmorPiercingAdd(_)
                | AbilityEffect::BaseArmorPiercingPerCrewHealth(_)
                | AbilityEffect::BaseMitigationStatsPerCrewHealth(_)
                | AbilityEffect::CrewStatScaledDeferred { .. }
                | AbilityEffect::ReactiveDefenseDelta { .. }
                | AbilityEffect::PreAllDefenseAdd { .. }
                | AbilityEffect::PreAllPiercingAdd { .. }
                | AbilityEffect::OnHitPreAllPiercingAdd { .. }
                | AbilityEffect::FlatWeaponDamagePreCrit { .. }
                | AbilityEffect::HostileBasePiercingStatsReduction(_)
                | AbilityEffect::HostileBaseDefenseStatsReduction(_)
                | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(_)
                | AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                | AbilityEffect::ChanceAttackerShieldMitigationBonus { .. }
                | AbilityEffect::HostileAllDefensesFlatSub { .. }
                | AbilityEffect::OnHitHostileAllDefensesFlatSub(_)
                | AbilityEffect::FlatShotsBonus(_)
                | AbilityEffect::BasePiercingStatsBonus(_)
                | AbilityEffect::BaseArmorPiercingBonus(_)
                | AbilityEffect::BaseShieldPiercingBonus(_)
                | AbilityEffect::BaseAccuracyBonus(_)
                | AbilityEffect::CumulativeBaseAccuracyBonus(_)
                | AbilityEffect::BaseDodgeBonus(_)
                | AbilityEffect::CumulativeHostileBaseDodgeReduction(_)
                | AbilityEffect::HostileIsolyticDamageReduction(_)
                | AbilityEffect::TimedFlatShotsBonus { .. }
                | AbilityEffect::TimedMorale { .. }
                | AbilityEffect::OnHitBaseArmorPiercingBonus(_)
                | AbilityEffect::CumulativeBasePiercingStatsBonus(_)
                | AbilityEffect::HostileBaseArmorPiercingReduction(_)
                | AbilityEffect::DefenderShieldDrainFlat(_)
                | AbilityEffect::OnHitDefenderShieldDrainFlat(_)
                | AbilityEffect::DefenderHullMaxDrainPerRound(_)
                | AbilityEffect::BaseArmorBonus(_)
                | AbilityEffect::BaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceBaseMitigationStatsBonus { .. }
                | AbilityEffect::CumulativeBaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceShieldRegenMaxFraction { .. } => {}
                AbilityEffect::DodgeBonus(_) => {}
                AbilityEffect::OnKillHullRegen(_) => {}
                AbilityEffect::HostileCritDamageReduction { .. }
                | AbilityEffect::HostileLethalEndOfRound { .. }
                | AbilityEffect::HostileKemociteWeaponry { .. }
                | AbilityEffect::HostileDenticleBladeHeavyArtillery { .. }
                | AbilityEffect::HostileCounterStatDebuff { .. }
                | AbilityEffect::DefenderShieldDrainPerRound { .. }
                | AbilityEffect::HostileHyperthermicDecay { .. }
                | AbilityEffect::HostileDefenderMitigationMultiplier { .. }
                | AbilityEffect::HostileFinalDamageReduction { .. }
                | AbilityEffect::HostileCritDamageFloorBonus(_)
                | AbilityEffect::HostileEngagementDefensiveBonus(_)
                | AbilityEffect::BreachCumulativeCritChancePerHit(_)
                | AbilityEffect::BreachCumulativeCritDamagePerCrit(_)
                | AbilityEffect::HostileIsolyticVulnerability
                | AbilityEffect::HostileNegatesStandardDamage
                | AbilityEffect::HostileShieldRestoreOnDeplete
                | AbilityEffect::HostilePolaronDamageBonus { .. }
                | AbilityEffect::HostileLethalIfAttackerOfficer { .. }
                | AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer
                | AbilityEffect::CritMitigationRating(_)
                | AbilityEffect::InfusionCapacitors(_)
                | AbilityEffect::InfusionCapacitorSpike(_)
                | AbilityEffect::InfusionMitigation(_)
                | AbilityEffect::PolaronMitigation(_)
                | AbilityEffect::PolaronMitigationMultiplier(_)
                | AbilityEffect::HostileLethalUnlessAttackerFaction { .. }
                | AbilityEffect::HostileLethalCombatBegin { .. }
                | AbilityEffect::HostileSelfMorale { .. }
                | AbilityEffect::HostileEngagementRoundLimit { .. }
                | AbilityEffect::HostileAttackerShieldMitigationZero
                | AbilityEffect::HostileShieldDamageRouting { .. }
                | AbilityEffect::HostileFullRegenUnlessAttackerShip { .. }
                | AbilityEffect::ConquerorBorgBeamSuppression
                | AbilityEffect::DilithiumDestabilizationImmunity
                | AbilityEffect::BorgCuttingBeamSuppression
                | AbilityEffect::DefenderFireDelay { .. }
                | AbilityEffect::IncomingShotDeflection(_)
                | AbilityEffect::RandomDefenderState { .. }
                | AbilityEffect::OpponentCaptainManeuverMultiplier(_)
                | AbilityEffect::CaptainManeuverMultiplier(_)
                | AbilityEffect::BridgeAbilityEffectivenessBonus(_) => {}
                AbilityEffect::CritChanceBonus(_)
                | AbilityEffect::HostileCritChanceReduction(_)
                | AbilityEffect::TimedHostileCritChanceReduction { .. }
                | AbilityEffect::OpponentWeaponDamageReduction { .. }
                | AbilityEffect::UnsupportedOfficerEffect { .. } => {}
                AbilityEffect::CritDamageMultiplier(_)
                | AbilityEffect::BaseWeaponDamageBonus(_)
                | AbilityEffect::ComponentBaseWeaponDamageBonus(_)
                | AbilityEffect::BaseCritDamageBonus(_) => {}
                AbilityEffect::OnHitTimedBonus { .. }
                | AbilityEffect::DamageTakenCritStack { .. }
                | AbilityEffect::ReactiveDamageTaken { .. }
                | AbilityEffect::OnHitCritDamageStack { .. }
                | AbilityEffect::DefenderOnHitStack { .. } => {}
                AbilityEffect::DecayingAttackMultiplier {
                    initial,
                    decay_per_round,
                    floor,
                } => {
                    let r = round_index as f64;
                    let value = (initial - r * decay_per_round).max(floor);
                    self.trace_add_attack_phase_mod(
                        source,
                        timing,
                        "DecayingAttackMultiplier",
                        value - 1.0,
                    );
                }
                AbilityEffect::AccumulatingAttackMultiplier {
                    initial,
                    growth_per_round,
                    ceiling,
                } => {
                    let r = round_index as f64;
                    let value = (initial + r * growth_per_round).min(ceiling);
                    self.trace_add_attack_phase_mod(
                        source,
                        timing,
                        "AccumulatingAttackMultiplier",
                        value - 1.0,
                    );
                }
                AbilityEffect::CumulativeOpponentShieldMitigationDebuff { .. } => {}
                AbilityEffect::GalaxyAdditiveWeaponDamageGrowth { .. } => {}
                AbilityEffect::AccuracyBonus(_) => {}
            },
            TimingWindow::DefensePhase => match effect {
                AbilityEffect::AttackMultiplier(modifier) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::DefenseMitigationBonus,
                        modifier,
                        timing,
                        source,
                        "AttackMultiplier",
                    );
                }
                AbilityEffect::HullHpMultiplier(_) | AbilityEffect::ShieldHpMultiplier(_) => {}
                AbilityEffect::PierceBonus(value) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::DefenseMitigationBonus,
                        value,
                        timing,
                        source,
                        "PierceBonus",
                    );
                }
                AbilityEffect::ProcAttackMultiplier { .. } => {}
                AbilityEffect::ProcPierceBonus { .. } => {}
                AbilityEffect::HostileCounterPierceMultiplier { .. } => {}
                AbilityEffect::Morale(_) => {}
                AbilityEffect::Assimilated { .. } => {}
                AbilityEffect::HullBreach { .. } => {}
                AbilityEffect::Burning { .. } => {}
                AbilityEffect::ShotsBonus { .. } => {}
                AbilityEffect::ShieldRegen(_) => {}
                AbilityEffect::HullRegen(_) => {}
                AbilityEffect::ShieldRegenMaxFraction(_) => {}
                AbilityEffect::HullRegenMaxFraction(_) => {}
                AbilityEffect::HullRegenPrevRoundFraction(_) => {}
                AbilityEffect::ShieldRegenPrevRoundFraction(_) => {}
                AbilityEffect::ApexShredBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexShredBonus,
                        v,
                        timing,
                        source,
                        "ApexShredBonus",
                    );
                }
                AbilityEffect::ApexBarrierBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexBarrierBonus,
                        v,
                        timing,
                        source,
                        "ApexBarrierBonus",
                    );
                }
                AbilityEffect::IsolyticDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDamageBonus",
                    );
                }
                AbilityEffect::IsolyticDefenseBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDefenseBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDefenseBonus",
                    );
                }
                AbilityEffect::IsolyticCascadeDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticCascadeDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticCascadeDamageBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBypassFraction(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBypass,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBypassFraction",
                    );
                }
                AbilityEffect::AttackerShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::AttackerShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "AttackerShieldMitigationBonus",
                    );
                }
                AbilityEffect::OnKillHullRegen(_) => {}
                AbilityEffect::HostileCritDamageReduction { .. }
                | AbilityEffect::HostileLethalEndOfRound { .. }
                | AbilityEffect::HostileKemociteWeaponry { .. }
                | AbilityEffect::HostileDenticleBladeHeavyArtillery { .. }
                | AbilityEffect::HostileCounterStatDebuff { .. }
                | AbilityEffect::DefenderShieldDrainPerRound { .. }
                | AbilityEffect::HostileHyperthermicDecay { .. }
                | AbilityEffect::HostileDefenderMitigationMultiplier { .. }
                | AbilityEffect::HostileFinalDamageReduction { .. }
                | AbilityEffect::HostileCritDamageFloorBonus(_)
                | AbilityEffect::HostileEngagementDefensiveBonus(_)
                | AbilityEffect::BreachCumulativeCritChancePerHit(_)
                | AbilityEffect::BreachCumulativeCritDamagePerCrit(_)
                | AbilityEffect::HostileIsolyticVulnerability
                | AbilityEffect::HostileNegatesStandardDamage
                | AbilityEffect::HostileShieldRestoreOnDeplete
                | AbilityEffect::HostilePolaronDamageBonus { .. }
                | AbilityEffect::HostileLethalIfAttackerOfficer { .. }
                | AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer
                | AbilityEffect::CritMitigationRating(_)
                | AbilityEffect::InfusionCapacitors(_)
                | AbilityEffect::InfusionCapacitorSpike(_)
                | AbilityEffect::InfusionMitigation(_)
                | AbilityEffect::PolaronMitigation(_)
                | AbilityEffect::PolaronMitigationMultiplier(_)
                | AbilityEffect::HostileLethalUnlessAttackerFaction { .. }
                | AbilityEffect::HostileLethalCombatBegin { .. }
                | AbilityEffect::HostileSelfMorale { .. }
                | AbilityEffect::HostileEngagementRoundLimit { .. }
                | AbilityEffect::HostileAttackerShieldMitigationZero
                | AbilityEffect::HostileShieldDamageRouting { .. }
                | AbilityEffect::HostileFullRegenUnlessAttackerShip { .. }
                | AbilityEffect::ConquerorBorgBeamSuppression
                | AbilityEffect::DilithiumDestabilizationImmunity
                | AbilityEffect::BorgCuttingBeamSuppression
                | AbilityEffect::DefenderFireDelay { .. }
                | AbilityEffect::IncomingShotDeflection(_)
                | AbilityEffect::RandomDefenderState { .. }
                | AbilityEffect::OpponentCaptainManeuverMultiplier(_)
                | AbilityEffect::CaptainManeuverMultiplier(_)
                | AbilityEffect::BridgeAbilityEffectivenessBonus(_) => {}
                AbilityEffect::CritChanceBonus(_)
                | AbilityEffect::HostileCritChanceReduction(_)
                | AbilityEffect::TimedHostileCritChanceReduction { .. }
                | AbilityEffect::OpponentWeaponDamageReduction { .. }
                | AbilityEffect::UnsupportedOfficerEffect { .. } => {}
                AbilityEffect::CritDamageMultiplier(_)
                | AbilityEffect::BaseWeaponDamageBonus(_)
                | AbilityEffect::ComponentBaseWeaponDamageBonus(_)
                | AbilityEffect::BaseCritDamageBonus(_) => {}
                AbilityEffect::OnHitTimedBonus { .. }
                | AbilityEffect::DamageTakenCritStack { .. }
                | AbilityEffect::ReactiveDamageTaken { .. }
                | AbilityEffect::OnHitCritDamageStack { .. }
                | AbilityEffect::DefenderOnHitStack { .. } => {}
                AbilityEffect::DecayingAttackMultiplier { .. }
                | AbilityEffect::AccumulatingAttackMultiplier { .. }
                | AbilityEffect::GalaxyAdditiveWeaponDamageGrowth { .. }
                | AbilityEffect::CumulativeOpponentShieldMitigationDebuff { .. }
                | AbilityEffect::MitigationAdditive(_)
                | AbilityEffect::BaseMitigationStatsAdd(_)
                | AbilityEffect::BaseArmorPiercingAdd(_)
                | AbilityEffect::BaseArmorPiercingPerCrewHealth(_)
                | AbilityEffect::BaseMitigationStatsPerCrewHealth(_)
                | AbilityEffect::CrewStatScaledDeferred { .. }
                | AbilityEffect::ReactiveDefenseDelta { .. }
                | AbilityEffect::PreAllDefenseAdd { .. }
                | AbilityEffect::PreAllPiercingAdd { .. }
                | AbilityEffect::OnHitPreAllPiercingAdd { .. }
                | AbilityEffect::FlatWeaponDamagePreCrit { .. }
                | AbilityEffect::HostileBasePiercingStatsReduction(_)
                | AbilityEffect::HostileBaseDefenseStatsReduction(_)
                | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(_)
                | AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                | AbilityEffect::ChanceAttackerShieldMitigationBonus { .. }
                | AbilityEffect::HostileAllDefensesFlatSub { .. }
                | AbilityEffect::OnHitHostileAllDefensesFlatSub(_)
                | AbilityEffect::FlatShotsBonus(_)
                | AbilityEffect::BasePiercingStatsBonus(_)
                | AbilityEffect::BaseArmorPiercingBonus(_)
                | AbilityEffect::BaseShieldPiercingBonus(_)
                | AbilityEffect::BaseAccuracyBonus(_)
                | AbilityEffect::CumulativeBaseAccuracyBonus(_)
                | AbilityEffect::BaseDodgeBonus(_)
                | AbilityEffect::CumulativeHostileBaseDodgeReduction(_)
                | AbilityEffect::HostileIsolyticDamageReduction(_)
                | AbilityEffect::TimedFlatShotsBonus { .. }
                | AbilityEffect::TimedMorale { .. }
                | AbilityEffect::OnHitBaseArmorPiercingBonus(_)
                | AbilityEffect::CumulativeBasePiercingStatsBonus(_)
                | AbilityEffect::HostileBaseArmorPiercingReduction(_)
                | AbilityEffect::DefenderShieldDrainFlat(_)
                | AbilityEffect::OnHitDefenderShieldDrainFlat(_)
                | AbilityEffect::DefenderHullMaxDrainPerRound(_)
                | AbilityEffect::BaseArmorBonus(_)
                | AbilityEffect::BaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceBaseMitigationStatsBonus { .. }
                | AbilityEffect::CumulativeBaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceShieldRegenMaxFraction { .. }
                | AbilityEffect::DodgeBonus(_)
                | AbilityEffect::AccuracyBonus(_) => {}
            },
            // Resolved in the engine only after all weapon sub-rounds for the same round
            // (`engine.rs`: RoundEnd is merged into `phase_effects_round` post-weapon-loop).
            TimingWindow::RoundEnd => match effect {
                AbilityEffect::AttackMultiplier(modifier) => {
                    self.trace_add_round_end_mod(source, timing, "AttackMultiplier", modifier);
                }
                AbilityEffect::HullHpMultiplier(_) | AbilityEffect::ShieldHpMultiplier(_) => {}
                AbilityEffect::PierceBonus(value) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::RoundEndDamage,
                        value,
                        timing,
                        source,
                        "PierceBonus",
                    );
                }
                AbilityEffect::ProcAttackMultiplier { .. } => {}
                AbilityEffect::ProcPierceBonus { .. } => {}
                AbilityEffect::HostileCounterPierceMultiplier { .. } => {}
                AbilityEffect::Morale(_) => {}
                AbilityEffect::Assimilated { .. } => {}
                AbilityEffect::HullBreach { .. } => {}
                AbilityEffect::Burning { .. } => {}
                AbilityEffect::ShotsBonus { .. } => {}
                AbilityEffect::ShieldRegen(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldRegen,
                        v,
                        timing,
                        source,
                        "ShieldRegen",
                    );
                }
                AbilityEffect::ShieldRegenMaxFraction(f) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldRegenMaxFraction,
                        f,
                        timing,
                        source,
                        "ShieldRegenMaxFraction",
                    );
                }
                AbilityEffect::HullRegen(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::HullRegen,
                        v,
                        timing,
                        source,
                        "HullRegen",
                    );
                }
                AbilityEffect::HullRegenMaxFraction(f) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::HullRegenMaxFraction,
                        f,
                        timing,
                        source,
                        "HullRegenMaxFraction",
                    );
                }
                AbilityEffect::HullRegenPrevRoundFraction(_) => {}
                AbilityEffect::ShieldRegenPrevRoundFraction(_) => {}
                AbilityEffect::ApexShredBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexShredBonus,
                        v,
                        timing,
                        source,
                        "ApexShredBonus",
                    );
                }
                AbilityEffect::ApexBarrierBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexBarrierBonus,
                        v,
                        timing,
                        source,
                        "ApexBarrierBonus",
                    );
                }
                AbilityEffect::IsolyticDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDamageBonus",
                    );
                }
                AbilityEffect::IsolyticDefenseBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDefenseBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDefenseBonus",
                    );
                }
                AbilityEffect::IsolyticCascadeDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticCascadeDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticCascadeDamageBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBypassFraction(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBypass,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBypassFraction",
                    );
                }
                AbilityEffect::AttackerShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::AttackerShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "AttackerShieldMitigationBonus",
                    );
                }
                AbilityEffect::MitigationAdditive(_)
                | AbilityEffect::BaseMitigationStatsAdd(_)
                | AbilityEffect::BaseArmorPiercingAdd(_)
                | AbilityEffect::BaseArmorPiercingPerCrewHealth(_)
                | AbilityEffect::BaseMitigationStatsPerCrewHealth(_)
                | AbilityEffect::CrewStatScaledDeferred { .. }
                | AbilityEffect::ReactiveDefenseDelta { .. }
                | AbilityEffect::PreAllDefenseAdd { .. }
                | AbilityEffect::PreAllPiercingAdd { .. }
                | AbilityEffect::OnHitPreAllPiercingAdd { .. }
                | AbilityEffect::FlatWeaponDamagePreCrit { .. }
                | AbilityEffect::HostileBasePiercingStatsReduction(_)
                | AbilityEffect::HostileBaseDefenseStatsReduction(_)
                | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(_)
                | AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                | AbilityEffect::ChanceAttackerShieldMitigationBonus { .. }
                | AbilityEffect::HostileAllDefensesFlatSub { .. }
                | AbilityEffect::OnHitHostileAllDefensesFlatSub(_)
                | AbilityEffect::FlatShotsBonus(_)
                | AbilityEffect::BasePiercingStatsBonus(_)
                | AbilityEffect::BaseArmorPiercingBonus(_)
                | AbilityEffect::BaseShieldPiercingBonus(_)
                | AbilityEffect::BaseAccuracyBonus(_)
                | AbilityEffect::CumulativeBaseAccuracyBonus(_)
                | AbilityEffect::BaseDodgeBonus(_)
                | AbilityEffect::CumulativeHostileBaseDodgeReduction(_)
                | AbilityEffect::HostileIsolyticDamageReduction(_)
                | AbilityEffect::TimedFlatShotsBonus { .. }
                | AbilityEffect::TimedMorale { .. }
                | AbilityEffect::OnHitBaseArmorPiercingBonus(_)
                | AbilityEffect::CumulativeBasePiercingStatsBonus(_)
                | AbilityEffect::HostileBaseArmorPiercingReduction(_)
                | AbilityEffect::DefenderShieldDrainFlat(_)
                | AbilityEffect::OnHitDefenderShieldDrainFlat(_)
                | AbilityEffect::DefenderHullMaxDrainPerRound(_)
                | AbilityEffect::BaseArmorBonus(_)
                | AbilityEffect::BaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceBaseMitigationStatsBonus { .. }
                | AbilityEffect::CumulativeBaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceShieldRegenMaxFraction { .. } => {}
                AbilityEffect::DodgeBonus(_) => {}
                AbilityEffect::OnKillHullRegen(_) => {}
                AbilityEffect::HostileCritDamageReduction { .. }
                | AbilityEffect::HostileLethalEndOfRound { .. }
                | AbilityEffect::HostileKemociteWeaponry { .. }
                | AbilityEffect::HostileDenticleBladeHeavyArtillery { .. }
                | AbilityEffect::HostileCounterStatDebuff { .. }
                | AbilityEffect::DefenderShieldDrainPerRound { .. }
                | AbilityEffect::HostileHyperthermicDecay { .. }
                | AbilityEffect::HostileDefenderMitigationMultiplier { .. }
                | AbilityEffect::HostileFinalDamageReduction { .. }
                | AbilityEffect::HostileCritDamageFloorBonus(_)
                | AbilityEffect::HostileEngagementDefensiveBonus(_)
                | AbilityEffect::BreachCumulativeCritChancePerHit(_)
                | AbilityEffect::BreachCumulativeCritDamagePerCrit(_)
                | AbilityEffect::HostileIsolyticVulnerability
                | AbilityEffect::HostileNegatesStandardDamage
                | AbilityEffect::HostileShieldRestoreOnDeplete
                | AbilityEffect::HostilePolaronDamageBonus { .. }
                | AbilityEffect::HostileLethalIfAttackerOfficer { .. }
                | AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer
                | AbilityEffect::CritMitigationRating(_)
                | AbilityEffect::InfusionCapacitors(_)
                | AbilityEffect::InfusionCapacitorSpike(_)
                | AbilityEffect::InfusionMitigation(_)
                | AbilityEffect::PolaronMitigation(_)
                | AbilityEffect::PolaronMitigationMultiplier(_)
                | AbilityEffect::HostileLethalUnlessAttackerFaction { .. }
                | AbilityEffect::HostileLethalCombatBegin { .. }
                | AbilityEffect::HostileSelfMorale { .. }
                | AbilityEffect::HostileEngagementRoundLimit { .. }
                | AbilityEffect::HostileAttackerShieldMitigationZero
                | AbilityEffect::HostileShieldDamageRouting { .. }
                | AbilityEffect::HostileFullRegenUnlessAttackerShip { .. }
                | AbilityEffect::ConquerorBorgBeamSuppression
                | AbilityEffect::DilithiumDestabilizationImmunity
                | AbilityEffect::BorgCuttingBeamSuppression
                | AbilityEffect::DefenderFireDelay { .. }
                | AbilityEffect::IncomingShotDeflection(_)
                | AbilityEffect::RandomDefenderState { .. }
                | AbilityEffect::OpponentCaptainManeuverMultiplier(_)
                | AbilityEffect::CaptainManeuverMultiplier(_)
                | AbilityEffect::BridgeAbilityEffectivenessBonus(_) => {}
                AbilityEffect::CritChanceBonus(_)
                | AbilityEffect::HostileCritChanceReduction(_)
                | AbilityEffect::TimedHostileCritChanceReduction { .. }
                | AbilityEffect::OpponentWeaponDamageReduction { .. }
                | AbilityEffect::UnsupportedOfficerEffect { .. } => {}
                AbilityEffect::CritDamageMultiplier(_)
                | AbilityEffect::BaseWeaponDamageBonus(_)
                | AbilityEffect::ComponentBaseWeaponDamageBonus(_)
                | AbilityEffect::BaseCritDamageBonus(_) => {}
                AbilityEffect::OnHitTimedBonus { .. }
                | AbilityEffect::DamageTakenCritStack { .. }
                | AbilityEffect::ReactiveDamageTaken { .. }
                | AbilityEffect::OnHitCritDamageStack { .. }
                | AbilityEffect::DefenderOnHitStack { .. } => {}
                AbilityEffect::DecayingAttackMultiplier {
                    initial,
                    decay_per_round,
                    floor,
                } => {
                    let r = round_index as f64;
                    let value = (initial - r * decay_per_round).max(floor);
                    self.trace_add_round_end_mod(
                        source,
                        timing,
                        "DecayingAttackMultiplier",
                        value - 1.0,
                    );
                }
                AbilityEffect::AccumulatingAttackMultiplier {
                    initial,
                    growth_per_round,
                    ceiling,
                } => {
                    let r = round_index as f64;
                    let value = (initial + r * growth_per_round).min(ceiling);
                    self.trace_add_round_end_mod(
                        source,
                        timing,
                        "AccumulatingAttackMultiplier",
                        value - 1.0,
                    );
                }
                AbilityEffect::CumulativeOpponentShieldMitigationDebuff { .. } => {}
                AbilityEffect::GalaxyAdditiveWeaponDamageGrowth { .. } => {}
                AbilityEffect::AccuracyBonus(_) => {}
            },
            TimingWindow::ShieldBreak
            | TimingWindow::SelfShieldBreak
            | TimingWindow::Kill
            | TimingWindow::HullBreach
            | TimingWindow::ReceiveDamage
            | TimingWindow::CombatEnd => match effect {
                AbilityEffect::AttackMultiplier(modifier) => {
                    self.trace_add_pre_mod(source, timing, "AttackMultiplier", modifier);
                }
                AbilityEffect::HullHpMultiplier(f) => {
                    if f.is_finite() {
                        self.hull_hp_multiplier_sum += f;
                    }
                }
                AbilityEffect::ShieldHpMultiplier(f) => {
                    if f.is_finite() {
                        self.shield_hp_multiplier_sum += f;
                    }
                }
                AbilityEffect::PierceBonus(value) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::PreAttackPierceBonus,
                        value,
                        timing,
                        source,
                        "PierceBonus",
                    );
                }
                AbilityEffect::ProcAttackMultiplier { .. } => {}
                AbilityEffect::ProcPierceBonus { .. } => {}
                AbilityEffect::HostileCounterPierceMultiplier { .. } => {}
                AbilityEffect::Morale(_) => {}
                AbilityEffect::Assimilated { .. } => {}
                AbilityEffect::HullBreach { .. } => {}
                AbilityEffect::Burning { .. } => {}
                AbilityEffect::ShotsBonus { .. } => {}
                AbilityEffect::ShieldRegen(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldRegen,
                        v,
                        timing,
                        source,
                        "ShieldRegen",
                    );
                }
                AbilityEffect::ShieldRegenMaxFraction(f) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldRegenMaxFraction,
                        f,
                        timing,
                        source,
                        "ShieldRegenMaxFraction",
                    );
                }
                AbilityEffect::HullRegen(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::HullRegen,
                        v,
                        timing,
                        source,
                        "HullRegen",
                    );
                }
                AbilityEffect::HullRegenMaxFraction(f) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::HullRegenMaxFraction,
                        f,
                        timing,
                        source,
                        "HullRegenMaxFraction",
                    );
                }
                AbilityEffect::HullRegenPrevRoundFraction(_) => {}
                AbilityEffect::ShieldRegenPrevRoundFraction(_) => {}
                AbilityEffect::ApexShredBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexShredBonus,
                        v,
                        timing,
                        source,
                        "ApexShredBonus",
                    );
                }
                AbilityEffect::ApexBarrierBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ApexBarrierBonus,
                        v,
                        timing,
                        source,
                        "ApexBarrierBonus",
                    );
                }
                AbilityEffect::IsolyticDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDamageBonus",
                    );
                }
                AbilityEffect::IsolyticDefenseBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticDefenseBonus,
                        v,
                        timing,
                        source,
                        "IsolyticDefenseBonus",
                    );
                }
                AbilityEffect::IsolyticCascadeDamageBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::IsolyticCascadeDamageBonus,
                        v,
                        timing,
                        source,
                        "IsolyticCascadeDamageBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBonus",
                    );
                }
                AbilityEffect::ShieldMitigationBypassFraction(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::ShieldMitigationBypass,
                        v,
                        timing,
                        source,
                        "ShieldMitigationBypassFraction",
                    );
                }
                AbilityEffect::AttackerShieldMitigationBonus(v) => {
                    self.add_stack_flat_traced(
                        EffectStatKey::AttackerShieldMitigationBonus,
                        v,
                        timing,
                        source,
                        "AttackerShieldMitigationBonus",
                    );
                }
                AbilityEffect::MitigationAdditive(_)
                | AbilityEffect::BaseMitigationStatsAdd(_)
                | AbilityEffect::BaseArmorPiercingAdd(_)
                | AbilityEffect::BaseArmorPiercingPerCrewHealth(_)
                | AbilityEffect::BaseMitigationStatsPerCrewHealth(_)
                | AbilityEffect::CrewStatScaledDeferred { .. }
                | AbilityEffect::ReactiveDefenseDelta { .. }
                | AbilityEffect::PreAllDefenseAdd { .. }
                | AbilityEffect::PreAllPiercingAdd { .. }
                | AbilityEffect::OnHitPreAllPiercingAdd { .. }
                | AbilityEffect::FlatWeaponDamagePreCrit { .. }
                | AbilityEffect::HostileBasePiercingStatsReduction(_)
                | AbilityEffect::HostileBaseDefenseStatsReduction(_)
                | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(_)
                | AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                | AbilityEffect::ChanceAttackerShieldMitigationBonus { .. }
                | AbilityEffect::HostileAllDefensesFlatSub { .. }
                | AbilityEffect::OnHitHostileAllDefensesFlatSub(_)
                | AbilityEffect::FlatShotsBonus(_)
                | AbilityEffect::BasePiercingStatsBonus(_)
                | AbilityEffect::BaseArmorPiercingBonus(_)
                | AbilityEffect::BaseShieldPiercingBonus(_)
                | AbilityEffect::BaseAccuracyBonus(_)
                | AbilityEffect::CumulativeBaseAccuracyBonus(_)
                | AbilityEffect::BaseDodgeBonus(_)
                | AbilityEffect::CumulativeHostileBaseDodgeReduction(_)
                | AbilityEffect::HostileIsolyticDamageReduction(_)
                | AbilityEffect::TimedFlatShotsBonus { .. }
                | AbilityEffect::TimedMorale { .. }
                | AbilityEffect::OnHitBaseArmorPiercingBonus(_)
                | AbilityEffect::CumulativeBasePiercingStatsBonus(_)
                | AbilityEffect::HostileBaseArmorPiercingReduction(_)
                | AbilityEffect::DefenderShieldDrainFlat(_)
                | AbilityEffect::OnHitDefenderShieldDrainFlat(_)
                | AbilityEffect::DefenderHullMaxDrainPerRound(_)
                | AbilityEffect::BaseArmorBonus(_)
                | AbilityEffect::BaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceBaseMitigationStatsBonus { .. }
                | AbilityEffect::CumulativeBaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceShieldRegenMaxFraction { .. } => {}
                AbilityEffect::DodgeBonus(_) => {}
                AbilityEffect::OnKillHullRegen(_) => {}
                AbilityEffect::HostileCritDamageReduction { .. }
                | AbilityEffect::HostileLethalEndOfRound { .. }
                | AbilityEffect::HostileKemociteWeaponry { .. }
                | AbilityEffect::HostileDenticleBladeHeavyArtillery { .. }
                | AbilityEffect::HostileCounterStatDebuff { .. }
                | AbilityEffect::DefenderShieldDrainPerRound { .. }
                | AbilityEffect::HostileHyperthermicDecay { .. }
                | AbilityEffect::HostileDefenderMitigationMultiplier { .. }
                | AbilityEffect::HostileFinalDamageReduction { .. }
                | AbilityEffect::HostileCritDamageFloorBonus(_)
                | AbilityEffect::HostileEngagementDefensiveBonus(_)
                | AbilityEffect::BreachCumulativeCritChancePerHit(_)
                | AbilityEffect::BreachCumulativeCritDamagePerCrit(_)
                | AbilityEffect::HostileIsolyticVulnerability
                | AbilityEffect::HostileNegatesStandardDamage
                | AbilityEffect::HostileShieldRestoreOnDeplete
                | AbilityEffect::HostilePolaronDamageBonus { .. }
                | AbilityEffect::HostileLethalIfAttackerOfficer { .. }
                | AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer
                | AbilityEffect::CritMitigationRating(_)
                | AbilityEffect::InfusionCapacitors(_)
                | AbilityEffect::InfusionCapacitorSpike(_)
                | AbilityEffect::InfusionMitigation(_)
                | AbilityEffect::PolaronMitigation(_)
                | AbilityEffect::PolaronMitigationMultiplier(_)
                | AbilityEffect::HostileLethalUnlessAttackerFaction { .. }
                | AbilityEffect::HostileLethalCombatBegin { .. }
                | AbilityEffect::HostileSelfMorale { .. }
                | AbilityEffect::HostileEngagementRoundLimit { .. }
                | AbilityEffect::HostileAttackerShieldMitigationZero
                | AbilityEffect::HostileShieldDamageRouting { .. }
                | AbilityEffect::HostileFullRegenUnlessAttackerShip { .. }
                | AbilityEffect::ConquerorBorgBeamSuppression
                | AbilityEffect::DilithiumDestabilizationImmunity
                | AbilityEffect::BorgCuttingBeamSuppression
                | AbilityEffect::DefenderFireDelay { .. }
                | AbilityEffect::IncomingShotDeflection(_)
                | AbilityEffect::RandomDefenderState { .. }
                | AbilityEffect::OpponentCaptainManeuverMultiplier(_)
                | AbilityEffect::CaptainManeuverMultiplier(_)
                | AbilityEffect::BridgeAbilityEffectivenessBonus(_) => {}
                AbilityEffect::CritChanceBonus(_)
                | AbilityEffect::HostileCritChanceReduction(_)
                | AbilityEffect::TimedHostileCritChanceReduction { .. }
                | AbilityEffect::OpponentWeaponDamageReduction { .. }
                | AbilityEffect::UnsupportedOfficerEffect { .. } => {}
                AbilityEffect::CritDamageMultiplier(_)
                | AbilityEffect::BaseWeaponDamageBonus(_)
                | AbilityEffect::ComponentBaseWeaponDamageBonus(_)
                | AbilityEffect::BaseCritDamageBonus(_) => {}
                AbilityEffect::OnHitTimedBonus { .. }
                | AbilityEffect::DamageTakenCritStack { .. }
                | AbilityEffect::ReactiveDamageTaken { .. }
                | AbilityEffect::OnHitCritDamageStack { .. }
                | AbilityEffect::DefenderOnHitStack { .. } => {}
                AbilityEffect::DecayingAttackMultiplier {
                    initial,
                    decay_per_round,
                    floor,
                } => {
                    let r = round_index as f64;
                    let value = (initial - r * decay_per_round).max(floor);
                    self.trace_add_pre_mod(source, timing, "DecayingAttackMultiplier", value - 1.0);
                }
                AbilityEffect::AccumulatingAttackMultiplier {
                    initial,
                    growth_per_round,
                    ceiling,
                } => {
                    let r = round_index as f64;
                    let value = (initial + r * growth_per_round).min(ceiling);
                    self.trace_add_pre_mod(
                        source,
                        timing,
                        "AccumulatingAttackMultiplier",
                        value - 1.0,
                    );
                }
                AbilityEffect::CumulativeOpponentShieldMitigationDebuff { .. } => {}
                AbilityEffect::GalaxyAdditiveWeaponDamageGrowth { .. } => {}
                AbilityEffect::AccuracyBonus(_) => {}
            },
        }
    }
}

pub(crate) fn sum_on_kill_hull_regen<'a>(
    effects: impl IntoIterator<Item = &'a ActiveAbilityEffect>,
    assimilated_active: bool,
) -> f64 {
    effects
        .into_iter()
        .filter_map(|e| {
            if let AbilityEffect::OnKillHullRegen(v) = scale_effect(e.effect, assimilated_active) {
                Some(v)
            } else {
                None
            }
        })
        .sum()
}

pub(crate) fn record_ability_activations<'a>(
    trace: &mut TraceCollector,
    round_index: u32,
    phase: &str,
    attacker: &Combatant,
    effects: impl IntoIterator<Item = &'a ActiveAbilityEffect>,
    assimilated_active: bool,
) {
    if !trace.is_enabled() {
        return;
    }
    for effect in effects {
        // Post-hit grants are logged only when the granting volley actually fired.
        if (phase != "after_hit" && matches!(effect.effect, AbilityEffect::OnHitTimedBonus { .. }))
            || (phase == "attack"
                && matches!(
                    effect.effect,
                    AbilityEffect::TimedHostileCritChanceReduction { .. }
                ))
            || (phase != "after_damage_taken"
                && matches!(
                    effect.effect,
                    AbilityEffect::DamageTakenCritStack { .. }
                        | AbilityEffect::ReactiveDamageTaken { .. }
                ))
        {
            continue;
        }
        let effectiveness_multiplier =
            if assimilated_active && !preserves_non_officer_research_value(effect) {
                ASSIMILATED_EFFECTIVENESS_MULTIPLIER
            } else {
                1.0
            };
        trace.record_if(|| CombatEvent {
            event_type: "ability_activation".to_string(),
            round_index,
            phase: phase.to_string(),
            source: EventSource {
                officer_id: Some(attacker.id.clone()),
                ship_ability_id: Some(effect.ability_name.clone()),
                ..EventSource::default()
            },
            weapon_index: None,
            values: Map::from_iter([
                ("boosted".to_string(), Value::Bool(effect.boosted)),
                (
                    "effectiveness_multiplier".to_string(),
                    Value::from(effectiveness_multiplier),
                ),
                ("assimilated".to_string(), Value::Bool(assimilated_active)),
            ]),
        });
    }
}

fn preserves_non_officer_research_value(effect: &ActiveAbilityEffect) -> bool {
    effect.ability_class == AbilityClass::ShipAbility
        && matches!(
            effect.effect,
            AbilityEffect::GalaxyAdditiveWeaponDamageGrowth { .. }
                | AbilityEffect::HostileBasePiercingStatsReduction(_)
                | AbilityEffect::HostileBaseDefenseStatsReduction(_)
                | AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                | AbilityEffect::HostileAllDefensesFlatSub { .. }
                | AbilityEffect::OnHitHostileAllDefensesFlatSub(_)
                | AbilityEffect::FlatShotsBonus(_)
                | AbilityEffect::BasePiercingStatsBonus(_)
                | AbilityEffect::BaseArmorPiercingBonus(_)
                | AbilityEffect::BaseShieldPiercingBonus(_)
                | AbilityEffect::BaseAccuracyBonus(_)
                | AbilityEffect::CumulativeBaseAccuracyBonus(_)
                | AbilityEffect::BaseDodgeBonus(_)
                | AbilityEffect::CumulativeHostileBaseDodgeReduction(_)
                | AbilityEffect::HostileIsolyticDamageReduction(_)
                | AbilityEffect::TimedFlatShotsBonus { .. }
                | AbilityEffect::TimedMorale { .. }
                | AbilityEffect::OnHitBaseArmorPiercingBonus(_)
                | AbilityEffect::CumulativeBasePiercingStatsBonus(_)
                | AbilityEffect::HostileBaseArmorPiercingReduction(_)
                | AbilityEffect::DefenderShieldDrainFlat(_)
                | AbilityEffect::OnHitDefenderShieldDrainFlat(_)
                | AbilityEffect::DefenderHullMaxDrainPerRound(_)
                | AbilityEffect::BaseArmorBonus(_)
                | AbilityEffect::BaseMitigationStatsBonus(_)
                | AbilityEffect::ChanceBaseMitigationStatsBonus { .. }
                | AbilityEffect::CumulativeBaseMitigationStatsBonus(_)
                | AbilityEffect::ShieldRegenMaxFraction(_)
                | AbilityEffect::BaseWeaponDamageBonus(_)
                | AbilityEffect::ComponentBaseWeaponDamageBonus(_)
                | AbilityEffect::BaseCritDamageBonus(_)
        )
}

/// Preserve source-backed research defense/repair values under officer-only
/// Assimilation. Other mechanic families keep their existing scaling behavior.
pub(crate) fn scale_active_effect(
    effect: &ActiveAbilityEffect,
    assimilated_active: bool,
) -> AbilityEffect {
    scale_effect(
        effect.effect,
        assimilated_active && !preserves_non_officer_research_value(effect),
    )
}

pub(crate) fn scale_effect(effect: AbilityEffect, assimilated_active: bool) -> AbilityEffect {
    if !assimilated_active {
        return effect;
    }

    match effect {
        AbilityEffect::AttackMultiplier(modifier) => {
            AbilityEffect::AttackMultiplier(modifier * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseCritDamageBonus(value) => {
            AbilityEffect::BaseCritDamageBonus(value * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseWeaponDamageBonus(value) => {
            AbilityEffect::BaseWeaponDamageBonus(value * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ComponentBaseWeaponDamageBonus(value) => {
            AbilityEffect::ComponentBaseWeaponDamageBonus(
                value * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            )
        }
        AbilityEffect::HullHpMultiplier(f) => {
            AbilityEffect::HullHpMultiplier(f * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ShieldHpMultiplier(f) => {
            AbilityEffect::ShieldHpMultiplier(f * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::PierceBonus(value) => {
            AbilityEffect::PierceBonus(value * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ProcAttackMultiplier { chance, multiplier } => {
            AbilityEffect::ProcAttackMultiplier {
                chance: chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                multiplier,
            }
        }
        AbilityEffect::ProcPierceBonus { chance, bonus } => AbilityEffect::ProcPierceBonus {
            chance: chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            bonus: bonus * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
        },
        AbilityEffect::Morale(chance) => {
            AbilityEffect::Morale(chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::TimedMorale {
            chance,
            duration_rounds,
        } => AbilityEffect::TimedMorale {
            chance: chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            duration_rounds,
        },
        AbilityEffect::Assimilated {
            chance,
            duration_rounds,
        } => AbilityEffect::Assimilated {
            chance: chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            duration_rounds,
        },
        AbilityEffect::HullBreach {
            chance,
            duration_rounds,
            requires_critical,
        } => AbilityEffect::HullBreach {
            chance: chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            duration_rounds,
            requires_critical,
        },
        AbilityEffect::Burning {
            chance,
            duration_rounds,
        } => AbilityEffect::Burning {
            chance: chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            duration_rounds,
        },
        AbilityEffect::ApexShredBonus(v) => {
            AbilityEffect::ApexShredBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ApexBarrierBonus(v) => {
            AbilityEffect::ApexBarrierBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ShieldRegen(v) => {
            AbilityEffect::ShieldRegen(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ShieldRegenMaxFraction(f) => {
            AbilityEffect::ShieldRegenMaxFraction(f * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ChanceShieldRegenMaxFraction { chance, fraction } => {
            AbilityEffect::ChanceShieldRegenMaxFraction {
                chance: (chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER).clamp(0.0, 1.0),
                fraction,
            }
        }
        AbilityEffect::HullRegen(v) => {
            AbilityEffect::HullRegen(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::HullRegenMaxFraction(f) => {
            AbilityEffect::HullRegenMaxFraction(f * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::HullRegenPrevRoundFraction(f) => {
            AbilityEffect::HullRegenPrevRoundFraction(f * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ShieldRegenPrevRoundFraction(f) => {
            AbilityEffect::ShieldRegenPrevRoundFraction(f * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::IsolyticDamageBonus(v) => {
            AbilityEffect::IsolyticDamageBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::IsolyticDefenseBonus(v) => {
            AbilityEffect::IsolyticDefenseBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::IsolyticCascadeDamageBonus(v) => {
            AbilityEffect::IsolyticCascadeDamageBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ShieldMitigationBonus(v) => {
            AbilityEffect::ShieldMitigationBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ShieldMitigationBypassFraction(v) => {
            AbilityEffect::ShieldMitigationBypassFraction(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::AttackerShieldMitigationBonus(v) => {
            AbilityEffect::AttackerShieldMitigationBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::OnKillHullRegen(v) => {
            AbilityEffect::OnKillHullRegen(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::DecayingAttackMultiplier {
            initial,
            decay_per_round,
            floor,
        } => AbilityEffect::DecayingAttackMultiplier {
            initial: 1.0 + (initial - 1.0) * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            decay_per_round,
            floor,
        },
        AbilityEffect::AccumulatingAttackMultiplier {
            initial,
            growth_per_round,
            ceiling,
        } => AbilityEffect::AccumulatingAttackMultiplier {
            initial: 1.0 + (initial - 1.0) * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            growth_per_round,
            ceiling,
        },
        AbilityEffect::GalaxyAdditiveWeaponDamageGrowth {
            growth_per_round,
            ceiling,
        } => AbilityEffect::GalaxyAdditiveWeaponDamageGrowth {
            growth_per_round: growth_per_round * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            ceiling,
        },
        AbilityEffect::ShotsBonus {
            chance,
            bonus_pct,
            duration_rounds,
        } => AbilityEffect::ShotsBonus {
            chance: chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            bonus_pct: bonus_pct * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            duration_rounds,
        },
        AbilityEffect::FlatShotsBonus(v) => {
            AbilityEffect::FlatShotsBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::TimedFlatShotsBonus {
            chance,
            shots,
            duration_rounds,
        } => AbilityEffect::TimedFlatShotsBonus {
            chance: chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            shots: shots * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            duration_rounds,
        },
        AbilityEffect::CritChanceBonus(v) => {
            AbilityEffect::CritChanceBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::HostileCritChanceReduction(v) => {
            AbilityEffect::HostileCritChanceReduction(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::TimedHostileCritChanceReduction {
            reduction,
            duration_rounds,
            cumulative,
        } => AbilityEffect::TimedHostileCritChanceReduction {
            reduction: reduction * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            duration_rounds,
            cumulative,
        },
        AbilityEffect::OpponentWeaponDamageReduction {
            reduction,
            cumulative,
        } => AbilityEffect::OpponentWeaponDamageReduction {
            reduction: reduction * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            cumulative,
        },
        AbilityEffect::UnsupportedOfficerEffect {
            coefficient,
            chance,
        } => AbilityEffect::UnsupportedOfficerEffect {
            coefficient: coefficient * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            chance: chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
        },
        AbilityEffect::DamageTakenCritStack {
            amount,
            duration_rounds,
            reduce_opponent,
        } => AbilityEffect::DamageTakenCritStack {
            amount: amount * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            duration_rounds,
            reduce_opponent,
        },
        AbilityEffect::ReactiveDamageTaken {
            trigger,
            kind,
            chance,
            duration_rounds,
        } => {
            use crate::combat::abilities::ReactiveDamageTakenKind;
            let (scaled_kind, scaled_chance) = match kind {
                ReactiveDamageTakenKind::CritChanceBonus(v) => (
                    ReactiveDamageTakenKind::CritChanceBonus(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::BaseCritDamageBonus(v) => (
                    ReactiveDamageTakenKind::BaseCritDamageBonus(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::AttackerShieldMitigationBonus(v) => (
                    ReactiveDamageTakenKind::AttackerShieldMitigationBonus(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::BaseWeaponDamageBonus(v) => (
                    ReactiveDamageTakenKind::BaseWeaponDamageBonus(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::OpponentWeaponDamageReduction(v) => (
                    ReactiveDamageTakenKind::OpponentWeaponDamageReduction(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::HostileCritChanceReduction(v) => (
                    ReactiveDamageTakenKind::HostileCritChanceReduction(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::ApexBarrierFlatBonus(v) => (
                    ReactiveDamageTakenKind::ApexBarrierFlatBonus(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::ApexBarrierMultiplierBonus(v) => (
                    ReactiveDamageTakenKind::ApexBarrierMultiplierBonus(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::DrainOpponentShieldFlat(v) => (
                    ReactiveDamageTakenKind::DrainOpponentShieldFlat(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::PreAllAllDefensesAdd(v) => (
                    ReactiveDamageTakenKind::PreAllAllDefensesAdd(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::PreAllAllPiercingAdd(v) => (
                    ReactiveDamageTakenKind::PreAllAllPiercingAdd(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::BridgeOfficerDefenseFlat(v) => (
                    ReactiveDamageTakenKind::BridgeOfficerDefenseFlat(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::BaseDodgeBonus(v) => (
                    ReactiveDamageTakenKind::BaseDodgeBonus(
                        v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    ),
                    chance,
                ),
                ReactiveDamageTakenKind::ApplyDefenderBurning
                | ReactiveDamageTakenKind::ApplyDefenderHullBreach
                | ReactiveDamageTakenKind::ApplyAttackerMorale => {
                    (kind, chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
                }
            };
            AbilityEffect::ReactiveDamageTaken {
                trigger,
                kind: scaled_kind,
                chance: scaled_chance,
                duration_rounds,
            }
        }
        AbilityEffect::CritDamageMultiplier(m) => AbilityEffect::CritDamageMultiplier(
            1.0 + (m - 1.0) * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
        ),
        // Mirrors CritDamageMultiplier: the additive stack bonus scales by assimilated effectiveness.
        AbilityEffect::OnHitTimedBonus {
            crit_chance,
            cascade_damage,
            duration_rounds,
        } => AbilityEffect::OnHitTimedBonus {
            crit_chance: crit_chance * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            cascade_damage: cascade_damage * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            duration_rounds,
        },
        AbilityEffect::OnHitCritDamageStack {
            bonus,
            duration_rounds,
        } => AbilityEffect::OnHitCritDamageStack {
            bonus: bonus * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            duration_rounds,
        },
        // Hostile defender seats: not scaled by player assimilation.
        AbilityEffect::DefenderOnHitStack { .. } => effect,
        AbilityEffect::MitigationAdditive(v) => {
            AbilityEffect::MitigationAdditive(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseMitigationStatsAdd(v) => {
            AbilityEffect::BaseMitigationStatsAdd(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseArmorPiercingAdd(v) => {
            AbilityEffect::BaseArmorPiercingAdd(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseArmorPiercingPerCrewHealth(v) => {
            AbilityEffect::BaseArmorPiercingPerCrewHealth(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseMitigationStatsPerCrewHealth(v) => {
            AbilityEffect::BaseMitigationStatsPerCrewHealth(
                v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            )
        }
        AbilityEffect::CrewStatScaledDeferred {
            target,
            axis,
            coefficient,
            chance,
            cumulative,
            duration_rounds,
            reactive_trigger,
            on_hit,
        } => AbilityEffect::CrewStatScaledDeferred {
            target,
            axis,
            coefficient: coefficient * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            chance,
            cumulative,
            duration_rounds,
            reactive_trigger,
            on_hit,
        },
        AbilityEffect::ReactiveDefenseDelta {
            target,
            coefficient,
            cumulative,
            on_hit,
        } => AbilityEffect::ReactiveDefenseDelta {
            target,
            coefficient: coefficient * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            cumulative,
            on_hit,
        },
        AbilityEffect::PreAllDefenseAdd {
            armor,
            shield_deflection,
            dodge,
            cumulative,
        } => AbilityEffect::PreAllDefenseAdd {
            armor: armor * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            shield_deflection: shield_deflection * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            dodge: dodge * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            cumulative,
        },
        AbilityEffect::PreAllPiercingAdd {
            armor_piercing,
            shield_piercing,
            accuracy,
            cumulative,
        } => AbilityEffect::PreAllPiercingAdd {
            armor_piercing: armor_piercing * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            shield_piercing: shield_piercing * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            accuracy: accuracy * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            cumulative,
        },
        AbilityEffect::OnHitPreAllPiercingAdd {
            armor_piercing,
            shield_piercing,
            accuracy,
        } => AbilityEffect::OnHitPreAllPiercingAdd {
            armor_piercing: armor_piercing * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            shield_piercing: shield_piercing * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            accuracy: accuracy * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
        },
        AbilityEffect::FlatWeaponDamagePreCrit {
            amount,
            chance,
            cumulative,
        } => AbilityEffect::FlatWeaponDamagePreCrit {
            amount: amount * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            chance,
            cumulative,
        },
        AbilityEffect::HostileBasePiercingStatsReduction(v) => {
            AbilityEffect::HostileBasePiercingStatsReduction(
                v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            )
        }
        AbilityEffect::BaseArmorBonus(v) => {
            AbilityEffect::BaseArmorBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseMitigationStatsBonus(v) => {
            AbilityEffect::BaseMitigationStatsBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::ChanceBaseMitigationStatsBonus { bonus, chance } => {
            AbilityEffect::ChanceBaseMitigationStatsBonus {
                bonus: bonus * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                chance,
            }
        }
        AbilityEffect::CumulativeBaseMitigationStatsBonus(v) => {
            AbilityEffect::CumulativeBaseMitigationStatsBonus(
                v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            )
        }
        AbilityEffect::HostileBaseDefenseStatsReduction(v) => {
            AbilityEffect::HostileBaseDefenseStatsReduction(
                v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            )
        }
        AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(v) => {
            AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(
                v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            )
        }
        AbilityEffect::ChanceHostileBaseDefenseStatsReduction { reduction, chance } => {
            AbilityEffect::ChanceHostileBaseDefenseStatsReduction {
                reduction: reduction * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                chance,
            }
        }
        AbilityEffect::ChanceAttackerShieldMitigationBonus {
            bonus,
            chance,
            duration_rounds,
        } => AbilityEffect::ChanceAttackerShieldMitigationBonus {
            bonus: bonus * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            chance,
            duration_rounds,
        },
        AbilityEffect::HostileAllDefensesFlatSub { amount, cumulative } => {
            AbilityEffect::HostileAllDefensesFlatSub {
                amount: amount * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                cumulative,
            }
        }
        AbilityEffect::OnHitHostileAllDefensesFlatSub(v) => {
            AbilityEffect::OnHitHostileAllDefensesFlatSub(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BasePiercingStatsBonus(v) => {
            AbilityEffect::BasePiercingStatsBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseArmorPiercingBonus(v) => {
            AbilityEffect::BaseArmorPiercingBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseShieldPiercingBonus(v) => {
            AbilityEffect::BaseShieldPiercingBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseAccuracyBonus(v) => {
            AbilityEffect::BaseAccuracyBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::CumulativeBaseAccuracyBonus(v) => {
            AbilityEffect::CumulativeBaseAccuracyBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::BaseDodgeBonus(v) => {
            AbilityEffect::BaseDodgeBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::CumulativeHostileBaseDodgeReduction(v) => {
            AbilityEffect::CumulativeHostileBaseDodgeReduction(
                v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            )
        }
        AbilityEffect::HostileIsolyticDamageReduction(v) => {
            AbilityEffect::HostileIsolyticDamageReduction(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::OnHitBaseArmorPiercingBonus(v) => {
            AbilityEffect::OnHitBaseArmorPiercingBonus(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::HostileBaseArmorPiercingReduction(v) => {
            AbilityEffect::HostileBaseArmorPiercingReduction(
                v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            )
        }
        AbilityEffect::DefenderShieldDrainFlat(v) => {
            AbilityEffect::DefenderShieldDrainFlat(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::OnHitDefenderShieldDrainFlat(v) => {
            AbilityEffect::OnHitDefenderShieldDrainFlat(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::DefenderHullMaxDrainPerRound(v) => {
            AbilityEffect::DefenderHullMaxDrainPerRound(
                (v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER).clamp(0.0, 1.0),
            )
        }
        AbilityEffect::CumulativeBasePiercingStatsBonus(v) => {
            AbilityEffect::CumulativeBasePiercingStatsBonus(
                v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
            )
        }
        AbilityEffect::HostileCritDamageReduction { .. } => effect,
        AbilityEffect::HostileLethalEndOfRound { .. }
        | AbilityEffect::HostileKemociteWeaponry { .. }
        | AbilityEffect::HostileDenticleBladeHeavyArtillery { .. } => effect,
        AbilityEffect::HostileCounterStatDebuff { .. } => effect,
        AbilityEffect::DefenderShieldDrainPerRound { .. }
        | AbilityEffect::HostileHyperthermicDecay { .. }
        | AbilityEffect::HostileDefenderMitigationMultiplier { .. }
        | AbilityEffect::HostileCounterPierceMultiplier { .. }
        | AbilityEffect::HostileFinalDamageReduction { .. }
        | AbilityEffect::HostileCritDamageFloorBonus(_) => effect,
        AbilityEffect::HostileEngagementDefensiveBonus(_) => effect,
        AbilityEffect::BreachCumulativeCritChancePerHit(_)
        | AbilityEffect::BreachCumulativeCritDamagePerCrit(_) => effect,
        AbilityEffect::CumulativeOpponentShieldMitigationDebuff { .. } => effect,
        AbilityEffect::CritMitigationRating(v) => {
            AbilityEffect::CritMitigationRating(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::InfusionCapacitors(v) => {
            AbilityEffect::InfusionCapacitors(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::InfusionCapacitorSpike(v) => {
            AbilityEffect::InfusionCapacitorSpike(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::InfusionMitigation(v) => {
            AbilityEffect::InfusionMitigation(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::PolaronMitigation(v) => {
            AbilityEffect::PolaronMitigation(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::PolaronMitigationMultiplier(v) => {
            AbilityEffect::PolaronMitigationMultiplier(v * ASSIMILATED_EFFECTIVENESS_MULTIPLIER)
        }
        AbilityEffect::HostileIsolyticVulnerability
        | AbilityEffect::HostileNegatesStandardDamage
        | AbilityEffect::HostileShieldRestoreOnDeplete
        | AbilityEffect::HostilePolaronDamageBonus { .. }
        | AbilityEffect::HostileLethalIfAttackerOfficer { .. }
        | AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer
        | AbilityEffect::HostileLethalUnlessAttackerFaction { .. }
        | AbilityEffect::HostileLethalCombatBegin { .. }
        | AbilityEffect::HostileSelfMorale { .. }
        | AbilityEffect::HostileEngagementRoundLimit { .. }
        | AbilityEffect::HostileAttackerShieldMitigationZero
        | AbilityEffect::HostileShieldDamageRouting { .. }
        | AbilityEffect::HostileFullRegenUnlessAttackerShip { .. }
        | AbilityEffect::ConquerorBorgBeamSuppression
        | AbilityEffect::DilithiumDestabilizationImmunity
        | AbilityEffect::BorgCuttingBeamSuppression => effect,
        AbilityEffect::DefenderFireDelay { .. } => effect,
        AbilityEffect::RandomDefenderState { .. } => effect,
        AbilityEffect::OpponentCaptainManeuverMultiplier(_)
        | AbilityEffect::CaptainManeuverMultiplier(_) => effect,
        AbilityEffect::BridgeAbilityEffectivenessBonus(_) => effect,
        AbilityEffect::AccuracyBonus(_) => effect,
        AbilityEffect::DodgeBonus(_) | AbilityEffect::IncomingShotDeflection(_) => effect,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::abilities::{ActiveAbilityEffect, TimingWindow};

    const ASSIM: f64 = ASSIMILATED_EFFECTIVENESS_MULTIPLIER; // 0.75

    fn make_active(effect: AbilityEffect) -> ActiveAbilityEffect {
        ActiveAbilityEffect {
            ability_class: AbilityClass::BridgeAbility,
            weapon_scope: Default::default(),
            ability_name: "test".into(),
            officer_id: None,
            effect,
            boosted: false,
            condition: None,
        }
    }

    #[test]
    fn research_defense_and_repair_preserve_values_under_assimilation() {
        for effect in [
            AbilityEffect::BaseMitigationStatsBonus(5.0),
            AbilityEffect::ShieldRegenMaxFraction(0.1),
        ] {
            let officer = make_active(effect);
            assert_eq!(
                scale_active_effect(&officer, true),
                scale_effect(effect, true)
            );
            let research = ActiveAbilityEffect {
                ability_class: AbilityClass::ShipAbility,
                ..officer
            };
            assert_eq!(scale_active_effect(&research, true), effect);
            if let AbilityEffect::ShieldRegenMaxFraction(fraction) = effect {
                let mut accumulator = EffectAccumulator::default();
                accumulator.add_effects(TimingWindow::RoundStart, &[research], 100.0, true, 1);
                assert_eq!(accumulator.composed_shield_regen_max_fraction(), fraction);
            }
        }
    }

    // ── scale_effect: identity when not assimilated ──

    #[test]
    fn scale_effect_no_assimilate_returns_unchanged() {
        let e = AbilityEffect::AttackMultiplier(0.4);
        let scaled = scale_effect(e, false);
        assert_eq!(scaled, AbilityEffect::AttackMultiplier(0.4));
    }

    // ── scale_effect: scalar variants × ASSIMILATED_EFFECTIVENESS_MULTIPLIER ──

    #[test]
    fn scale_attack_multiplier_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::AttackMultiplier(0.4), true);
        assert_eq!(scaled, AbilityEffect::AttackMultiplier(0.4 * ASSIM));
    }

    #[test]
    fn scale_pierce_bonus_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::PierceBonus(0.2), true);
        assert_eq!(scaled, AbilityEffect::PierceBonus(0.2 * ASSIM));
    }

    #[test]
    fn scale_morale_chance_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::Morale(0.8), true);
        assert_eq!(scaled, AbilityEffect::Morale(0.8 * ASSIM));
    }

    #[test]
    fn scale_apex_shred_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::ApexShredBonus(0.15), true);
        assert_eq!(scaled, AbilityEffect::ApexShredBonus(0.15 * ASSIM));
    }

    #[test]
    fn scale_apex_barrier_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::ApexBarrierBonus(1000.0), true);
        assert_eq!(scaled, AbilityEffect::ApexBarrierBonus(1000.0 * ASSIM));
    }

    #[test]
    fn scale_shield_regen_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::ShieldRegen(500.0), true);
        assert_eq!(scaled, AbilityEffect::ShieldRegen(500.0 * ASSIM));
    }

    #[test]
    fn scale_hull_regen_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::HullRegen(300.0), true);
        assert_eq!(scaled, AbilityEffect::HullRegen(300.0 * ASSIM));
    }

    #[test]
    fn scale_shield_regen_max_fraction_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::ShieldRegenMaxFraction(0.1), true);
        assert_eq!(scaled, AbilityEffect::ShieldRegenMaxFraction(0.1 * ASSIM));
    }

    #[test]
    fn scale_hull_regen_max_fraction_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::HullRegenMaxFraction(0.05), true);
        assert_eq!(scaled, AbilityEffect::HullRegenMaxFraction(0.05 * ASSIM));
    }

    #[test]
    fn scale_hull_regen_prev_round_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::HullRegenPrevRoundFraction(0.1), true);
        assert_eq!(
            scaled,
            AbilityEffect::HullRegenPrevRoundFraction(0.1 * ASSIM)
        );
    }

    #[test]
    fn scale_shield_regen_prev_round_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::ShieldRegenPrevRoundFraction(0.05), true);
        assert_eq!(
            scaled,
            AbilityEffect::ShieldRegenPrevRoundFraction(0.05 * ASSIM)
        );
    }

    #[test]
    fn scale_isolytic_damage_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::IsolyticDamageBonus(0.2), true);
        assert_eq!(scaled, AbilityEffect::IsolyticDamageBonus(0.2 * ASSIM));
    }

    #[test]
    fn scale_isolytic_defense_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::IsolyticDefenseBonus(0.15), true);
        assert_eq!(scaled, AbilityEffect::IsolyticDefenseBonus(0.15 * ASSIM));
    }

    #[test]
    fn scale_isolytic_cascade_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::IsolyticCascadeDamageBonus(0.1), true);
        assert_eq!(
            scaled,
            AbilityEffect::IsolyticCascadeDamageBonus(0.1 * ASSIM)
        );
    }

    #[test]
    fn scale_shield_mitigation_bonus_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::ShieldMitigationBonus(0.3), true);
        assert_eq!(scaled, AbilityEffect::ShieldMitigationBonus(0.3 * ASSIM));
    }

    #[test]
    fn scale_on_kill_hull_regen_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::OnKillHullRegen(1000.0), true);
        assert_eq!(scaled, AbilityEffect::OnKillHullRegen(1000.0 * ASSIM));
    }

    #[test]
    fn scale_mitigation_additive_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::MitigationAdditive(0.1), true);
        assert_eq!(scaled, AbilityEffect::MitigationAdditive(0.1 * ASSIM));
    }

    #[test]
    fn scale_crit_chance_bonus_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::CritChanceBonus(0.1), true);
        assert_eq!(scaled, AbilityEffect::CritChanceBonus(0.1 * ASSIM));
    }

    // ── scale_effect: chance-based variants ──

    #[test]
    fn scale_assimilated_chance_under_assimilate() {
        let scaled = scale_effect(
            AbilityEffect::Assimilated {
                chance: 0.5,
                duration_rounds: 3,
            },
            true,
        );
        assert_eq!(
            scaled,
            AbilityEffect::Assimilated {
                chance: 0.5 * ASSIM,
                duration_rounds: 3
            }
        );
    }

    #[test]
    fn scale_hull_breach_chance_under_assimilate() {
        let scaled = scale_effect(
            AbilityEffect::HullBreach {
                chance: 0.6,
                duration_rounds: 2,
                requires_critical: true,
            },
            true,
        );
        assert_eq!(
            scaled,
            AbilityEffect::HullBreach {
                chance: 0.6 * ASSIM,
                duration_rounds: 2,
                requires_critical: true
            }
        );
    }

    #[test]
    fn scale_burning_chance_under_assimilate() {
        let scaled = scale_effect(
            AbilityEffect::Burning {
                chance: 0.7,
                duration_rounds: 3,
            },
            true,
        );
        assert_eq!(
            scaled,
            AbilityEffect::Burning {
                chance: 0.7 * ASSIM,
                duration_rounds: 3
            }
        );
    }

    #[test]
    fn scale_shots_bonus_under_assimilate() {
        let scaled = scale_effect(
            AbilityEffect::ShotsBonus {
                chance: 1.0,
                bonus_pct: 0.2,
                duration_rounds: 5,
            },
            true,
        );
        assert_eq!(
            scaled,
            AbilityEffect::ShotsBonus {
                chance: 1.0 * ASSIM,
                bonus_pct: 0.2 * ASSIM,
                duration_rounds: 5
            }
        );
    }

    #[test]
    fn scale_proc_attack_multiplier_under_assimilate() {
        let scaled = scale_effect(
            AbilityEffect::ProcAttackMultiplier {
                chance: 0.4,
                multiplier: 1.5,
            },
            true,
        );
        assert_eq!(
            scaled,
            AbilityEffect::ProcAttackMultiplier {
                chance: 0.4 * ASSIM,
                multiplier: 1.5
            }
        );
    }

    #[test]
    fn scale_proc_pierce_bonus_under_assimilate() {
        let scaled = scale_effect(
            AbilityEffect::ProcPierceBonus {
                chance: 0.3,
                bonus: 0.1,
            },
            true,
        );
        assert_eq!(
            scaled,
            AbilityEffect::ProcPierceBonus {
                chance: 0.3 * ASSIM,
                bonus: 0.1 * ASSIM
            }
        );
    }

    // ── scale_effect: multiplicative variants (1 + (x-1) * ASSIM) ──

    #[test]
    fn scale_decaying_attack_multiplier_under_assimilate() {
        let scaled = scale_effect(
            AbilityEffect::DecayingAttackMultiplier {
                initial: 1.5,
                decay_per_round: 0.05,
                floor: 1.0,
            },
            true,
        );
        // initial: 1.0 + (1.5 - 1.0) * 0.75 = 1.0 + 0.375 = 1.375
        assert_eq!(
            scaled,
            AbilityEffect::DecayingAttackMultiplier {
                initial: 1.375,
                decay_per_round: 0.05,
                floor: 1.0
            }
        );
    }

    #[test]
    fn scale_accumulating_attack_multiplier_under_assimilate() {
        let scaled = scale_effect(
            AbilityEffect::AccumulatingAttackMultiplier {
                initial: 1.2,
                growth_per_round: 0.1,
                ceiling: 3.0,
            },
            true,
        );
        // initial: 1.0 + (1.2 - 1.0) * 0.75 = 1.0 + 0.15 = 1.15
        assert_eq!(
            scaled,
            AbilityEffect::AccumulatingAttackMultiplier {
                initial: 1.15,
                growth_per_round: 0.1,
                ceiling: 3.0
            }
        );
    }

    #[test]
    fn scale_crit_damage_multiplier_under_assimilate() {
        let scaled = scale_effect(AbilityEffect::CritDamageMultiplier(1.5), true);
        // 1.0 + (1.5 - 1.0) * 0.75 = 1.375
        assert_eq!(scaled, AbilityEffect::CritDamageMultiplier(1.375));
    }

    #[test]
    fn scale_galaxy_additive_weapon_damage_growth_under_assimilate() {
        let scaled = scale_effect(
            AbilityEffect::GalaxyAdditiveWeaponDamageGrowth {
                growth_per_round: 0.02,
                ceiling: 0.5,
            },
            true,
        );
        assert_eq!(
            scaled,
            AbilityEffect::GalaxyAdditiveWeaponDamageGrowth {
                growth_per_round: 0.02 * ASSIM,
                ceiling: 0.5
            }
        );
    }

    // ── scale_effect: NEVER-scaled exceptions ──

    #[test]
    fn scale_hostile_crit_damage_reduction_never_scaled() {
        let original = AbilityEffect::HostileCritDamageReduction {
            reduction: 0.05,
            duration_rounds: 3,
            additive_percentage_points: false,
            stacks: false,
        };
        let scaled = scale_effect(original, true);
        assert_eq!(scaled, original); // identity
    }

    #[test]
    fn scale_cumulative_opponent_shield_mitigation_debuff_never_scaled() {
        let original = AbilityEffect::CumulativeOpponentShieldMitigationDebuff {
            per_round: 0.02,
            cap: 0.1,
        };
        let scaled = scale_effect(original, true);
        assert_eq!(scaled, original); // identity
    }

    #[test]
    fn scale_conqueror_borg_beam_suppression_never_scaled() {
        let original = AbilityEffect::ConquerorBorgBeamSuppression;
        let scaled = scale_effect(original, true);
        assert_eq!(scaled, original); // identity
    }

    // ── EffectAccumulator: default state ──

    #[test]
    fn default_accumulator_has_zero_values() {
        let acc = EffectAccumulator::default();
        assert!((acc.pre_attack_multiplier() - 1.0).abs() < 1e-12);
        assert!((acc.pre_attack_pierce_bonus() - 0.0).abs() < 1e-12);
        assert!((acc.defense_mitigation_bonus() - 0.0).abs() < 1e-12);
        assert!((acc.crit_chance_bonus() - 0.0).abs() < 1e-12);
        assert!((acc.crit_damage_multiplier() - 1.0).abs() < 1e-12);
    }

    // ── EffectAccumulator: add_effect routing ──

    #[test]
    fn combat_begin_attack_multiplier_goes_to_pre_attack_modifier() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.2),
            100.0,
            1,
            None,
        );
        // pre_attack_multiplier = 1.0 + 0.2 = 1.2
        assert!((acc.pre_attack_multiplier() - 1.2).abs() < 1e-12);
    }

    #[test]
    fn combat_begin_pierce_bonus_goes_to_pre_attack_pierce_stack() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::PierceBonus(0.15),
            100.0,
            1,
            None,
        );
        assert!((acc.pre_attack_pierce_bonus() - 0.15).abs() < 1e-12);
    }

    #[test]
    fn combat_begin_shield_regen_goes_to_shield_regen_stack() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::ShieldRegen(100.0),
            100.0,
            1,
            None,
        );
        assert!((acc.composed_shield_regen() - 100.0).abs() < 1e-12);
    }

    #[test]
    fn combat_begin_apex_shred_goes_to_apex_shred_stack() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::ApexShredBonus(0.2),
            100.0,
            1,
            None,
        );
        assert!((acc.composed_apex_shred_bonus() - 0.2).abs() < 1e-12);
    }

    #[test]
    fn combat_begin_decaying_attack_multiplier_adds_to_pre_mod() {
        let mut acc = EffectAccumulator::default();
        // round 3: initial 1.3 - 3*0.05 = 1.15  → modifier = 1.15 - 1.0 = 0.15
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::DecayingAttackMultiplier {
                initial: 1.3,
                decay_per_round: 0.05,
                floor: 1.0,
            },
            100.0,
            3,
            None,
        );
        assert!((acc.pre_attack_multiplier() - 1.15).abs() < 1e-12);
    }

    #[test]
    fn combat_begin_accumulating_attack_multiplier_adds_to_pre_mod() {
        let mut acc = EffectAccumulator::default();
        // round 5: initial 1.0 + 5*0.04 = 1.2 → modifier = 1.2 - 1.0 = 0.2
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::AccumulatingAttackMultiplier {
                initial: 1.0,
                growth_per_round: 0.04,
                ceiling: 2.0,
            },
            100.0,
            5,
            None,
        );
        assert!((acc.pre_attack_multiplier() - 1.2).abs() < 1e-12);
    }

    // ── PierceBonus at AttackPhase → value * base_attack * 0.5 ──

    #[test]
    fn attack_phase_pierce_bonus_converts_to_attack_phase_damage_flat() {
        let mut acc = EffectAccumulator::default();
        // base_attack = 1000, pierce_bonus = 0.2 → flat = 0.2 * 1000 * 0.5 = 100.0
        acc.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::PierceBonus(0.2),
            1000.0,
            1,
            None,
        );
        // compose_attack_phase_damage(base=0) = 0 * (1+mod) + flat = flat
        let dmg = acc.compose_attack_phase_damage(0.0);
        assert!((dmg - 100.0).abs() < 1e-12);
    }

    #[test]
    fn attack_phase_pierce_bonus_zero_base_attack_yields_zero_flat() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::PierceBonus(0.2),
            0.0,
            1,
            None,
        );
        let dmg = acc.compose_attack_phase_damage(0.0);
        assert!((dmg - 0.0).abs() < 1e-12);
    }

    // ── DefensePhase routing ──

    #[test]
    fn defense_phase_attack_multiplier_goes_to_defense_mitigation_bonus() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::DefensePhase,
            AbilityEffect::AttackMultiplier(0.1),
            100.0,
            1,
            None,
        );
        assert!((acc.defense_mitigation_bonus() - 0.1).abs() < 1e-12);
    }

    #[test]
    fn defense_phase_pierce_bonus_goes_to_defense_mitigation_bonus() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::DefensePhase,
            AbilityEffect::PierceBonus(0.05),
            100.0,
            1,
            None,
        );
        assert!((acc.defense_mitigation_bonus() - 0.05).abs() < 1e-12);
    }

    // ── CritChanceBonus / CritDamageMultiplier early return ──

    #[test]
    fn combat_begin_crit_chance_bonus_adds_to_crit_chance_bonus() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::CritChanceBonus(0.05),
            100.0,
            1,
            None,
        );
        assert!((acc.crit_chance_bonus() - 0.05).abs() < 1e-12);
        // adding another
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::CritChanceBonus(0.03),
            100.0,
            1,
            None,
        );
        assert!((acc.crit_chance_bonus() - 0.08).abs() < 1e-12);
    }

    #[test]
    fn attack_phase_crit_damage_multiplier_goes_to_crit_damage_multiplier() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::CritDamageMultiplier(1.2),
            100.0,
            1,
            None,
        );
        assert!((acc.crit_damage_multiplier() - 1.2).abs() < 1e-12);
        // chaining
        acc.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::CritDamageMultiplier(1.1),
            100.0,
            1,
            None,
        );
        assert!((acc.crit_damage_multiplier() - 1.32).abs() < 1e-12);
    }

    // ── round_end routing ──

    #[test]
    fn round_end_attack_multiplier_adds_to_round_end_mod() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::RoundEnd,
            AbilityEffect::AttackMultiplier(0.3),
            100.0,
            1,
            None,
        );
        // compose_round_end_damage(100) = 100 * (1 + 0.3) + 0 = 130
        let dmg = acc.compose_round_end_damage(100.0);
        assert!((dmg - 130.0).abs() < 1e-12);
    }

    #[test]
    fn round_end_pierce_bonus_goes_to_round_end_damage_stack() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::RoundEnd,
            AbilityEffect::PierceBonus(50.0),
            100.0,
            1,
            None,
        );
        // 0 * (1+mod) + 50 = 50
        let dmg = acc.compose_round_end_damage(0.0);
        assert!((dmg - 50.0).abs() < 1e-12);
    }

    // ── copy / merge / per-shot restore ──

    #[test]
    fn copy_from_replaces_every_sum() {
        let mut source = EffectAccumulator::default();
        for effect in [
            AbilityEffect::PierceBonus(0.2),
            AbilityEffect::AttackMultiplier(0.3),
            AbilityEffect::CritChanceBonus(0.05),
            AbilityEffect::CritDamageMultiplier(1.4),
            AbilityEffect::BaseCritDamageBonus(0.6),
            AbilityEffect::BaseWeaponDamageBonus(0.7),
            AbilityEffect::HullHpMultiplier(0.8),
        ] {
            source.add_effect(TimingWindow::CombatBegin, effect, 100.0, 1, None);
        }
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::AttackMultiplier(0.9),
            100.0,
            1,
            None,
        );
        acc.set_pre_attack_damage_base(77.0);
        acc.copy_from(&source);
        assert_eq!(format!("{acc:?}"), format!("{source:?}"));
    }

    #[test]
    fn restore_shot_channels_undoes_one_shot() {
        let mut volley = EffectAccumulator::default();
        volley.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
            100.0,
            1,
            None,
        );
        volley.set_pre_attack_damage_base(50.0);
        let before = format!("{volley:?}");
        let channels = volley.shot_channels();
        for effect in [
            AbilityEffect::AttackMultiplier(0.3),
            AbilityEffect::PierceBonus(0.2),
            AbilityEffect::CritChanceBonus(0.05),
        ] {
            volley.add_effect(TimingWindow::CombatBegin, effect, 100.0, 1, None);
        }
        assert_ne!(format!("{volley:?}"), before);
        volley.restore_shot_channels(&channels);
        assert_eq!(format!("{volley:?}"), before);
    }

    #[test]
    fn merge_from_combines_stacks_and_fields() {
        let mut a = EffectAccumulator::default();
        a.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
            100.0,
            1,
            None,
        );
        a.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::CritChanceBonus(0.05),
            100.0,
            1,
            None,
        );

        let mut b = EffectAccumulator::default();
        b.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::PierceBonus(0.2),
            100.0,
            1,
            None,
        );
        b.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::CritDamageMultiplier(1.1),
            100.0,
            1,
            None,
        );

        a.merge_from(&b);
        // pre_attack_multiplier overwritten by b = 1.0
        assert!((a.pre_attack_multiplier() - 1.0).abs() < 1e-12);
        // pre_attack_pierce_stack merged: has b's pierce
        assert!((a.pre_attack_pierce_bonus() - 0.2).abs() < 1e-12);
        // crit_chance_bonus: a's 0.05 + b's 0.0 = 0.05
        assert!((a.crit_chance_bonus() - 0.05).abs() < 1e-12);
        // crit_damage_multiplier: 1.0 * 1.1 = 1.1
        assert!((a.crit_damage_multiplier() - 1.1).abs() < 1e-12);
    }

    #[test]
    fn merge_carry_additive_adds_instead_of_overwrites() {
        let mut base = EffectAccumulator::default();
        base.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
            100.0,
            1,
            None,
        );

        let mut carry = EffectAccumulator::default();
        carry.add_effect(
            TimingWindow::AfterSubround,
            AbilityEffect::AttackMultiplier(0.05),
            100.0,
            1,
            None,
        );
        carry.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::CritChanceBonus(0.03),
            100.0,
            1,
            None,
        );

        base.merge_carry_additive(&carry);
        // AttackMultiplier routed to attack_phase_mod by AfterSubround timing → trace_add_attack_phase_mod
        // Actually, AfterSubround AttackMultiplier goes to trace_add_attack_phase_mod
        // Then merge_carry_additive adds attack_phase_damage_modifier_sum
        // pre_attack_modifier_sum should still be 0.1 from base, since AfterSubround adds to attack_phase_mod
        let dmg = base.compose_attack_phase_damage(100.0);
        // 100 * (1 + 0.05) + 0 = 105
        assert!((dmg - 105.0).abs() < 1e-12);
        assert!((base.crit_chance_bonus() - 0.03).abs() < 1e-12);
    }

    // ── clear_shield_hull_regen_stacks ──

    #[test]
    fn clear_regen_stacks_removes_regen_keys() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::ShieldRegen(100.0),
            100.0,
            1,
            None,
        );
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::HullRegen(50.0),
            100.0,
            1,
            None,
        );
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::ShieldRegenMaxFraction(0.1),
            100.0,
            1,
            None,
        );
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::HullRegenMaxFraction(0.05),
            100.0,
            1,
            None,
        );
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::ApexShredBonus(0.2),
            100.0,
            1,
            None,
        ); // not a regen key

        acc.clear_shield_hull_regen_stacks();
        assert!((acc.composed_shield_regen() - 0.0).abs() < 1e-12);
        assert!((acc.composed_hull_regen() - 0.0).abs() < 1e-12);
        assert!((acc.composed_shield_regen_max_fraction() - 0.0).abs() < 1e-12);
        assert!((acc.composed_hull_regen_max_fraction() - 0.0).abs() < 1e-12);
        // non-regen key preserved
        assert!((acc.composed_apex_shred_bonus() - 0.2).abs() < 1e-12);
    }

    // ── sum_on_kill_hull_regen ──

    #[test]
    fn sum_on_kill_hull_regen_sums_values() {
        let effects = vec![
            make_active(AbilityEffect::OnKillHullRegen(500.0)),
            make_active(AbilityEffect::OnKillHullRegen(300.0)),
        ];
        let total = sum_on_kill_hull_regen(&effects, false);
        assert!((total - 800.0).abs() < 1e-12);
    }

    #[test]
    fn sum_on_kill_hull_regen_ignores_non_on_kill_effects() {
        let effects = vec![
            make_active(AbilityEffect::OnKillHullRegen(500.0)),
            make_active(AbilityEffect::HullRegen(300.0)),
        ];
        let total = sum_on_kill_hull_regen(&effects, false);
        assert!((total - 500.0).abs() < 1e-12);
    }

    #[test]
    fn sum_on_kill_hull_regen_scales_with_assimilate() {
        let effects = vec![make_active(AbilityEffect::OnKillHullRegen(1000.0))];
        let total = sum_on_kill_hull_regen(&effects, true);
        assert!((total - 1000.0 * ASSIMILATED_EFFECTIVENESS_MULTIPLIER).abs() < 1e-12);
    }

    // ── CumulativeOpponentShieldMitigationDebuff at RoundStart ──

    #[test]
    fn cumulative_shield_mitigation_debuff_at_round_start() {
        let mut acc = EffectAccumulator::default();
        // round 5: per_round=0.02 * 5 = 0.1, cap=0.15 → debuff=0.1 applied as negative flat to ShieldMitigationBonus
        acc.add_effect(
            TimingWindow::RoundStart,
            AbilityEffect::CumulativeOpponentShieldMitigationDebuff {
                per_round: 0.02,
                cap: 0.15,
            },
            100.0,
            5,
            None,
        );
        // composed = base(0) * (1 + modifier(0)) + flat(-0.1) = -0.1
        assert!((acc.composed_shield_mitigation_bonus() + 0.1).abs() < 1e-12);
    }

    // ── ShieldMitigationBypassFraction at CombatBegin ──

    #[test]
    fn shield_mitigation_bypass_fraction_accumulates_through_combat_begin() {
        // Single source (Harrison-style "ignore 70%") accumulates into the dedicated channel
        // without touching the additive ShieldMitigationBonus accumulator.
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::ShieldMitigationBypassFraction(0.7),
            100.0,
            1,
            None,
        );
        assert!((acc.composed_shield_mitigation_bypass() - 0.7).abs() < 1e-12);
        assert!(acc.composed_shield_mitigation_bonus().abs() < 1e-12);
    }

    #[test]
    fn shield_mitigation_bypass_fraction_sums_across_sources_unclamped() {
        // Sum is unclamped here; the engine's apply site clamps the total to [0, 1].
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::ShieldMitigationBypassFraction(0.7),
            100.0,
            1,
            None,
        );
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::ShieldMitigationBypassFraction(0.5),
            100.0,
            1,
            None,
        );
        assert!((acc.composed_shield_mitigation_bypass() - 1.2).abs() < 1e-12);
        // The engine consumer clamps to 1.0 — verify the formula here.
        let total = acc.composed_shield_mitigation_bypass().clamp(0.0, 1.0);
        assert!((total - 1.0).abs() < 1e-12, "bypass capped at 100%");
    }

    // ── AttackerShieldMitigationBonus at CombatBegin ──

    #[test]
    fn attacker_shield_mitigation_bonus_accumulates_through_combat_begin() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::AttackerShieldMitigationBonus(0.18),
            100.0,
            1,
            None,
        );
        // Lands on the new channel — does NOT leak into the additive
        // `ShieldMitigationBonus` channel (which the engine consumes against the defender).
        assert!((acc.composed_attacker_shield_mitigation_bonus() - 0.18).abs() < 1e-12);
        assert!(acc.composed_shield_mitigation_bonus().abs() < 1e-12);
    }

    #[test]
    fn attacker_shield_mitigation_bonus_sums_across_sources() {
        let mut acc = EffectAccumulator::default();
        for v in [0.04, 0.05, 0.06] {
            acc.add_effect(
                TimingWindow::CombatBegin,
                AbilityEffect::AttackerShieldMitigationBonus(v),
                100.0,
                1,
                None,
            );
        }
        assert!((acc.composed_attacker_shield_mitigation_bonus() - 0.15).abs() < 1e-12);
    }

    // ── GalaxyAdditiveWeaponDamageGrowth at RoundStart ──

    #[test]
    fn galaxy_growth_marker_is_applied_by_the_fight_loop() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::RoundStart,
            AbilityEffect::GalaxyAdditiveWeaponDamageGrowth {
                growth_per_round: 0.02,
                ceiling: 0.5,
            },
            100.0,
            4,
            None,
        );
        assert_eq!(acc.galaxy_additive_weapon_frac(), 0.0);
    }

    // ── set_pre_attack_damage_base ──

    #[test]
    fn set_pre_attack_damage_base_then_compose() {
        let mut acc = EffectAccumulator::default();
        acc.set_pre_attack_damage_base(1000.0);
        assert!((acc.composed_pre_attack_damage() - 1000.0).abs() < 1e-12);
        // apply a modifier on top
        acc.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.2),
            1000.0,
            1,
            None,
        );
        // pre_attack_damage is in StatStacking, AttackMultiplier goes to pre_attack_modifier_sum
        // But set_pre_attack_damage_base adds to StatStacking, not to pre_attack_modifier_sum
        // So composed_pre_attack_damage should still be 1000 (stacking base)
        assert!((acc.composed_pre_attack_damage() - 1000.0).abs() < 1e-12);
    }

    #[test]
    fn set_pre_attack_damage_base_replaces_previous_hit() {
        // Called once per shot in the per-hit loop: the second call must replace the first,
        // not stack on top of it (hit 2 of a 2-shot weapon deals 1× base, not 2×).
        let mut acc = EffectAccumulator::default();
        acc.set_pre_attack_damage_base(1000.0);
        acc.set_pre_attack_damage_base(1000.0);
        assert!((acc.composed_pre_attack_damage() - 1000.0).abs() < 1e-12);
    }

    // ── PreAttackDamage carry to AttackPhaseDamage ──

    #[test]
    fn compose_attack_phase_damage_uses_correct_formula() {
        let mut acc = EffectAccumulator::default();
        // AttackPhase PierceBonus adds flat to AttackPhaseDamage stack
        acc.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::PierceBonus(0.2),
            500.0,
            1,
            None,
        );
        // flat = 0.2 * 500 * 0.5 = 50
        // compose_attack_phase_damage(1000) = 1000 * (1 + 0) + 50 = 1050
        let dmg = acc.compose_attack_phase_damage(1000.0);
        assert!((dmg - 1050.0).abs() < 1e-12);
    }

    #[test]
    fn attack_phase_attack_multiplier_applies_to_damage_channel() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::AttackMultiplier(0.3),
            100.0,
            1,
            None,
        );
        // compose_attack_phase_damage(1000) = 1000 * (1 + 0.3) + 0 = 1300
        let dmg = acc.compose_attack_phase_damage(1000.0);
        assert!((dmg - 1300.0).abs() < 1e-12);
    }

    #[test]
    fn isolytic_base_gets_attack_multiplier_but_not_conventional_piercing_flat() {
        let mut acc = EffectAccumulator::default();
        acc.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::PierceBonus(0.2),
            500.0,
            1,
            None,
        );
        acc.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::AttackMultiplier(0.3),
            500.0,
            1,
            None,
        );
        assert!((acc.compose_attack_phase_damage(1000.0) - 1350.0).abs() < 1e-12);
        assert!((acc.compose_unmitigated_weapon_damage(1000.0) - 1300.0).abs() < 1e-12);
    }
}
