//! Combat loop orchestration. Types, mitigation, effects, events, and damage helpers live in sibling modules.

pub use crate::combat::events::serialize_events_json;
use crate::combat::mitigation::MitigationMemo;
pub use crate::combat::mitigation::{
    apply_morale_piercing, component_mitigation, isolytic_damage, mitigation, mitigation_breakdown,
    mitigation_for_hostile, mitigation_with_morale, mitigation_with_mystery,
    pierce_damage_through_bonus, MITIGATION_CEILING, MITIGATION_FLOOR, PIERCE_CAP,
};
pub use crate::combat::types::{
    effective_shots_for_weapon, effective_shots_for_weapon_with_flat, round_half_even,
    AttackerStats, CombatEvent, Combatant, CrewOfficerStatTotals, DefenderStats, EnemyTypes,
    EventSource, HostileMitigationParams, OpponentFactionTag, ShipType, SimulationConfig,
    SimulationResult, TraceCollector, TraceMode, WeaponStats, WeaponType,
    ASSIMILATED_EFFECTIVENESS_MULTIPLIER, BATTLESHIP_COEFFICIENTS, EPSILON, EXPLORER_COEFFICIENTS,
    HULL_BREACH_CRIT_BONUS, INTERCEPTOR_COEFFICIENTS, MAX_COMBAT_ROUNDS, MORALE_PIERCING_BONUS,
    SURVEY_COEFFICIENTS,
};

use serde_json::{Map, Value};

use crate::combat::abilities::{
    attacker_crew_tal_assigned_captain_or_bridge, captain_maneuver_multiplier_from_effects,
    defender_shield_drain_per_round_from_crew, filter_effects_by_condition_borrowed,
    filter_effects_mask, hostile_counter_stat_debuff_from_crew,
    hostile_crit_damage_reduction_active_at_round, hostile_denticle_blade_gates_weapon,
    hostile_kemocite_attack_multiplier_bonus, hostile_kemocite_try_add_stack,
    hostile_lethal_end_of_round_hull_damage_with_suppression,
    opponent_captain_maneuver_multiplier_from_effects, passing_effects_for_timing,
    roll_hostile_denticle_blade_at_combat_begin, roll_hostile_lethal_combat_begin,
    scale_crew_captain_maneuver_effects, seats_active_at, setup_effects_for_timing,
    sum_accuracy_bonus, sum_breach_cumulative_crit_chance_per_hit,
    sum_breach_cumulative_crit_damage_per_crit, sum_dodge_bonus,
    sum_hostile_engagement_defensive_bonus, sum_mitigation_additive, without_duplicate_officers,
    AbilityEffect, ActiveAbilityEffect, ActiveHostileCritReduction, ActiveMask, CombatContext,
    CrewConfiguration, CrewStatScaledTarget, DamageTakenTrigger, DefenderOnHitGate,
    DefenderOnHitStat, ReactiveDamageTakenKind, TimingWindow, WeaponTypeScope,
};
use crate::combat::condition::{condition_depends_on_post_proc_status, round_in_inclusive_first_n};
use crate::combat::conqueror_borg_beams::{
    effective_conqueror_borg_beam_suppression, hyperthermic_resonance_beam_instant_loss,
    quantum_resonance_beam_instant_loss,
};
use crate::combat::crit::resolve_vehicle_weapon_crit;
use crate::combat::damage::{
    apply_shield_hull_split, combine_outbound_damage_before_apex, compute_apex_damage_factor,
    compute_damage_through_factor, compute_isolytic_taken, infusion_or_polaron_damage_factor,
};
use crate::combat::effect_accumulator::{
    record_ability_activations, scale_active_effect, scale_effect, sum_on_kill_hull_regen,
    EffectAccumulator, MaxHpMultiplierUpdate,
};
use crate::combat::events::round_f64;
use crate::combat::evolutionary_assimilation::evolutionary_assimilation_instant_loss;
use crate::combat::proc::{accumulate_proc_attack_effects, roll_weapon_intrinsic_proc};
use crate::combat::rng::Rng;
use crate::combat::simd_damage_kernel::{avx2_supported, compute_damage_after_apex_batch};
use crate::combat::snapshot::{
    build_combat_state_snapshot, state_snapshot_as_combat_event, SnapshotAnchor,
};
use crate::combat::types::BURNING_HULL_DAMAGE_PER_ROUND;

#[allow(clippy::too_many_arguments)]
fn apply_defender_fire_delay(
    trace: &mut TraceCollector,
    rng: &mut Rng,
    round_index: u32,
    phase: &str,
    attacker_id: &str,
    ability_name: &str,
    chance: f64,
    delay_rounds: u32,
    requires_critical: bool,
    is_crit: bool,
    defender_reload_delay_target: &mut u32,
) -> bool {
    if requires_critical && !is_crit {
        return false;
    }
    let roll = (rng.next_u64() as f64) / (u64::MAX as f64);
    let triggered = roll < chance.clamp(0.0, 1.0);
    if triggered {
        *defender_reload_delay_target =
            defender_reload_delay_target.saturating_add(delay_rounds.max(1));
    }
    trace.record_if(|| CombatEvent {
        event_type: "defender_fire_delay_trigger".to_string(),
        round_index,
        phase: phase.to_string(),
        source: EventSource {
            officer_id: Some(attacker_id.to_string()),
            ship_ability_id: Some(ability_name.to_string()),
            ..EventSource::default()
        },
        weapon_index: None,
        values: Map::from_iter([
            ("roll".to_string(), Value::from(round_f64(roll))),
            ("triggered".to_string(), Value::Bool(triggered)),
            ("chance".to_string(), Value::from(round_f64(chance))),
            ("delay_rounds".to_string(), Value::from(delay_rounds)),
            (
                "requires_critical".to_string(),
                Value::Bool(requires_critical),
            ),
        ]),
    });
    triggered
}

#[inline]
fn effective_incoming_shield_mitigation(
    base_sm: f64,
    config: &SimulationConfig,
    round_index: u32,
    attacker_self_bonus: f64,
    force_zero: bool,
) -> f64 {
    if force_zero {
        return 0.0;
    }
    let extra = if config.incoming_shield_mitigation_bonus_rounds > 0
        && round_index > 0
        && round_index <= config.incoming_shield_mitigation_bonus_rounds
        && config.incoming_shield_mitigation_bonus.is_finite()
    {
        config.incoming_shield_mitigation_bonus
    } else {
        0.0
    };
    // attacker_self_bonus comes from `AttackerShieldMitigationBonus` accumulator: target=SelfShip
    // officer effects (e.g. shieldmitigation tag with target=self) that buff the attacker's
    // own mitigation when they take counter-fire. Folds in alongside the config-driven
    // `incoming_shield_mitigation_bonus`; final clamp keeps the total in [0, 1].
    (base_sm + extra + attacker_self_bonus).clamp(0.0, 1.0)
}

/// Attacker shield mitigation when taking hostile counter-fire, after per-hit Shield Disruptors
/// stacks and hostile bypass (e.g. Xindi Strength of the Ibix). Ordering is base/self bonuses →
/// additive on-hit reduction → multiplicative bypass, with clamps at each boundary.
#[inline]
fn effective_counter_incoming_shield_mitigation(
    base_sm: f64,
    config: &SimulationConfig,
    round_index: u32,
    attacker_self_bonus: f64,
    on_hit_reduction: f64,
    hostile_bypass_fraction: f64,
    force_zero: bool,
) -> f64 {
    let pre_on_hit_reduction = effective_incoming_shield_mitigation(
        base_sm,
        config,
        round_index,
        attacker_self_bonus,
        force_zero,
    );
    let pre_bypass = (pre_on_hit_reduction - on_hit_reduction.max(0.0)).clamp(0.0, 1.0);
    let bypass = hostile_bypass_fraction.clamp(0.0, 1.0);
    (pre_bypass * (1.0 - bypass)).clamp(0.0, 1.0)
}

/// Immutable combat setup precomputed once per crew, reused across multiple trials with different seeds.
/// Avoids repeated `active_effects_for_timing` calls and crew resolution in Monte Carlo batch workloads.
pub struct PreCombatSetup {
    pub attacker: Combatant,
    pub defender: Combatant,
    pub config: SimulationConfig,
    /// The attacker's seats that the fight loop sums directly, see [`fight_loop_reads_seat`].
    attacker_loop_seats: CrewConfiguration,
    pub defender_crew: CrewConfiguration,
    pub defender_faction: OpponentFactionTag,
    pub defender_ship_type: ShipType,
    pub attacker_ship_type: ShipType,
    pub defender_is_npc_hostile: bool,
    pub defender_is_player_ship: bool,
    pub attacker_tal_assigned_captain_or_bridge: bool,
    // Precomputed attacker effects by timing window
    pub combat_begin_effects: Vec<ActiveAbilityEffect>,
    pub round_start_effects: Vec<ActiveAbilityEffect>,
    pub attack_phase_effects: Vec<ActiveAbilityEffect>,
    pub defense_phase_effects: Vec<ActiveAbilityEffect>,
    pub round_end_effects: Vec<ActiveAbilityEffect>,
    pub after_subround_effects: Vec<ActiveAbilityEffect>,
    pub shield_break_effects: Vec<ActiveAbilityEffect>,
    pub self_shield_break_effects: Vec<ActiveAbilityEffect>,
    pub kill_effects: Vec<ActiveAbilityEffect>,
    pub hull_breach_effects: Vec<ActiveAbilityEffect>,
    pub receive_damage_effects: Vec<ActiveAbilityEffect>,
    pub combat_end_effects: Vec<ActiveAbilityEffect>,
    // Precomputed defender effects by timing window
    pub defender_combat_begin_effects: Vec<ActiveAbilityEffect>,
    defender_combat_begin_damage_defenses: Vec<ActiveAbilityEffect>,
    pub defender_round_start_effects: Vec<ActiveAbilityEffect>,
    pub defender_attack_phase_effects: Vec<ActiveAbilityEffect>,
    pub defender_defense_phase_effects: Vec<ActiveAbilityEffect>,
    pub defender_shield_break_effects: Vec<ActiveAbilityEffect>,
    pub defender_round_end_effects: Vec<ActiveAbilityEffect>,
    /// Defender-owned [`TimingWindow::ReceiveDamage`] effects evaluated when the defender takes
    /// hull damage from outbound (attacker) weapon fire.
    pub defender_receive_damage_effects: Vec<ActiveAbilityEffect>,
    // Combat begin state (initial round 0, all precomputable)
    pub combat_begin_ctx: CombatContext,
    /// Defender-side precomputed context: swapped PvP perspective when `defender_is_player_ship`,
    /// or attacker-frame clone when fighting an NPC hostile (matching hostile ability catalog).
    pub defender_begin_ctx: CombatContext,
    pub combat_begin_filtered: Vec<ActiveAbilityEffect>,
    incoming_shot_deflection: u32,
    pub attacker_mitigation_additive: f64,
    pub attacker_accuracy_bonus: f64,
    pub attacker_dodge_bonus: f64,
    pub conqueror_borg_beam_suppression: bool,
    pub effective_conqueror_borg_beam_suppression: bool,
    /// Attacker has active `DilithiumDestabilizationImmunity` (U.S.S. Reliant M/ARA Insulation
    /// gated on Augment Exile hostiles), suppressing `HostileLethalCombatBegin`.
    pub attacker_immune_to_dilithium_destabilization: bool,
    /// Attacker has active `BorgCuttingBeamSuppression` (S.S. Revenant `Collective's Bane`
    /// gated on Q-Continuum hostiles), suppressing Defense Protocol α's Cutting Beam.
    pub attacker_suppresses_borg_cutting_beam: bool,
    pub quantum_beam_instant_loss: bool,
    pub evo_assim_instant_loss: bool,
    /// Faction-gated lethal strike (Tal Shiar / Mo'Kai / S31 / Q): wrong hull → instant loss.
    pub faction_gate_instant_loss: bool,
    /// Hostile **Thorn in My Side** (`Experimental Defense Array`): forbidden officer on board → instant loss.
    pub lethal_attacker_officer_instant_loss: bool,
    /// Hostile **Bane of the Enemy**: the named officer on board whose presence makes the first
    /// landed hostile weapon shot destroy the player ship. `None` when the mechanic is inactive.
    pub lethal_on_weapon_hit_officer: Option<&'static str>,
    /// Hostile **Isolytic Vulnerability**: player outbound hits apply only the isolytic leg to defender HP.
    pub defender_isolytic_vulnerability: bool,
    /// Hostile **Inertial Diverters** (`Experimental Defense Array` / `Polaron Arsenal`): negates
    /// Standard Damage while still allowing Infusion Damage ∄ and Isolytic Damage.
    pub defender_negates_standard_damage: bool,
    /// Hostile **Shield Sweep**: restores 100% of base shield HP whenever shields deplete.
    pub defender_shield_restore_on_deplete: bool,
    /// Hostile **Polaron Weaponry** additive damage bonus on Polaron (`weapon_type == 6`) weapons
    /// (*Known Weakness* +25% same-faction and/or *On Lookout* +50% non-counter triangle).
    pub defender_polaron_damage_bonus: f64,
    /// Strike Down: force player incoming shield mitigation to 0% for the fight.
    pub attacker_shield_mitigation_forced_zero: bool,
    /// Programmable Matter: multiplier on the player's outbound post-apex damage pool
    /// (`1 - Σ final-damage-reduction fractions`, clamped to `[0, 1]`; `1.0` = no reduction).
    pub outbound_final_damage_factor: f64,
    /// Breen Energy-Dampening Field: when `Some`, all outbound damage routes into the hostile's
    /// shield pool (overflow spills to hull) and the hostile regenerates this fraction of max
    /// shield HP at the start of each round.
    pub defender_shield_damage_routing_regen: Option<f64>,
    /// Temporal Dreadnought phase-alignment regeneration, already disabled when the attacker is
    /// the U.S.S. Relativity. Charged restores both pools; Static restores shields only.
    pub defender_full_shield_regen_each_round: bool,
    pub defender_full_hull_regen_each_round: bool,
    /// Designed-counter bypass fraction vs an active shield-damage routing (tag-gated ship-hull
    /// bypass only, e.g. Vengeance Advanced Sabotage); `0.0` when routing is inactive.
    pub shield_routing_counter_bypass: f64,
    /// Pre-allocated Arc for attacker ship id slug — avoids String clone per construction.
    pub attacker_ship_id_arc: std::sync::Arc<str>,
    /// Pre-allocated Arc for engagement enemy types — avoids EnemyTypes clone per construction.
    pub engagement_enemy_types_arc: std::sync::Arc<EnemyTypes>,
    /// Phase 4d: per-round officer-stat breakpoint context (when crew has dynamic rows).
    pub officer_stat_round: Option<crate::data::officer_stat_round::OfficerStatRoundContext>,
    // Precomputed hot-loop capability flags and constants (computed once per crew, not per trial).
    raw_round_start_effects_len: usize,
    breach_crit_chance_per_hit: f64,
    breach_crit_damage_per_crit: f64,
    attacker_has_weapon_scoped_effects: bool,
    round_start_has_post_proc_conditions: bool,
    has_round_base_defense_or_pierce_rows: bool,
    defender_has_round_base_defense_or_pierce_rows: bool,
    has_max_hp_multiplier_effects: bool,
    attack_phase_has_per_shot_triggers: bool,
    attack_phase_has_on_hit_timed_bonuses: bool,
    attack_phase_has_on_hit_crit_chance_reduction: bool,
    defender_attack_phase_has_on_hit_crit_chance_reduction: bool,
    attack_phase_has_on_hit_pre_all_piercing: bool,
    attack_phase_has_on_hit_base_armor_piercing: bool,
    attack_phase_has_on_hit_shield_drain: bool,
    attack_phase_has_on_hit_hostile_all_defenses_flat_sub: bool,
    attack_phase_has_on_hit_reactive_defense_delta: bool,
    attacker_has_round_start_reactive_defense_delta: bool,
    attacker_has_flat_weapon_damage_pre_crit: bool,
    attacker_has_combat_begin_chance_defenses: bool,
    defender_has_combat_begin_chance_defenses: bool,
    attacker_has_round_start_flat_shield_drain: bool,
    defender_has_round_start_flat_shield_drain: bool,
    attacker_has_round_start_hull_max_drain: bool,
    defender_has_round_start_hull_max_drain: bool,
    attack_phase_has_on_hit_crit_stacks: bool,
    defense_phase_has_burning: bool,
    defender_inbound_defense_has_burning: bool,
    defense_phase_has_damage_taken_crit_stacks: bool,
    defender_inbound_defense_has_damage_taken_crit_stacks: bool,
    defense_phase_has_reactive_damage_taken: bool,
    defender_inbound_defense_has_reactive_damage_taken: bool,
    attacker_has_shots_bonus: bool,
    attacker_has_flat_shots_bonus: bool,
    attacker_has_hostile_isolytic_damage_reduction: bool,
    attacker_has_round_end_hostile_dodge_reduction: bool,
    defender_has_combat_begin_shots_bonus: bool,
    defender_has_shots_bonus: bool,
    defender_has_flat_shots_bonus: bool,
    defender_has_on_hit_stacks: bool,
    defender_has_combat_begin_burning: bool,
    defender_has_combat_begin_hull_breach: bool,
    defender_self_morale_duration: Option<u32>,
    defender_engagement_round_limit: u32,
    defender_has_denticle_blade: bool,
    defender_has_lethal_combat_begin: bool,
    defender_has_kemocite: bool,
    defender_has_lethal_end_of_round: bool,
    defender_has_borg_cutting_beam: bool,
    defender_has_crit_damage_reduction: bool,
    attacker_has_shield_drain: bool,
    attacker_has_hostile_counter_debuff: bool,
    attacker_has_hostile_crit_damage_reduction: bool,
    attacker_has_hostile_crit_chance_reduction: bool,
    defender_has_hostile_crit_chance_reduction: bool,
    attacker_has_opponent_weapon_damage_reduction: bool,
    defender_has_opponent_weapon_damage_reduction: bool,
    attacker_has_apex_barrier_bonus: bool,
    round_end_has_burning: bool,
    has_galaxy_growth: bool,
}

impl PreCombatSetup {
    /// Whether the fight ends instantly due to conqueror borg / evolutionary assimilation /
    /// faction-gated lethal-strike mechanics.
    pub fn would_end_instantly(&self) -> bool {
        self.quantum_beam_instant_loss
            || self.evo_assim_instant_loss
            || self.faction_gate_instant_loss
    }
}

/// Build a [`PreCombatSetup`] from the same inputs as [`simulate_combat_with_defender_faction_and_defender_crew`].
/// This precomputes all effects filtering and immutable context — useful for batch trials.
#[allow(clippy::too_many_arguments)]
pub fn build_combat_setup(
    attacker: &Combatant,
    defender: &Combatant,
    config: &SimulationConfig,
    attacker_crew: &CrewConfiguration,
    defender_faction: OpponentFactionTag,
    defender_ship_type: ShipType,
    attacker_ship_type: ShipType,
    defender_is_npc_hostile: bool,
    defender_is_player_ship: bool,
    defender_crew: &CrewConfiguration,
) -> PreCombatSetup {
    build_combat_setup_with_officer_stat(
        attacker,
        defender,
        config,
        attacker_crew,
        defender_faction,
        defender_ship_type,
        attacker_ship_type,
        defender_is_npc_hostile,
        defender_is_player_ship,
        defender_crew,
        None,
    )
}

/// Like [`build_combat_setup`] with optional Phase 4d per-round officer-stat context.
#[allow(clippy::too_many_arguments)]
pub fn build_combat_setup_with_officer_stat(
    attacker: &Combatant,
    defender: &Combatant,
    config: &SimulationConfig,
    attacker_crew: &CrewConfiguration,
    defender_faction: OpponentFactionTag,
    defender_ship_type: ShipType,
    attacker_ship_type: ShipType,
    defender_is_npc_hostile: bool,
    defender_is_player_ship: bool,
    defender_crew: &CrewConfiguration,
    officer_stat_round: Option<crate::data::officer_stat_round::OfficerStatRoundContext>,
) -> PreCombatSetup {
    // Only trace events read the names behind an effect.
    let named = matches!(config.trace_mode, TraceMode::Events);
    let mut attacker_crew = without_duplicate_officers(attacker_crew);
    let mut defender_crew = without_duplicate_officers(defender_crew);
    let attacker_tal_assigned_captain_or_bridge =
        attacker_crew_tal_assigned_captain_or_bridge(&attacker_crew);

    let attacker_ship_id_arc: std::sync::Arc<str> = attacker.id.clone().into();
    let engagement_enemy_types_arc: std::sync::Arc<EnemyTypes> =
        std::sync::Arc::new(config.engagement_enemy_types.clone());

    // RoundRange gates on finite-duration combat-begin effects use min: 1 (see Harrison Sabotage).
    let combat_begin_ctx = CombatContext {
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
        attacker_owner_faction: config.attacker_owner_faction,
        defender_hull_faction_id: config.defender_hull_faction_id,
        defender_hull_grade: config.defender_hull_grade,
        defender_ship_type,
        attacker_ship_type,
        attacker_ship_id: std::sync::Arc::clone(&attacker_ship_id_arc),
        defender_is_npc_hostile,
        defender_is_player_ship,
        attacker_tal_assigned_captain_or_bridge,
        defender_hostile_tag_mask: config.defender_hostile_tag_mask,
        engagement_enemy_types: std::sync::Arc::clone(&engagement_enemy_types_arc),
        combat_battle_type_id: config.combat_battle_type_id,
        defender_level: config.defender_level,
        combat_game_context: config.combat_game_context,
        attacker_is_defending: config.attacker_is_defending,
        attacker_at_station: config.attacker_at_station,
    };
    let defender_tal_assigned_captain_or_bridge =
        attacker_crew_tal_assigned_captain_or_bridge(&defender_crew);
    let defender_begin_ctx = if defender_is_player_ship {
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
            defender_faction: config.attacker_owner_faction,
            attacker_owner_faction: defender_faction,
            defender_hull_faction_id: 0,
            defender_hull_grade: 0,
            defender_ship_type: attacker_ship_type,
            attacker_ship_type: defender_ship_type,
            attacker_ship_id: std::sync::Arc::from(defender.id.as_str()),
            defender_is_npc_hostile: false,
            defender_is_player_ship: true,
            attacker_tal_assigned_captain_or_bridge: defender_tal_assigned_captain_or_bridge,
            defender_hostile_tag_mask: 0,
            engagement_enemy_types: std::sync::Arc::clone(&engagement_enemy_types_arc),
            combat_battle_type_id: config.combat_battle_type_id,
            defender_level: None,
            combat_game_context: config.combat_game_context,
            attacker_is_defending: !config.attacker_is_defending,
            attacker_at_station: config
                .engagement_enemy_types
                .contains(crate::combat::types::EnemyType::PvpStation),
        }
    } else {
        combat_begin_ctx.clone()
    };
    let combat_begin_rows = |crew: &CrewConfiguration| {
        passing_effects_for_timing(crew, TimingWindow::CombatBegin, &combat_begin_ctx, named)
    };
    let mut combat_begin_filtered = combat_begin_rows(&attacker_crew);
    let bridge_ability_effectiveness_add =
        crate::combat::abilities::sum_bridge_ability_effectiveness_add(&combat_begin_filtered);
    if bridge_ability_effectiveness_add > 0.0 {
        crate::combat::abilities::scale_crew_bridge_ability_effects(
            attacker_crew.to_mut(),
            bridge_ability_effectiveness_add,
        );
        // Re-read combat-begin seats after Pike-style bridge scaling so bypass fractions match crew.
        combat_begin_filtered = combat_begin_rows(&attacker_crew);
    }
    let attacker_effects = |crew: &CrewConfiguration, timing: TimingWindow| {
        setup_effects_for_timing(crew, timing, &combat_begin_ctx, named)
    };
    // The captain maneuver multiplier below does not reach combat-begin rows, which grant it.
    let combat_begin_effects = attacker_effects(&attacker_crew, TimingWindow::CombatBegin);
    let incoming_shot_deflection =
        combat_begin_filtered
            .iter()
            .fold(0u32, |total, effect| match effect.effect {
                AbilityEffect::IncomingShotDeflection(shots) => total.saturating_add(shots),
                _ => total,
            });
    let conqueror_borg_beam_suppression = combat_begin_filtered
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::ConquerorBorgBeamSuppression));
    let attacker_immune_to_dilithium_destabilization = combat_begin_filtered
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::DilithiumDestabilizationImmunity));
    let attacker_suppresses_borg_cutting_beam = combat_begin_filtered
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::BorgCuttingBeamSuppression));
    let effective_conqueror_borg_beam_suppression =
        effective_conqueror_borg_beam_suppression(conqueror_borg_beam_suppression, &attacker.id);
    let quantum_beam_instant_loss = quantum_resonance_beam_instant_loss(
        defender_is_npc_hostile,
        config.defender_hostile_tag_mask,
        effective_conqueror_borg_beam_suppression,
        &attacker.id,
    );
    let evo_assim_instant_loss = evolutionary_assimilation_instant_loss(
        defender_is_npc_hostile,
        config.defender_hostile_tag_mask,
        conqueror_borg_beam_suppression,
        &config.attacker_roster_officer_ids,
    );

    let hostile_engagement_defensive =
        sum_hostile_engagement_defensive_bonus(&combat_begin_filtered);
    let attacker_mitigation_additive =
        sum_mitigation_additive(&combat_begin_filtered) + hostile_engagement_defensive;
    let attacker_accuracy_bonus = sum_accuracy_bonus(&combat_begin_filtered);
    let attacker_dodge_bonus =
        sum_dodge_bonus(&combat_begin_filtered) + hostile_engagement_defensive;
    let captain_maneuver_multiplier =
        captain_maneuver_multiplier_from_effects(&combat_begin_filtered);
    if captain_maneuver_multiplier != 1.0 {
        scale_crew_captain_maneuver_effects(attacker_crew.to_mut(), captain_maneuver_multiplier);
    }
    let opponent_captain_maneuver_multiplier =
        opponent_captain_maneuver_multiplier_from_effects(&combat_begin_filtered);
    if opponent_captain_maneuver_multiplier != 1.0 {
        scale_crew_captain_maneuver_effects(
            defender_crew.to_mut(),
            opponent_captain_maneuver_multiplier,
        );
    }

    // Trace events report every round-start row and breach rates ignore conditions, so both come
    // from the crew itself rather than from the folded lists below.
    let raw_round_start_effects_len =
        seats_active_at(&attacker_crew, TimingWindow::RoundStart).count();
    let breach_crit_chance_per_hit = sum_breach_cumulative_crit_chance_per_hit(&attacker_crew);
    let breach_crit_damage_per_crit = sum_breach_cumulative_crit_damage_per_crit(&attacker_crew);
    let round_start_effects = attacker_effects(&attacker_crew, TimingWindow::RoundStart);
    let attack_phase_effects = attacker_effects(&attacker_crew, TimingWindow::AttackPhase);
    let defense_phase_effects = attacker_effects(&attacker_crew, TimingWindow::DefensePhase);
    let round_end_effects = attacker_effects(&attacker_crew, TimingWindow::RoundEnd);
    let after_subround_effects = attacker_effects(&attacker_crew, TimingWindow::AfterSubround);
    let shield_break_effects = attacker_effects(&attacker_crew, TimingWindow::ShieldBreak);
    let self_shield_break_effects = attacker_effects(&attacker_crew, TimingWindow::SelfShieldBreak);
    let kill_effects = attacker_effects(&attacker_crew, TimingWindow::Kill);
    let hull_breach_effects = attacker_effects(&attacker_crew, TimingWindow::HullBreach);
    let receive_damage_effects = attacker_effects(&attacker_crew, TimingWindow::ReceiveDamage);
    let combat_end_effects = attacker_effects(&attacker_crew, TimingWindow::CombatEnd);

    let defender_effects = |timing: TimingWindow| {
        setup_effects_for_timing(&defender_crew, timing, &defender_begin_ctx, named)
    };
    let mut defender_combat_begin_effects = defender_effects(TimingWindow::CombatBegin);
    // Keep defender-owned protection on the receiving side of outbound shots.
    let defender_combat_begin_damage_defenses = defender_combat_begin_effects
        .extract_if(.., |effect| {
            matches!(effect.effect, AbilityEffect::InfusionMitigation(_))
                || (defender_is_npc_hostile
                    && matches!(effect.effect, AbilityEffect::IsolyticDefenseBonus(_)))
        })
        .collect();
    let defender_round_start_effects = defender_effects(TimingWindow::RoundStart);
    let defender_attack_phase_effects = defender_effects(TimingWindow::AttackPhase);
    let defender_defense_phase_effects = defender_effects(TimingWindow::DefensePhase);
    let mut defender_shield_break_effects = defender_effects(TimingWindow::ShieldBreak);
    if defender_is_player_ship {
        defender_shield_break_effects.extend(defender_effects(TimingWindow::SelfShieldBreak));
    }
    let defender_round_end_effects = defender_effects(TimingWindow::RoundEnd);
    let defender_receive_damage_effects = defender_effects(TimingWindow::ReceiveDamage);

    let attacker_has_weapon_scoped_effects = combat_begin_effects
        .iter()
        .chain(round_start_effects.iter())
        .any(|e| e.weapon_scope != WeaponTypeScope::All);
    let round_start_has_post_proc_conditions = round_start_effects.iter().any(|e| {
        e.condition
            .as_ref()
            .is_some_and(condition_depends_on_post_proc_status)
    });
    let has_round_base_defense_or_pierce_rows = combat_begin_effects
        .iter()
        .chain(round_start_effects.iter())
        .any(|e| {
            matches!(
                e.effect,
                AbilityEffect::BaseMitigationStatsBonus(_)
                    | AbilityEffect::ChanceBaseMitigationStatsBonus { .. }
                    | AbilityEffect::CumulativeBaseMitigationStatsBonus(_)
                    | AbilityEffect::HostileBaseDefenseStatsReduction(_)
                    | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(_)
                    | AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                    | AbilityEffect::HostileAllDefensesFlatSub { .. }
                    | AbilityEffect::BasePiercingStatsBonus(_)
                    | AbilityEffect::BaseArmorPiercingBonus(_)
                    | AbilityEffect::BaseShieldPiercingBonus(_)
                    | AbilityEffect::BaseAccuracyBonus(_)
                    | AbilityEffect::CumulativeBaseAccuracyBonus(_)
                    | AbilityEffect::CumulativeBasePiercingStatsBonus(_)
                    | AbilityEffect::BaseArmorBonus(_)
                    | AbilityEffect::BaseDodgeBonus(_)
                    | AbilityEffect::BaseMitigationStatsAdd(_)
                    | AbilityEffect::HostileBasePiercingStatsReduction(_)
                    | AbilityEffect::HostileBaseArmorPiercingReduction(_)
                    | AbilityEffect::BaseArmorPiercingAdd(_)
                    | AbilityEffect::PreAllDefenseAdd { .. }
                    | AbilityEffect::PreAllPiercingAdd { .. }
                    | AbilityEffect::ReactiveDefenseDelta {
                        target: CrewStatScaledTarget::AllDefensesPreAll
                            | CrewStatScaledTarget::BaseArmorPreAll
                            | CrewStatScaledTarget::BaseShieldDeflectionPreAll
                            | CrewStatScaledTarget::BaseDodgePreAll
                            | CrewStatScaledTarget::AllPiercingPreAll
                            | CrewStatScaledTarget::BaseArmorPiercingPreAll
                            | CrewStatScaledTarget::BaseShieldPiercingPreAll
                            | CrewStatScaledTarget::BaseAccuracyPreAll
                            | CrewStatScaledTarget::DefenderAllDefensesFlatSub,
                        on_hit: false,
                        ..
                    }
            )
        });
    let defender_has_round_base_defense_or_pierce_rows = defender_combat_begin_effects
        .iter()
        .chain(defender_round_start_effects.iter())
        .any(|e| {
            matches!(
                e.effect,
                AbilityEffect::HostileBaseDefenseStatsReduction(_)
                    | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(_)
                    | AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                    | AbilityEffect::BasePiercingStatsBonus(_)
                    | AbilityEffect::BaseArmorPiercingBonus(_)
                    | AbilityEffect::BaseShieldPiercingBonus(_)
                    | AbilityEffect::BaseAccuracyBonus(_)
                    | AbilityEffect::CumulativeBaseAccuracyBonus(_)
                    | AbilityEffect::HostileBaseArmorPiercingReduction(_)
                    | AbilityEffect::CumulativeBasePiercingStatsBonus(_)
            )
        });
    let has_max_hp_multiplier_effects = combat_begin_effects
        .iter()
        .chain(round_start_effects.iter())
        .chain(attack_phase_effects.iter())
        .any(|e| {
            matches!(
                e.effect,
                AbilityEffect::HullHpMultiplier(_) | AbilityEffect::ShieldHpMultiplier(_)
            )
        });
    let attack_phase_has_per_shot_triggers = attack_phase_effects.iter().any(|e| {
        matches!(
            e.effect,
            AbilityEffect::Assimilated { .. }
                | AbilityEffect::HullBreach { .. }
                | AbilityEffect::DefenderFireDelay { .. }
                | AbilityEffect::Burning { .. }
        )
    });
    let attack_phase_has_on_hit_timed_bonuses = attack_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::OnHitTimedBonus { .. }));
    let attack_phase_has_on_hit_crit_chance_reduction = attack_phase_effects.iter().any(|e| {
        matches!(
            e.effect,
            AbilityEffect::TimedHostileCritChanceReduction {
                cumulative: true,
                ..
            }
        )
    });
    let defender_attack_phase_has_on_hit_crit_chance_reduction =
        defender_attack_phase_effects.iter().any(|e| {
            matches!(
                e.effect,
                AbilityEffect::TimedHostileCritChanceReduction {
                    cumulative: true,
                    ..
                }
            )
        });
    let attack_phase_has_on_hit_pre_all_piercing = attack_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::OnHitPreAllPiercingAdd { .. }));
    let attack_phase_has_on_hit_base_armor_piercing = attack_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::OnHitBaseArmorPiercingBonus(_)));
    let attack_phase_has_on_hit_shield_drain = attack_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::OnHitDefenderShieldDrainFlat(_)));
    let attack_phase_has_on_hit_hostile_all_defenses_flat_sub = attack_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::OnHitHostileAllDefensesFlatSub(_)));
    let attack_phase_has_on_hit_reactive_defense_delta = attack_phase_effects.iter().any(|e| {
        matches!(
            e.effect,
            AbilityEffect::ReactiveDefenseDelta { on_hit: true, .. }
        )
    });
    let attacker_has_round_start_reactive_defense_delta = round_start_effects.iter().any(|e| {
        matches!(
            e.effect,
            AbilityEffect::ReactiveDefenseDelta { on_hit: false, .. }
        )
    });
    let attacker_has_flat_weapon_damage_pre_crit = combat_begin_effects
        .iter()
        .chain(round_start_effects.iter())
        .any(|e| {
            matches!(
                e.effect,
                AbilityEffect::FlatWeaponDamagePreCrit { .. }
                    | AbilityEffect::ReactiveDefenseDelta {
                        target: CrewStatScaledTarget::WeaponDamageFlatPreCrit,
                        on_hit: false,
                        ..
                    }
            )
        });
    let attacker_has_combat_begin_chance_defenses = combat_begin_effects.iter().any(|e| {
        matches!(
            e.effect,
            AbilityEffect::ChanceBaseMitigationStatsBonus { .. }
                | AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                | AbilityEffect::ChanceAttackerShieldMitigationBonus { .. }
        )
    });
    let defender_has_combat_begin_chance_defenses = defender_combat_begin_effects.iter().any(|e| {
        matches!(
            e.effect,
            AbilityEffect::ChanceHostileBaseDefenseStatsReduction { .. }
                | AbilityEffect::ChanceAttackerShieldMitigationBonus { .. }
        )
    });
    let attacker_has_round_start_flat_shield_drain = round_start_effects.iter().any(|e| {
        matches!(
            e.effect,
            AbilityEffect::DefenderShieldDrainFlat(_)
                | AbilityEffect::ReactiveDefenseDelta {
                    target: CrewStatScaledTarget::DefenderShieldDrainFlat,
                    on_hit: false,
                    ..
                }
        )
    });
    let defender_has_round_start_flat_shield_drain = defender_round_start_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::DefenderShieldDrainFlat(_)));
    let attacker_has_round_start_hull_max_drain = round_start_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::DefenderHullMaxDrainPerRound(_)));
    let defender_has_round_start_hull_max_drain = defender_round_start_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::DefenderHullMaxDrainPerRound(_)));
    let attack_phase_has_on_hit_crit_stacks = attack_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::OnHitCritDamageStack { .. }));
    let defense_phase_has_burning = defense_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::Burning { .. }));
    let defender_inbound_defense_has_burning = defender_defense_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::Burning { .. }));
    let defense_phase_has_damage_taken_crit_stacks = defense_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::DamageTakenCritStack { .. }));
    let defender_inbound_defense_has_damage_taken_crit_stacks = defender_defense_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::DamageTakenCritStack { .. }));
    let defense_phase_has_reactive_damage_taken = defense_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::ReactiveDamageTaken { .. }));
    let defender_inbound_defense_has_reactive_damage_taken = defender_defense_phase_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::ReactiveDamageTaken { .. }));
    let grants_shots_entry = |e: &ActiveAbilityEffect| {
        matches!(
            e.effect,
            AbilityEffect::ShotsBonus { .. } | AbilityEffect::TimedFlatShotsBonus { .. }
        )
    };
    let attacker_has_shots_bonus = combat_begin_filtered
        .iter()
        .chain(round_start_effects.iter())
        .any(grants_shots_entry);
    let attacker_has_flat_shots_bonus = combat_begin_effects
        .iter()
        .chain(round_start_effects.iter())
        .any(|e| matches!(e.effect, AbilityEffect::FlatShotsBonus(_)));
    let attacker_has_hostile_isolytic_damage_reduction = combat_begin_effects
        .iter()
        .chain(round_start_effects.iter())
        .any(|e| matches!(e.effect, AbilityEffect::HostileIsolyticDamageReduction(_)));
    let attacker_has_round_end_hostile_dodge_reduction = round_end_effects.iter().any(|e| {
        matches!(
            e.effect,
            AbilityEffect::CumulativeHostileBaseDodgeReduction(_)
        )
    });
    let defender_has_combat_begin_shots_bonus =
        defender_combat_begin_effects.iter().any(grants_shots_entry);
    let defender_has_shots_bonus = defender_round_start_effects.iter().any(grants_shots_entry);
    let defender_has_flat_shots_bonus = defender_combat_begin_effects
        .iter()
        .chain(defender_round_start_effects.iter())
        .any(|e| matches!(e.effect, AbilityEffect::FlatShotsBonus(_)));
    let defender_has_on_hit_stacks = defender_combat_begin_effects
        .iter()
        .chain(defender_round_start_effects.iter())
        .chain(defender_attack_phase_effects.iter())
        .chain(defender_defense_phase_effects.iter())
        .any(|e| matches!(e.effect, AbilityEffect::DefenderOnHitStack { .. }));
    let defender_has_combat_begin_burning = defender_combat_begin_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::Burning { .. }));
    let defender_has_combat_begin_hull_breach = defender_combat_begin_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::HullBreach { .. }));
    let defender_self_morale_duration =
        crate::combat::abilities::hostile_self_morale_duration(&defender_crew);
    let defender_engagement_round_limit =
        crate::combat::abilities::hostile_engagement_round_limit(&defender_crew)
            .unwrap_or(MAX_COMBAT_ROUNDS);
    let defender_has_denticle_blade = defender_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileDenticleBladeHeavyArtillery { .. }
        )
    });
    let defender_has_lethal_combat_begin = defender_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileLethalCombatBegin { .. }
        )
    });
    let defender_has_kemocite = defender_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileKemociteWeaponry { .. }
        )
    });
    let defender_has_lethal_end_of_round = defender_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileLethalEndOfRound { .. }
        )
    });
    let defender_has_borg_cutting_beam = defender_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileLethalEndOfRound {
                prevent_when_cutting_beam_suppressed: true,
                ..
            }
        )
    });
    let defender_has_crit_damage_reduction = defender_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileCritDamageReduction { .. }
                | AbilityEffect::CritMitigationRating(_)
        )
    });
    let attacker_has_shield_drain = attacker_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::DefenderShieldDrainPerRound { .. }
        )
    });
    let attacker_has_hostile_counter_debuff = attacker_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileCounterStatDebuff { .. }
        )
    });
    let attacker_has_hostile_crit_damage_reduction = attacker_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileCritDamageReduction { .. }
                | AbilityEffect::CritMitigationRating(_)
        )
    });
    let attacker_has_hostile_crit_chance_reduction = attacker_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileCritChanceReduction(_)
                | AbilityEffect::TimedHostileCritChanceReduction { .. }
        )
    });
    let defender_has_hostile_crit_chance_reduction = defender_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileCritChanceReduction(_)
                | AbilityEffect::TimedHostileCritChanceReduction { .. }
        )
    });
    let attacker_has_opponent_weapon_damage_reduction = attacker_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::OpponentWeaponDamageReduction { .. }
        )
    });
    let defender_has_opponent_weapon_damage_reduction = defender_crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::OpponentWeaponDamageReduction { .. }
        )
    });
    let attacker_has_apex_barrier_bonus = attacker_crew
        .seats
        .iter()
        .any(|s| matches!(s.ability.effect, AbilityEffect::ApexBarrierBonus(_)));
    let round_end_has_burning = round_end_effects
        .iter()
        .any(|e| matches!(e.effect, AbilityEffect::Burning { .. }));
    let has_galaxy_growth = round_start_effects.iter().any(|e| {
        matches!(
            e.effect,
            AbilityEffect::GalaxyAdditiveWeaponDamageGrowth { .. }
        )
    });

    let defender_isolytic_vulnerability =
        crate::combat::abilities::hostile_isolytic_vulnerability_active(&defender_crew);
    let defender_negates_standard_damage =
        crate::combat::abilities::hostile_negates_standard_damage_active(&defender_crew);
    let defender_shield_restore_on_deplete =
        crate::combat::abilities::hostile_shield_restore_on_deplete_active(&defender_crew);
    let defender_polaron_damage_bonus =
        crate::combat::abilities::hostile_polaron_damage_bonus_active(
            &defender_crew,
            config.attacker_owner_faction,
            defender_faction,
            attacker_ship_type,
            defender_ship_type,
        );
    let faction_gate_instant_loss = crate::combat::abilities::hostile_faction_gate_instant_loss(
        &defender_crew,
        config.attacker_owner_faction,
        &attacker.id,
    );
    let lethal_attacker_officer_instant_loss =
        crate::combat::abilities::hostile_lethal_attacker_officer_instant_loss(
            &defender_crew,
            &attacker_crew,
            &config.attacker_roster_officer_ids,
        );
    let lethal_on_weapon_hit_officer =
        crate::combat::abilities::hostile_lethal_on_weapon_hit_officer(
            &defender_crew,
            &attacker_crew,
            &config.attacker_roster_officer_ids,
        );
    let attacker_shield_mitigation_forced_zero =
        crate::combat::abilities::hostile_attacker_shield_mitigation_zero_active(&defender_crew);
    let outbound_final_damage_factor = 1.0
        - crate::combat::abilities::hostile_final_damage_reduction_from_defender_crew(
            &defender_crew,
        );
    let defender_shield_damage_routing_regen =
        crate::combat::abilities::hostile_shield_damage_routing_regen(&defender_crew);
    let (defender_full_shield_regen_each_round, defender_full_hull_regen_each_round) =
        crate::combat::abilities::hostile_full_regen_unless_attacker_ship(
            &defender_crew,
            &attacker.id,
        )
        .unwrap_or((false, false));
    // Only tag-gated ship-hull bypass seats count as the routing's designed counter; the
    // officer/FT bypass accumulator channel is ignored while routing is active ("cannot be
    // altered by officers, Forbidden Tech…").
    let shield_routing_counter_bypass = if defender_shield_damage_routing_regen.is_some() {
        crate::combat::abilities::shield_routing_counter_bypass_fraction(
            &attacker_crew,
            &combat_begin_ctx,
        )
    } else {
        0.0
    };

    let attacker_loop_seats = CrewConfiguration {
        seats: attacker_crew
            .seats
            .iter()
            .filter(|seat| fight_loop_reads_seat(&seat.ability.effect))
            .cloned()
            .collect(),
    };

    PreCombatSetup {
        attacker: attacker.clone(),
        defender: defender.clone(),
        config: config.clone(),
        attacker_loop_seats,
        defender_crew: defender_crew.into_owned(),
        defender_faction,
        defender_ship_type,
        attacker_ship_type,
        defender_is_npc_hostile,
        defender_is_player_ship,
        attacker_tal_assigned_captain_or_bridge,
        combat_begin_effects,
        combat_begin_ctx,
        defender_begin_ctx,
        combat_begin_filtered,
        incoming_shot_deflection,
        attacker_mitigation_additive,
        attacker_accuracy_bonus,
        attacker_dodge_bonus,
        conqueror_borg_beam_suppression,
        effective_conqueror_borg_beam_suppression,
        attacker_immune_to_dilithium_destabilization,
        attacker_suppresses_borg_cutting_beam,
        quantum_beam_instant_loss,
        evo_assim_instant_loss,
        faction_gate_instant_loss,
        lethal_attacker_officer_instant_loss,
        lethal_on_weapon_hit_officer,
        defender_isolytic_vulnerability,
        defender_negates_standard_damage,
        defender_shield_restore_on_deplete,
        defender_polaron_damage_bonus,
        attacker_shield_mitigation_forced_zero,
        outbound_final_damage_factor,
        defender_shield_damage_routing_regen,
        defender_full_shield_regen_each_round,
        defender_full_hull_regen_each_round,
        shield_routing_counter_bypass,
        round_start_effects,
        attack_phase_effects,
        defense_phase_effects,
        round_end_effects,
        after_subround_effects,
        shield_break_effects,
        self_shield_break_effects,
        kill_effects,
        hull_breach_effects,
        receive_damage_effects,
        combat_end_effects,
        defender_combat_begin_effects,
        defender_combat_begin_damage_defenses,
        defender_round_start_effects,
        defender_attack_phase_effects,
        defender_defense_phase_effects,
        defender_shield_break_effects,
        defender_round_end_effects,
        defender_receive_damage_effects,
        attacker_ship_id_arc,
        engagement_enemy_types_arc,
        officer_stat_round,
        raw_round_start_effects_len,
        breach_crit_chance_per_hit,
        breach_crit_damage_per_crit,
        attacker_has_weapon_scoped_effects,
        round_start_has_post_proc_conditions,
        has_round_base_defense_or_pierce_rows,
        defender_has_round_base_defense_or_pierce_rows,
        has_max_hp_multiplier_effects,
        attack_phase_has_per_shot_triggers,
        attack_phase_has_on_hit_timed_bonuses,
        attack_phase_has_on_hit_crit_chance_reduction,
        defender_attack_phase_has_on_hit_crit_chance_reduction,
        attack_phase_has_on_hit_pre_all_piercing,
        attack_phase_has_on_hit_base_armor_piercing,
        attack_phase_has_on_hit_shield_drain,
        attack_phase_has_on_hit_hostile_all_defenses_flat_sub,
        attack_phase_has_on_hit_reactive_defense_delta,
        attacker_has_round_start_reactive_defense_delta,
        attacker_has_flat_weapon_damage_pre_crit,
        attacker_has_combat_begin_chance_defenses,
        defender_has_combat_begin_chance_defenses,
        attacker_has_round_start_flat_shield_drain,
        defender_has_round_start_flat_shield_drain,
        attacker_has_round_start_hull_max_drain,
        defender_has_round_start_hull_max_drain,
        attack_phase_has_on_hit_crit_stacks,
        defense_phase_has_burning,
        defender_inbound_defense_has_burning,
        defense_phase_has_damage_taken_crit_stacks,
        defender_inbound_defense_has_damage_taken_crit_stacks,
        defense_phase_has_reactive_damage_taken,
        defender_inbound_defense_has_reactive_damage_taken,
        attacker_has_shots_bonus,
        attacker_has_flat_shots_bonus,
        attacker_has_hostile_isolytic_damage_reduction,
        attacker_has_round_end_hostile_dodge_reduction,
        defender_has_combat_begin_shots_bonus,
        defender_has_shots_bonus,
        defender_has_flat_shots_bonus,
        defender_has_on_hit_stacks,
        defender_has_combat_begin_burning,
        defender_has_combat_begin_hull_breach,
        defender_self_morale_duration,
        defender_engagement_round_limit,
        defender_has_denticle_blade,
        defender_has_lethal_combat_begin,
        defender_has_kemocite,
        defender_has_lethal_end_of_round,
        defender_has_borg_cutting_beam,
        defender_has_crit_damage_reduction,
        attacker_has_shield_drain,
        attacker_has_hostile_counter_debuff,
        attacker_has_hostile_crit_damage_reduction,
        attacker_has_hostile_crit_chance_reduction,
        defender_has_hostile_crit_chance_reduction,
        attacker_has_opponent_weapon_damage_reduction,
        defender_has_opponent_weapon_damage_reduction,
        attacker_has_apex_barrier_bonus,
        round_end_has_burning,
        has_galaxy_growth,
    }
}

/// Whether a fight sums this effect from the attacker's crew itself, rather than from the effect
/// lists per timing window. Some of these sums run for every volley, so the setup keeps their seats
/// apart from the many seats without such an effect.
fn fight_loop_reads_seat(effect: &AbilityEffect) -> bool {
    matches!(
        effect,
        AbilityEffect::ApexBarrierBonus(_)
            | AbilityEffect::CritMitigationRating(_)
            | AbilityEffect::DefenderShieldDrainPerRound { .. }
            | AbilityEffect::HostileCounterStatDebuff { .. }
            | AbilityEffect::HostileCritChanceReduction(_)
            | AbilityEffect::HostileCritDamageReduction { .. }
            | AbilityEffect::OpponentWeaponDamageReduction { .. }
            | AbilityEffect::TimedHostileCritChanceReduction { .. }
    )
}

/// Reusable per-worker scratch buffers across Monte Carlo trials for a single [`PreCombatSetup`].
///
/// Reuses the attacker [`Combatant`] allocation, per-trial dynamic effect vectors, and a
/// pre-built [`CombatContext`] (eliminating per-round `Arc::clone`/`Arc::drop` atomic traffic
/// across Rayon workers). Reset scalars and `.clear()` vectors at trial start so repeated trials
/// with `TraceMode::Off` perform zero heap allocations.
pub(crate) struct CombatTrialScratch {
    attacker: Option<Combatant>,
    shots_bonus_entries: Vec<ShotsBonusEntry>,
    defender_shots_bonus_entries: Vec<ShotsBonusEntry>,
    defender_on_hit_stack_entries: Vec<DefenderOnHitStackEntry>,
    on_hit_timed_bonuses: Vec<OnHitTimedBonusEntry>,
    attacker_damage_taken_crit_stacks: Vec<DamageTakenCritStack>,
    defender_damage_taken_crit_stacks: Vec<DamageTakenCritStack>,
    attacker_reactive_stacks: Vec<ReactiveDamageTakenStack>,
    defender_reactive_stacks: Vec<ReactiveDamageTakenStack>,
    attacker_timed_crit_red: Vec<TimedCritChanceReduction>,
    defender_timed_crit_red: Vec<TimedCritChanceReduction>,
    attacker_cb_chance_shield_mit: Vec<(f64, u32)>,
    defender_cb_chance_shield_mit: Vec<(f64, u32)>,
    defender_shield_break_carry: Vec<usize>,
    galaxy_growth_by_source: Vec<f64>,
    combat_ctx: CombatContext,
    aux_ctx: CombatContext,
    defender_aux_ctx: CombatContext,
    outbound_mitigation_memo: MitigationMemo,
    counter_mitigation_memo: MitigationMemo,
}

impl CombatTrialScratch {
    pub(crate) fn for_setup(setup: &PreCombatSetup) -> Self {
        let attacker = if setup.has_max_hp_multiplier_effects || setup.officer_stat_round.is_some()
        {
            Some(setup.attacker.clone())
        } else {
            None
        };
        let galaxy_growth_by_source = if setup.has_galaxy_growth {
            vec![0.0; setup.round_start_effects.len()]
        } else {
            Vec::new()
        };
        Self {
            attacker,
            shots_bonus_entries: Vec::new(),
            defender_shots_bonus_entries: Vec::new(),
            defender_on_hit_stack_entries: Vec::new(),
            on_hit_timed_bonuses: Vec::new(),
            attacker_damage_taken_crit_stacks: Vec::new(),
            defender_damage_taken_crit_stacks: Vec::new(),
            attacker_reactive_stacks: Vec::new(),
            defender_reactive_stacks: Vec::new(),
            attacker_timed_crit_red: Vec::new(),
            defender_timed_crit_red: Vec::new(),
            attacker_cb_chance_shield_mit: Vec::new(),
            defender_cb_chance_shield_mit: Vec::new(),
            defender_shield_break_carry: Vec::new(),
            galaxy_growth_by_source,
            combat_ctx: setup.combat_begin_ctx.clone(),
            aux_ctx: setup.combat_begin_ctx.clone(),
            defender_aux_ctx: setup.defender_begin_ctx.clone(),
            outbound_mitigation_memo: MitigationMemo::default(),
            counter_mitigation_memo: MitigationMemo::default(),
        }
    }

    #[inline]
    pub(crate) fn attacker_hull_health(&self, setup: &PreCombatSetup) -> f64 {
        self.attacker
            .as_ref()
            .map_or(setup.attacker.hull_health, |a| a.hull_health)
    }

    #[inline]
    fn reset_for_trial(&mut self, setup: &PreCombatSetup) {
        if let Some(attacker) = self.attacker.as_mut() {
            attacker.hull_health = setup.attacker.hull_health;
            attacker.shield_health = setup.attacker.shield_health;
        }
        self.shots_bonus_entries.clear();
        self.defender_shots_bonus_entries.clear();
        self.defender_on_hit_stack_entries.clear();
        self.on_hit_timed_bonuses.clear();
        self.attacker_damage_taken_crit_stacks.clear();
        self.defender_damage_taken_crit_stacks.clear();
        self.attacker_reactive_stacks.clear();
        self.defender_reactive_stacks.clear();
        self.attacker_timed_crit_red.clear();
        self.defender_timed_crit_red.clear();
        self.attacker_cb_chance_shield_mit.clear();
        self.defender_cb_chance_shield_mit.clear();
        self.defender_shield_break_carry.clear();
        if setup.has_galaxy_growth {
            if self.galaxy_growth_by_source.len() != setup.round_start_effects.len() {
                self.galaxy_growth_by_source
                    .resize(setup.round_start_effects.len(), 0.0);
            }
            self.galaxy_growth_by_source.fill(0.0);
        } else {
            self.galaxy_growth_by_source.clear();
        }
    }
}

/// Run a single combat trial from a precomputed [`PreCombatSetup`] with a specific seed.
/// All immutable setup is reused; only per-trial mutable state is freshly initialized.
pub fn simulate_combat_from_setup(setup: &PreCombatSetup, seed: u64) -> SimulationResult {
    let mut scratch = CombatTrialScratch::for_setup(setup);
    simulate_combat_from_setup_with_scratch(setup, seed, &mut scratch)
}

/// Optimizer-oriented trial entry point that reuses one [`CombatTrialScratch`] across many seeds.
pub(crate) fn simulate_combat_from_setup_with_scratch(
    setup: &PreCombatSetup,
    seed: u64,
    scratch: &mut CombatTrialScratch,
) -> SimulationResult {
    simulate_combat_from_setup_with_damage(
        setup,
        seed,
        setup.config.initial_attacker_hull_damage,
        scratch,
    )
}

/// The seed and carried hull damage vary per fight. Neither affects setup or effect folding.
pub(crate) fn simulate_combat_from_setup_with_damage(
    setup: &PreCombatSetup,
    seed: u64,
    initial_attacker_hull_damage: f64,
    scratch: &mut CombatTrialScratch,
) -> SimulationResult {
    scratch.reset_for_trial(setup);
    let mut attacker: std::borrow::Cow<'_, Combatant> = match scratch.attacker.take() {
        Some(owned) => std::borrow::Cow::Owned(owned),
        None => std::borrow::Cow::Borrowed(&setup.attacker),
    };
    let config = &setup.config;
    let defender = &setup.defender;
    let attacker_crew = &setup.attacker_loop_seats;
    let defender_crew = &setup.defender_crew;
    let attacker_ship_type = setup.attacker_ship_type;
    let defender_is_npc_hostile = setup.defender_is_npc_hostile;

    let mut rng = Rng::new(seed);
    let mut trace = TraceCollector::new(matches!(config.trace_mode, TraceMode::Events));
    let emit_snapshots = config.emit_state_snapshots && trace.is_enabled();
    let use_experimental_simd_damage_after_apex_base = avx2_supported() && !trace.is_enabled();
    let max_att_hull = attacker.hull_health.max(0.0);
    let breach_crit_chance_per_hit = setup.breach_crit_chance_per_hit;
    let breach_crit_damage_per_crit = setup.breach_crit_damage_per_crit;
    let mut st = CombatRunState {
        total_hull_damage: 0.0,
        total_shield_damage: 0.0,
        total_isolytic_damage: 0.0,
        defender_shield_remaining: defender.shield_health.max(0.0),
        attacker_shield_remaining: attacker.shield_health.max(0.0),
        // A conditional max-hull bonus can make the carried damage exceed the
        // unbuffed maximum while the ship still has hull. Do not erase it before
        // the combat-begin max-HP effects have been applied.
        total_attacker_hull_damage: initial_attacker_hull_damage.max(0.0),
        attacker_hull_gross_damage_this_round: 0.0,
        attacker_hull_gross_damage_last_round: 0.0,
        attacker_shield_gross_damage_this_round: 0.0,
        attacker_shield_gross_damage_last_round: 0.0,
        defender_hull_breach_rounds: 0,
        breach_hits: 0,
        breach_crits: 0,
        defender_burning_rounds: 0,
        attacker_hull_breach_rounds: 0,
        attacker_burning_rounds: 0,
        assimilated_rounds_remaining: 0,
        defender_assimilated_rounds_remaining: 0,
        attacker_morale_rounds_remaining: 0,
        defender_morale_rounds_remaining: 0,
        shots_bonus_entries: std::mem::take(&mut scratch.shots_bonus_entries),
        defender_shots_bonus_entries: std::mem::take(&mut scratch.defender_shots_bonus_entries),
        defender_on_hit_stack_entries: std::mem::take(&mut scratch.defender_on_hit_stack_entries),
        on_hit_crit_stack_expires: [0; MAX_TRACKED_WEAPON_SLOTS],
        on_hit_crit_stack_bonus: 0.0,
        on_hit_timed_bonuses: std::mem::take(&mut scratch.on_hit_timed_bonuses),
        attacker_damage_taken_crit_stacks: std::mem::take(
            &mut scratch.attacker_damage_taken_crit_stacks,
        ),
        defender_damage_taken_crit_stacks: std::mem::take(
            &mut scratch.defender_damage_taken_crit_stacks,
        ),
        attacker_reactive_stacks: std::mem::take(&mut scratch.attacker_reactive_stacks),
        defender_reactive_stacks: std::mem::take(&mut scratch.defender_reactive_stacks),
        attacker_timed_crit_red: std::mem::take(&mut scratch.attacker_timed_crit_red),
        defender_timed_crit_red: std::mem::take(&mut scratch.defender_timed_crit_red),
        defender_weapon_next_fire_round: std::array::from_fn(|slot| {
            match defender.weapon_firing_schedule(slot) {
                Some(schedule) if schedule.first_round > 0 && schedule.interval_rounds > 0 => {
                    schedule.first_round
                }
                Some(_) => u32::MAX,
                None => 1,
            }
        }),
        defender_reload_delay_this_round: 0,
        defender_reload_delay_pending: 0,
        defender_kemocite_stacks: 0,
        defender_denticle_blade_active: false,
        attacker_hull_hp_multiplier_factor: 1.0,
        attacker_shield_hp_multiplier_factor: 1.0,
        attacker_cum_opp_wd_red: ShotsBonusSums::default(),
        defender_cum_opp_wd_red: ShotsBonusSums::default(),
        attacker_cum_base_mitigation_bonus: 0.0,
        attacker_cum_base_piercing_bonus: 0.0,
        attacker_cum_base_armor_piercing_bonus: 0.0,
        attacker_cum_base_accuracy_bonus: 0.0,
        attacker_cum_hostile_base_defense_reduction: 0.0,
        attacker_cum_hostile_base_dodge_reduction: 0.0,
        attacker_cum_hostile_all_defenses_flat_sub: 0.0,
        own_shield_break_grants: 0,
        enemy_shield_break_grants: 0,
        defender_cum_base_piercing_bonus: 0.0,
        defender_cum_base_accuracy_bonus: 0.0,
        defender_cum_hostile_base_defense_reduction: 0.0,
        attacker_cum_pre_all_def: DefenderStats::default(),
        attacker_cum_pre_all_pierce: AttackerStats::default(),
        attacker_cb_flat_weapon_damage: ShotsBonusSums::default(),
        attacker_cum_flat_weapon_damage: ShotsBonusSums::default(),
        attacker_cum_hostile_crit_chance_reduction: 0.0,
        defender_cum_hostile_crit_chance_reduction: 0.0,
        attacker_cb_chance_base_mitigation_bonus: 0.0,
        attacker_cb_chance_hostile_base_defense_reduction: 0.0,
        defender_cb_chance_hostile_base_defense_reduction: 0.0,
        attacker_cb_chance_shield_mit: std::mem::take(&mut scratch.attacker_cb_chance_shield_mit),
        defender_cb_chance_shield_mit: std::mem::take(&mut scratch.defender_cb_chance_shield_mit),
        defender_effective_max_hull: defender.hull_health.max(0.0),
        attacker_effective_max_hull: attacker.hull_health.max(0.0),
    };

    // Re-use precomputed effects from setup
    let combat_begin_effects = &setup.combat_begin_effects;
    let combat_begin_filtered = &setup.combat_begin_filtered;
    let attacker_mitigation_additive = setup.attacker_mitigation_additive;
    let attacker_accuracy_bonus = setup.attacker_accuracy_bonus;
    let attacker_dodge_bonus = setup.attacker_dodge_bonus;
    let shield_break_effects = &setup.shield_break_effects;
    let self_shield_break_effects = &setup.self_shield_break_effects;
    let kill_effects = &setup.kill_effects;
    let hull_breach_effects = &setup.hull_breach_effects;
    let receive_damage_effects = &setup.receive_damage_effects;
    let combat_end_effects = &setup.combat_end_effects;

    let round_start_effects = &setup.round_start_effects;
    let attack_phase_effects = &setup.attack_phase_effects;
    let defense_phase_effects = &setup.defense_phase_effects;
    let round_end_effects = &setup.round_end_effects;
    let after_subround_effects = &setup.after_subround_effects;

    let galaxy_growth_by_source = &mut scratch.galaxy_growth_by_source;
    let attacker_has_weapon_scoped_effects = setup.attacker_has_weapon_scoped_effects;

    let defender_combat_begin_effects = &setup.defender_combat_begin_effects;
    let defender_round_start_effects = &setup.defender_round_start_effects;
    let defender_attack_phase_effects = &setup.defender_attack_phase_effects;
    let defender_defense_phase_effects = &setup.defender_defense_phase_effects;
    let defender_shield_break_effects = &setup.defender_shield_break_effects;
    let defender_round_end_effects = &setup.defender_round_end_effects;
    let defender_receive_damage_effects = &setup.defender_receive_damage_effects;

    // Helper macro to return scratch buffers so capacities persist across trials.
    macro_rules! restore_scratch {
        () => {
            if let std::borrow::Cow::Owned(owned) = attacker {
                scratch.attacker = Some(owned);
            }
            scratch.shots_bonus_entries = st.shots_bonus_entries;
            scratch.defender_shots_bonus_entries = st.defender_shots_bonus_entries;
            scratch.defender_on_hit_stack_entries = st.defender_on_hit_stack_entries;
            scratch.on_hit_timed_bonuses = st.on_hit_timed_bonuses;
            scratch.attacker_damage_taken_crit_stacks = st.attacker_damage_taken_crit_stacks;
            scratch.defender_damage_taken_crit_stacks = st.defender_damage_taken_crit_stacks;
            scratch.attacker_reactive_stacks = st.attacker_reactive_stacks;
            scratch.defender_reactive_stacks = st.defender_reactive_stacks;
            scratch.attacker_timed_crit_red = st.attacker_timed_crit_red;
            scratch.defender_timed_crit_red = st.defender_timed_crit_red;
            scratch.attacker_cb_chance_shield_mit = st.attacker_cb_chance_shield_mit;
            scratch.defender_cb_chance_shield_mit = st.defender_cb_chance_shield_mit;
        };
    }

    // Per-trial conqueror borg beam hyperthermic check (depends on seed)
    if setup.quantum_beam_instant_loss
        || hyperthermic_resonance_beam_instant_loss(
            defender_is_npc_hostile,
            config.defender_hostile_tag_mask,
            setup.effective_conqueror_borg_beam_suppression,
            &attacker.id,
            seed,
        )
        || setup.evo_assim_instant_loss
        || setup.faction_gate_instant_loss
        || setup.lethal_attacker_officer_instant_loss
    {
        let instant_loss_hull = max_att_hull;
        let attacker_hull_remaining = (attacker.hull_health - instant_loss_hull).max(0.0);
        let defender_shield_remaining = st.defender_shield_remaining;
        let attacker_shield_remaining = st.attacker_shield_remaining;
        restore_scratch!();
        return SimulationResult {
            total_damage: 0.0,
            total_isolytic_damage: 0.0,
            attacker_won: false,
            winner_by_round_limit: false,
            rounds_simulated: 0,
            attacker_hull_remaining: round_f64(attacker_hull_remaining),
            defender_hull_remaining: round_f64(defender.hull_health),
            defender_shield_remaining: round_f64(defender_shield_remaining),
            attacker_shield_remaining: round_f64(attacker_shield_remaining),
            events: trace.events(),
            conqueror_borg_beam_suppression: setup.conqueror_borg_beam_suppression,
        };
    }

    let conqueror_borg_beam_suppression = setup.conqueror_borg_beam_suppression;
    let combat_begin_assimilated = st.assimilated_rounds_remaining > 0;
    if setup.has_max_hp_multiplier_effects {
        let begin_hull_bonus: f64 = combat_begin_filtered
            .iter()
            .filter(|effect| effect.weapon_scope == WeaponTypeScope::All)
            .filter_map(
                |effect| match scale_active_effect(effect, combat_begin_assimilated) {
                    AbilityEffect::HullHpMultiplier(value) if value.is_finite() => Some(value),
                    _ => None,
                },
            )
            .sum();
        if begin_hull_bonus.is_finite() && begin_hull_bonus != 0.0 {
            let factor = 1.0 + begin_hull_bonus;
            if factor.is_finite() && factor >= 0.0 {
                attacker.to_mut().hull_health = max_att_hull * factor;
                st.attacker_hull_hp_multiplier_factor = factor;
            }
        }
    }
    let mut combat_begin_defender_load_delay = 0_u32;
    apply_combat_begin_phase(
        &mut trace,
        &mut rng,
        &attacker,
        combat_begin_filtered,
        combat_begin_assimilated,
        &mut st.defender_burning_rounds,
        &mut combat_begin_defender_load_delay,
        &mut st.shots_bonus_entries,
    );
    if combat_begin_defender_load_delay > 0 {
        for (slot, next_round) in st.defender_weapon_next_fire_round.iter_mut().enumerate() {
            if *next_round < u32::MAX && defender.weapon_type(slot) != WeaponType::Polaron {
                *next_round = next_round.saturating_add(combat_begin_defender_load_delay);
            }
        }
    }

    if setup.defender_has_denticle_blade {
        if let Some(active) = roll_hostile_denticle_blade_at_combat_begin(defender_crew, &mut rng) {
            st.defender_denticle_blade_active = active;
            trace.record_if(|| CombatEvent {
                event_type: "denticle_blade_roll".to_string(),
                round_index: 0,
                phase: "combat_begin".to_string(),
                source: EventSource {
                    hostile_ability_id: Some("141924765".to_string()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: Map::from_iter([
                    ("triggered".to_string(), Value::from(active)),
                    (
                        "weapon_index_one_based".to_string(),
                        Value::from(
                            crate::combat::abilities::hostile_denticle_blade_config(defender_crew)
                                .map(|(_, idx)| idx)
                                .unwrap_or(5),
                        ),
                    ),
                ]),
            });
        }
    }

    if setup.defender_has_combat_begin_burning {
        let defender_begin_mask =
            filter_effects_mask(defender_combat_begin_effects, &setup.defender_begin_ctx);
        roll_burning_triggers(
            &mut RoundPhaseCtx {
                trace: &mut trace,
                rng: &mut rng,
                round_index: 0,
            },
            defender_begin_mask
                .iter()
                .filter(|e| matches!(e.effect, AbilityEffect::Burning { .. })),
            false,
            "combat_begin",
            &defender.id,
            None,
            &mut st.attacker_burning_rounds,
        );
    }

    if setup.defender_has_combat_begin_hull_breach {
        let defender_begin_mask =
            filter_effects_mask(defender_combat_begin_effects, &setup.defender_begin_ctx);
        roll_combat_begin_attacker_hull_breach(
            &mut RoundPhaseCtx {
                trace: &mut trace,
                rng: &mut rng,
                round_index: 0,
            },
            defender_begin_mask
                .iter()
                .filter(|e| matches!(e.effect, AbilityEffect::HullBreach { .. })),
            &defender.id,
            &mut st.attacker_hull_breach_rounds,
        );
    }

    if setup.defender_has_combat_begin_shots_bonus {
        let defender_begin_mask =
            filter_effects_mask(defender_combat_begin_effects, &setup.defender_begin_ctx);
        for effect in defender_begin_mask.iter() {
            if let AbilityEffect::ShotsBonus {
                chance,
                bonus_pct,
                duration_rounds,
            } = effect.effect
            {
                let c = chance.clamp(0.0, 1.0);
                let triggered = if c >= 1.0 {
                    true
                } else if c <= 0.0 {
                    false
                } else {
                    ((rng.next_u64() as f64) / (u64::MAX as f64)) < c
                };
                if triggered {
                    st.defender_shots_bonus_entries.push(ShotsBonusEntry {
                        bonus: bonus_pct,
                        expires_round: duration_rounds.max(1),
                        scope: effect.weapon_scope,
                        flat: false,
                    });
                }
            }
            roll_timed_flat_shots(
                &mut trace,
                &mut rng,
                0,
                "combat_begin",
                &defender.id,
                effect,
                false,
                &mut st.defender_shots_bonus_entries,
            );
        }
    }

    if setup.defender_has_lethal_combat_begin && !setup.attacker_immune_to_dilithium_destabilization
    {
        if let Some(true) = roll_hostile_lethal_combat_begin(defender_crew, &mut rng) {
            let instant_loss_hull = max_att_hull;
            let attacker_hull_remaining = (attacker.hull_health - instant_loss_hull).max(0.0);
            let defender_shield_remaining = st.defender_shield_remaining;
            let attacker_shield_remaining = st.attacker_shield_remaining;
            restore_scratch!();
            return SimulationResult {
                total_damage: 0.0,
                total_isolytic_damage: 0.0,
                attacker_won: false,
                winner_by_round_limit: false,
                rounds_simulated: 0,
                attacker_hull_remaining: round_f64(attacker_hull_remaining),
                defender_hull_remaining: round_f64(defender.hull_health),
                defender_shield_remaining: round_f64(defender_shield_remaining),
                attacker_shield_remaining: round_f64(attacker_shield_remaining),
                events: trace.events(),
                conqueror_borg_beam_suppression: setup.conqueror_borg_beam_suppression,
            };
        }
    }

    if let Some(duration) = setup.defender_self_morale_duration {
        st.defender_morale_rounds_remaining = st.defender_morale_rounds_remaining.max(duration);
    }

    if setup.attacker_has_flat_weapon_damage_pre_crit {
        for effect in combat_begin_filtered.iter() {
            if let AbilityEffect::FlatWeaponDamagePreCrit { amount, chance, .. } = effect.effect {
                if amount.is_finite() && amount > 0.0 {
                    let c = chance.clamp(0.0, 1.0);
                    let triggered = if c >= 1.0 {
                        true
                    } else if c <= 0.0 {
                        false
                    } else {
                        ((rng.next_u64() as f64) / (u64::MAX as f64)) < c
                    };
                    if triggered {
                        st.attacker_cb_flat_weapon_damage
                            .add(effect.weapon_scope, amount);
                    }
                }
            }
        }
    }

    if setup.attacker_has_combat_begin_chance_defenses {
        for effect in combat_begin_filtered.iter() {
            match effect.effect {
                AbilityEffect::ChanceBaseMitigationStatsBonus { bonus, chance }
                    if bonus.is_finite() && bonus > 0.0 =>
                {
                    let c = chance.clamp(0.0, 1.0);
                    let triggered = if c >= 1.0 {
                        true
                    } else if c <= 0.0 {
                        false
                    } else {
                        ((rng.next_u64() as f64) / (u64::MAX as f64)) < c
                    };
                    if triggered {
                        st.attacker_cb_chance_base_mitigation_bonus += bonus;
                    }
                }
                AbilityEffect::ChanceHostileBaseDefenseStatsReduction { reduction, chance }
                    if reduction.is_finite() && reduction > 0.0 =>
                {
                    let c = chance.clamp(0.0, 1.0);
                    let triggered = if c >= 1.0 {
                        true
                    } else if c <= 0.0 {
                        false
                    } else {
                        ((rng.next_u64() as f64) / (u64::MAX as f64)) < c
                    };
                    if triggered {
                        st.attacker_cb_chance_hostile_base_defense_reduction += reduction;
                    }
                }
                AbilityEffect::ChanceAttackerShieldMitigationBonus {
                    bonus,
                    chance,
                    duration_rounds,
                } if bonus.is_finite() && bonus != 0.0 => {
                    let c = chance.clamp(0.0, 1.0);
                    let triggered = if c >= 1.0 {
                        true
                    } else if c <= 0.0 {
                        false
                    } else {
                        ((rng.next_u64() as f64) / (u64::MAX as f64)) < c
                    };
                    if triggered {
                        let expires_round = if duration_rounds == 0 {
                            u32::MAX
                        } else {
                            duration_rounds
                        };
                        st.attacker_cb_chance_shield_mit
                            .push((bonus, expires_round));
                    }
                }
                _ => {}
            }
        }
    }

    if setup.defender_has_combat_begin_chance_defenses {
        for effect in setup.defender_combat_begin_effects.iter() {
            if effect
                .condition
                .as_ref()
                .is_some_and(|c| !c.evaluate(&setup.defender_begin_ctx))
            {
                continue;
            }
            match effect.effect {
                AbilityEffect::ChanceHostileBaseDefenseStatsReduction { reduction, chance }
                    if reduction.is_finite() && reduction > 0.0 =>
                {
                    let c = chance.clamp(0.0, 1.0);
                    let triggered = if c >= 1.0 {
                        true
                    } else if c <= 0.0 {
                        false
                    } else {
                        ((rng.next_u64() as f64) / (u64::MAX as f64)) < c
                    };
                    if triggered {
                        st.defender_cb_chance_hostile_base_defense_reduction += reduction;
                    }
                }
                AbilityEffect::ChanceAttackerShieldMitigationBonus {
                    bonus,
                    chance,
                    duration_rounds,
                } if bonus.is_finite() && bonus != 0.0 => {
                    let c = chance.clamp(0.0, 1.0);
                    let triggered = if c >= 1.0 {
                        true
                    } else if c <= 0.0 {
                        false
                    } else {
                        ((rng.next_u64() as f64) / (u64::MAX as f64)) < c
                    };
                    if triggered {
                        let expires_round = if duration_rounds == 0 {
                            u32::MAX
                        } else {
                            duration_rounds
                        };
                        st.defender_cb_chance_shield_mit
                            .push((bonus, expires_round));
                    }
                }
                _ => {}
            }
        }
    }

    let rounds_to_simulate = config
        .rounds
        .min(MAX_COMBAT_ROUNDS)
        .min(setup.defender_engagement_round_limit);
    if setup.attacker_has_shots_bonus && st.shots_bonus_entries.capacity() == 0 {
        st.shots_bonus_entries
            .reserve(rounds_to_simulate.min(32) as usize);
    }
    if (setup.defender_has_shots_bonus || setup.defender_has_combat_begin_shots_bonus)
        && st.defender_shots_bonus_entries.capacity() == 0
    {
        st.defender_shots_bonus_entries
            .reserve(rounds_to_simulate.min(32) as usize);
    }
    if setup.defender_has_on_hit_stacks && st.defender_on_hit_stack_entries.capacity() == 0 {
        st.defender_on_hit_stack_entries
            .reserve(rounds_to_simulate.min(64) as usize);
    }
    let mut rounds_completed = 0u32;

    let shield_routing_mitigation_override = setup
        .defender_shield_damage_routing_regen
        .map(|_| (1.0 - setup.shield_routing_counter_bypass).clamp(0.0, 1.0));

    let attacker_fight_start_hull = (attacker.hull_health - st.total_attacker_hull_damage).max(0.0);
    let combat_ctx = &mut scratch.combat_ctx;
    let aux_ctx = &mut scratch.aux_ctx;
    let defender_aux_ctx = &mut scratch.defender_aux_ctx;
    let defender_shield_break_carry = &mut scratch.defender_shield_break_carry;
    let outbound_mitigation_memo = &mut scratch.outbound_mitigation_memo;
    let counter_mitigation_memo = &mut scratch.counter_mitigation_memo;
    for round_index in 1..=rounds_to_simulate {
        rounds_completed = round_index;

        // Temporal Dreadnought phase alignment: surviving Charged variants restore shields and
        // hull to full; Static variants restore shields only. The setup flags are false for the
        // U.S.S. Relativity, whose always-active anti-shift hull abilities disable the mechanic.
        // Applying before ordinary round-start effects ensures their conditions see healed vitals.
        if setup.defender_full_shield_regen_each_round {
            st.defender_shield_remaining = defender.shield_health.max(0.0);
        }
        if setup.defender_full_hull_regen_each_round {
            st.total_hull_damage = 0.0;
        }

        // Breen Energy-Dampening Field: the hostile regenerates a fraction of MAX shield HP at
        // the start of each round, before round-start effects read vitals. No RNG.
        if let Some(regen) = setup.defender_shield_damage_routing_regen {
            st.defender_shield_remaining = (st.defender_shield_remaining
                + regen * defender.shield_health.max(0.0))
            .min(defender.shield_health.max(0.0));
        }

        // Previous round's `AllReloadSpeed` debuffs (num_rounds=1) expire at round end;
        // procs triggered in the final sub-round of the prior round remain queued in
        // `defender_reload_delay_pending` and activate at sub-round 0 of this round.
        st.defender_reload_delay_this_round = 0;

        let DefenderRoundStartVitals {
            attacker_hull_pct_round,
            attacker_shield_pct_round,
            defender_hull_pct_round,
            defender_shield_pct_round,
            hyperthermic_decay_fraction,
        } = apply_defender_round_start(
            &mut trace,
            &mut rng,
            combat_ctx,
            defender_aux_ctx,
            setup.defender_is_player_ship,
            round_index,
            &attacker,
            defender,
            attacker_crew,
            setup.attacker_has_shield_drain,
            setup.defender_shield_restore_on_deplete,
            defender_round_start_effects,
            st.defender_morale_rounds_remaining,
            st.defender_burning_rounds,
            st.defender_hull_breach_rounds,
            st.attacker_burning_rounds,
            st.attacker_hull_breach_rounds,
            &mut st.assimilated_rounds_remaining,
            &mut st.total_hull_damage,
            st.total_attacker_hull_damage,
            &mut st.defender_shield_remaining,
            st.attacker_shield_remaining,
            &mut st.defender_assimilated_rounds_remaining,
        );

        combat_ctx.round_index = round_index;
        combat_ctx.defender_hull_pct = defender_hull_pct_round;
        combat_ctx.defender_shield_pct = defender_shield_pct_round;
        combat_ctx.attacker_hull_pct = attacker_hull_pct_round;
        combat_ctx.attacker_shield_pct = attacker_shield_pct_round;
        combat_ctx.attacker_morale_active = false;
        combat_ctx.defender_morale_active = st.defender_morale_rounds_remaining > 0;
        combat_ctx.defender_burning_active = st.defender_burning_rounds > 0;
        combat_ctx.defender_hull_breach_active = st.defender_hull_breach_rounds > 0;
        combat_ctx.attacker_burning_active = st.attacker_burning_rounds > 0;
        combat_ctx.attacker_hull_breach_active = st.attacker_hull_breach_rounds > 0;
        combat_ctx.defender_assimilated_active = st.defender_assimilated_rounds_remaining > 0;
        combat_ctx.attacker_hull_pct_of_fight_start = if attacker_fight_start_hull > 0.0 {
            let hull_now = (attacker.hull_health - st.total_attacker_hull_damage).max(0.0);
            Some(hull_now / attacker_fight_start_hull)
        } else {
            None
        };

        let mut phase_effects = EffectAccumulator::default();
        let combat_begin_this_round = filter_effects_mask(combat_begin_effects, combat_ctx);
        let (combat_begin_round_level, combat_begin_weapon_scoped) =
            if attacker_has_weapon_scoped_effects {
                (
                    combat_begin_this_round.filter_scope(false),
                    combat_begin_this_round.filter_scope(true),
                )
            } else {
                (combat_begin_this_round, ActiveMask::empty())
            };
        let combat_begin_assimilated_this_round = st.assimilated_rounds_remaining > 0;
        phase_effects.add_effects(
            TimingWindow::CombatBegin,
            combat_begin_round_level.iter(),
            attacker.attack,
            combat_begin_assimilated_this_round,
            round_index,
        );
        if !st.attacker_cb_chance_shield_mit.is_empty() {
            let cb_assim_mult = if combat_begin_assimilated_this_round {
                ASSIMILATED_EFFECTIVENESS_MULTIPLIER
            } else {
                1.0
            };
            let bonus: f64 = st
                .attacker_cb_chance_shield_mit
                .iter()
                .filter(|&&(_, expires)| round_index <= expires)
                .map(|&(b, _)| b * cb_assim_mult)
                .sum();
            if bonus != 0.0 {
                phase_effects.add_effect(
                    TimingWindow::CombatBegin,
                    AbilityEffect::AttackerShieldMitigationBonus(bonus),
                    attacker.attack,
                    round_index,
                    Some(("chance_attacker_shield_mitigation", None)),
                );
            }
        }

        trace.record_if(|| CombatEvent {
            event_type: "round_start".to_string(),
            round_index,
            phase: "round".to_string(),
            source: EventSource {
                ship_ability_id: Some("baseline_round".to_string()),
                ..EventSource::default()
            },
            weapon_index: None,
            values: Map::from_iter([
                ("attacker".to_string(), Value::String(attacker.id.clone())),
                ("defender".to_string(), Value::String(defender.id.clone())),
                (
                    "active_round_start_effects".to_string(),
                    Value::from(setup.raw_round_start_effects_len as u64),
                ),
            ]),
        });

        let round_start_assimilated = st.assimilated_rounds_remaining > 0;
        // Round-start conditions that do not use [AbilityCondition::MoraleActive] (morale unknown yet).
        let bench = filter_effects_mask(round_start_effects, combat_ctx);
        record_ability_activations(
            &mut trace,
            round_index,
            "round_start",
            &attacker,
            bench.iter(),
            round_start_assimilated,
        );
        let mut round_start_weapon_scoped = if attacker_has_weapon_scoped_effects {
            bench.filter_scope(true)
        } else {
            ActiveMask::empty()
        };
        if round_start_weapon_scoped.is_empty() {
            phase_effects.add_effects(
                TimingWindow::RoundStart,
                bench.iter(),
                attacker.attack,
                round_start_assimilated,
                round_index,
            );
        } else {
            let bench_round_level = bench.filter_scope(false);
            phase_effects.add_effects(
                TimingWindow::RoundStart,
                bench_round_level.iter(),
                attacker.attack,
                round_start_assimilated,
                round_index,
            );
        }

        roll_attacker_round_start_procs(
            &mut trace,
            &mut rng,
            round_index,
            &attacker,
            bench.iter(),
            round_start_assimilated,
            hull_breach_effects,
            combat_ctx,
            aux_ctx,
            &mut phase_effects,
            setup.defender_is_player_ship,
            &mut st.defender_burning_rounds,
            &mut st.defender_hull_breach_rounds,
            &mut st.defender_assimilated_rounds_remaining,
            &mut st.defender_morale_rounds_remaining,
            &mut st.shots_bonus_entries,
            &mut st.defender_reload_delay_this_round,
        );

        if setup.defender_has_shots_bonus {
            sync_defender_ctx_dynamic(
                defender_aux_ctx,
                combat_ctx,
                &st,
                setup.defender_is_player_ship,
            );
            roll_defender_round_start_shots_bonus(
                &mut trace,
                &mut rng,
                round_index,
                &defender.id,
                defender_round_start_effects,
                defender_aux_ctx,
                st.defender_assimilated_rounds_remaining,
                &mut st.defender_shots_bonus_entries,
            );
        }

        // Morale proc after other round-start RNG consumers (assimilated, hull breach, burning, shots).
        let shield_break_morale_sources: &[ActiveAbilityEffect] =
            if st.attacker_shield_remaining <= 0.0 {
                self_shield_break_effects
            } else {
                &[]
            };
        let morale_rounds = roll_morale_activation(
            &mut trace,
            &mut rng,
            round_index,
            &bench,
            combat_begin_filtered,
            shield_break_morale_sources,
            combat_ctx,
            round_start_assimilated,
        );
        st.attacker_morale_rounds_remaining =
            st.attacker_morale_rounds_remaining.max(morale_rounds);
        let morale_triggered = st.attacker_morale_rounds_remaining > 0;
        combat_ctx.attacker_morale_active = morale_triggered;
        combat_ctx.defender_morale_active = st.defender_morale_rounds_remaining > 0;
        combat_ctx.defender_hull_breach_active = st.defender_hull_breach_rounds > 0;
        combat_ctx.attacker_hull_breach_active = st.attacker_hull_breach_rounds > 0;
        combat_ctx.defender_burning_active = st.defender_burning_rounds > 0;
        combat_ctx.attacker_burning_active = st.attacker_burning_rounds > 0;
        combat_ctx.defender_assimilated_active = st.defender_assimilated_rounds_remaining > 0;

        // Attacker-outbound crit debuff: defender crew seats reduce attacker crit bonus
        // (Xindi Doomed Species / Be Like Water on NPC hostiles, or PvP defender officers
        // such as TOS Spock / Vil Winn Adami / Toryn evaluated from defender perspective after
        // round-start morale is known). Player crit_damage_floor clamps after debuff.
        let effective_attacker_crit_reduction = if setup.defender_has_crit_damage_reduction {
            if setup.defender_is_player_ship {
                let def_persp_ctx =
                    defender_perspective_context(&setup.defender_begin_ctx, combat_ctx, &st, true);
                hostile_crit_damage_reduction_active_at_round(
                    defender_crew,
                    &def_persp_ctx,
                    round_index,
                )
            } else {
                hostile_crit_damage_reduction_active_at_round(
                    defender_crew,
                    combat_ctx,
                    round_index,
                )
            }
        } else {
            ActiveHostileCritReduction::default()
        };

        let full_round_start = if setup.round_start_has_post_proc_conditions {
            filter_effects_mask(round_start_effects, combat_ctx)
        } else {
            bench.clone()
        };
        let round_start_bridge_def_bonus: f64 = if setup
            .attacker_has_round_start_reactive_defense_delta
            && !st.attacker_reactive_stacks.is_empty()
        {
            st.attacker_reactive_stacks
                .iter()
                .filter(|s| s.expires_round >= round_index)
                .filter_map(|s| match s.kind {
                    ReactiveDamageTakenKind::BridgeOfficerDefenseFlat(v) => Some(v),
                    _ => None,
                })
                .sum()
        } else {
            0.0
        };
        let (
            attacker_base_mitigation_bonus,
            attacker_base_armor_bonus,
            attacker_base_dodge_bonus_round,
            attacker_base_mitigation_add,
            attacker_base_piercing_reduction,
            attacker_base_armor_piercing_reduction,
            attacker_base_armor_piercing_add,
            attacker_base_piercing_bonus,
            attacker_base_armor_piercing_bonus_round,
            attacker_base_shield_piercing_bonus_round,
            attacker_base_accuracy_bonus_round,
            attacker_hostile_base_defense_reduction,
            attacker_hostile_all_defenses_flat_sub_round,
            attacker_pre_all_def_round,
            attacker_pre_all_pierce_round,
        ) = if setup.has_round_base_defense_or_pierce_rows {
            let mut pre_def = DefenderStats::default();
            let mut pre_pierce = AttackerStats::default();
            let mut base_ap_bonus = 0.0_f64;
            let mut base_sp_bonus = 0.0_f64;
            let mut base_acc_bonus = 0.0_f64;
            let mut base_dodge_bonus = 0.0_f64;
            let mut base_ap_red = 0.0_f64;
            let mut hostile_def_flat_sub = 0.0_f64;
            for effect in combat_begin_round_level.iter() {
                match scale_active_effect(effect, combat_begin_assimilated_this_round) {
                    AbilityEffect::PreAllDefenseAdd {
                        armor,
                        shield_deflection,
                        dodge,
                        ..
                    } => {
                        pre_def.armor += armor;
                        pre_def.shield_deflection += shield_deflection;
                        pre_def.dodge += dodge;
                    }
                    AbilityEffect::PreAllPiercingAdd {
                        armor_piercing,
                        shield_piercing,
                        accuracy,
                        ..
                    } => {
                        pre_pierce.armor_piercing += armor_piercing;
                        pre_pierce.shield_piercing += shield_piercing;
                        pre_pierce.accuracy += accuracy;
                    }
                    AbilityEffect::BaseArmorPiercingBonus(v) => base_ap_bonus += v,
                    AbilityEffect::BaseShieldPiercingBonus(v) => base_sp_bonus += v,
                    AbilityEffect::BaseAccuracyBonus(v) => base_acc_bonus += v,
                    AbilityEffect::BaseDodgeBonus(v) => base_dodge_bonus += v,
                    AbilityEffect::HostileBaseArmorPiercingReduction(v) => base_ap_red += v,
                    AbilityEffect::HostileAllDefensesFlatSub { amount, .. } => {
                        hostile_def_flat_sub += amount;
                    }
                    _ => {}
                }
            }
            for effect in full_round_start.iter() {
                match scale_active_effect(effect, round_start_assimilated) {
                    AbilityEffect::CumulativeBaseMitigationStatsBonus(v) => {
                        st.attacker_cum_base_mitigation_bonus += v;
                    }
                    AbilityEffect::CumulativeBasePiercingStatsBonus(v) => {
                        st.attacker_cum_base_piercing_bonus += v;
                    }
                    AbilityEffect::CumulativeBaseAccuracyBonus(v) => {
                        st.attacker_cum_base_accuracy_bonus += v;
                    }
                    AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(v) => {
                        st.attacker_cum_hostile_base_defense_reduction += v;
                    }
                    AbilityEffect::BaseArmorPiercingBonus(v) => base_ap_bonus += v,
                    AbilityEffect::BaseShieldPiercingBonus(v) => base_sp_bonus += v,
                    AbilityEffect::BaseAccuracyBonus(v) => base_acc_bonus += v,
                    AbilityEffect::BaseDodgeBonus(v) => base_dodge_bonus += v,
                    AbilityEffect::HostileBaseArmorPiercingReduction(v) => base_ap_red += v,
                    AbilityEffect::HostileAllDefensesFlatSub { amount, cumulative } => {
                        if cumulative {
                            st.attacker_cum_hostile_all_defenses_flat_sub += amount;
                        } else {
                            hostile_def_flat_sub += amount;
                        }
                    }
                    AbilityEffect::PreAllDefenseAdd {
                        armor,
                        shield_deflection,
                        dodge,
                        cumulative,
                    } => {
                        if cumulative {
                            st.attacker_cum_pre_all_def.armor += armor;
                            st.attacker_cum_pre_all_def.shield_deflection += shield_deflection;
                            st.attacker_cum_pre_all_def.dodge += dodge;
                        } else {
                            pre_def.armor += armor;
                            pre_def.shield_deflection += shield_deflection;
                            pre_def.dodge += dodge;
                        }
                    }
                    AbilityEffect::PreAllPiercingAdd {
                        armor_piercing,
                        shield_piercing,
                        accuracy,
                        cumulative,
                    } => {
                        if cumulative {
                            st.attacker_cum_pre_all_pierce.armor_piercing += armor_piercing;
                            st.attacker_cum_pre_all_pierce.shield_piercing += shield_piercing;
                            st.attacker_cum_pre_all_pierce.accuracy += accuracy;
                        } else {
                            pre_pierce.armor_piercing += armor_piercing;
                            pre_pierce.shield_piercing += shield_piercing;
                            pre_pierce.accuracy += accuracy;
                        }
                    }
                    AbilityEffect::ReactiveDefenseDelta {
                        target,
                        coefficient,
                        cumulative,
                        on_hit: false,
                    } if round_start_bridge_def_bonus > 0.0 => {
                        let amount = coefficient * round_start_bridge_def_bonus;
                        if amount.is_finite() && amount > 0.0 {
                            match target {
                                CrewStatScaledTarget::AllDefensesPreAll => {
                                    if cumulative {
                                        st.attacker_cum_pre_all_def.armor += amount;
                                        st.attacker_cum_pre_all_def.shield_deflection += amount;
                                        st.attacker_cum_pre_all_def.dodge += amount;
                                    } else {
                                        pre_def.armor += amount;
                                        pre_def.shield_deflection += amount;
                                        pre_def.dodge += amount;
                                    }
                                }
                                CrewStatScaledTarget::BaseArmorPreAll => {
                                    if cumulative {
                                        st.attacker_cum_pre_all_def.armor += amount;
                                    } else {
                                        pre_def.armor += amount;
                                    }
                                }
                                CrewStatScaledTarget::BaseShieldDeflectionPreAll => {
                                    if cumulative {
                                        st.attacker_cum_pre_all_def.shield_deflection += amount;
                                    } else {
                                        pre_def.shield_deflection += amount;
                                    }
                                }
                                CrewStatScaledTarget::BaseDodgePreAll => {
                                    if cumulative {
                                        st.attacker_cum_pre_all_def.dodge += amount;
                                    } else {
                                        pre_def.dodge += amount;
                                    }
                                }
                                CrewStatScaledTarget::AllPiercingPreAll => {
                                    if cumulative {
                                        st.attacker_cum_pre_all_pierce.armor_piercing += amount;
                                        st.attacker_cum_pre_all_pierce.shield_piercing += amount;
                                        st.attacker_cum_pre_all_pierce.accuracy += amount;
                                    } else {
                                        pre_pierce.armor_piercing += amount;
                                        pre_pierce.shield_piercing += amount;
                                        pre_pierce.accuracy += amount;
                                    }
                                }
                                CrewStatScaledTarget::BaseArmorPiercingPreAll => {
                                    if cumulative {
                                        st.attacker_cum_pre_all_pierce.armor_piercing += amount;
                                    } else {
                                        pre_pierce.armor_piercing += amount;
                                    }
                                }
                                CrewStatScaledTarget::BaseShieldPiercingPreAll => {
                                    if cumulative {
                                        st.attacker_cum_pre_all_pierce.shield_piercing += amount;
                                    } else {
                                        pre_pierce.shield_piercing += amount;
                                    }
                                }
                                CrewStatScaledTarget::BaseAccuracyPreAll => {
                                    if cumulative {
                                        st.attacker_cum_pre_all_pierce.accuracy += amount;
                                    } else {
                                        pre_pierce.accuracy += amount;
                                    }
                                }
                                CrewStatScaledTarget::DefenderAllDefensesFlatSub => {
                                    if cumulative {
                                        st.attacker_cum_hostile_all_defenses_flat_sub += amount;
                                    } else {
                                        hostile_def_flat_sub += amount;
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            let (mit_b, arm_b, mit_add, pierce_red, ap_add, pierce_b, def_red) =
                combat_begin_round_level
                    .iter()
                    .map(|effect| scale_active_effect(effect, combat_begin_assimilated_this_round))
                    .chain(
                        full_round_start
                            .iter()
                            .map(|effect| scale_active_effect(effect, round_start_assimilated)),
                    )
                    .fold(
                        // Preserve `Iterator::sum::<f64>()`'s `-0.0` empty-sum identity for the three
                        // `.sum()` accumulators so serialized trace events stay bit-for-bit identical.
                        (0.0, 0.0, -0.0, -0.0, -0.0, 0.0, 0.0),
                        |(mit_b, arm_b, mit_add, pierce_red, ap_add, pierce_b, def_red), effect| {
                            match effect {
                                AbilityEffect::BaseMitigationStatsBonus(v) => (
                                    mit_b + v,
                                    arm_b,
                                    mit_add,
                                    pierce_red,
                                    ap_add,
                                    pierce_b,
                                    def_red,
                                ),
                                AbilityEffect::BaseArmorBonus(v) => (
                                    mit_b,
                                    arm_b + v,
                                    mit_add,
                                    pierce_red,
                                    ap_add,
                                    pierce_b,
                                    def_red,
                                ),
                                AbilityEffect::BaseMitigationStatsAdd(v) => (
                                    mit_b,
                                    arm_b,
                                    mit_add + v,
                                    pierce_red,
                                    ap_add,
                                    pierce_b,
                                    def_red,
                                ),
                                AbilityEffect::HostileBasePiercingStatsReduction(v) => (
                                    mit_b,
                                    arm_b,
                                    mit_add,
                                    pierce_red + v,
                                    ap_add,
                                    pierce_b,
                                    def_red,
                                ),
                                AbilityEffect::BaseArmorPiercingAdd(v) => (
                                    mit_b,
                                    arm_b,
                                    mit_add,
                                    pierce_red,
                                    ap_add + v,
                                    pierce_b,
                                    def_red,
                                ),
                                AbilityEffect::BasePiercingStatsBonus(v) => (
                                    mit_b,
                                    arm_b,
                                    mit_add,
                                    pierce_red,
                                    ap_add,
                                    pierce_b + v,
                                    def_red,
                                ),
                                AbilityEffect::HostileBaseDefenseStatsReduction(v) => (
                                    mit_b,
                                    arm_b,
                                    mit_add,
                                    pierce_red,
                                    ap_add,
                                    pierce_b,
                                    def_red + v,
                                ),
                                _ => (mit_b, arm_b, mit_add, pierce_red, ap_add, pierce_b, def_red),
                            }
                        },
                    );
            let cb_assim_mult = if combat_begin_assimilated_this_round {
                ASSIMILATED_EFFECTIVENESS_MULTIPLIER
            } else {
                1.0
            };
            (
                mit_b
                    + st.attacker_cum_base_mitigation_bonus
                    + st.attacker_cb_chance_base_mitigation_bonus * cb_assim_mult,
                arm_b,
                base_dodge_bonus,
                mit_add,
                pierce_red,
                base_ap_red,
                ap_add,
                pierce_b + st.attacker_cum_base_piercing_bonus,
                base_ap_bonus,
                base_sp_bonus,
                base_acc_bonus + st.attacker_cum_base_accuracy_bonus,
                def_red
                    + st.attacker_cum_hostile_base_defense_reduction
                    + st.attacker_cb_chance_hostile_base_defense_reduction * cb_assim_mult,
                hostile_def_flat_sub,
                DefenderStats {
                    armor: pre_def.armor + st.attacker_cum_pre_all_def.armor,
                    shield_deflection: pre_def.shield_deflection
                        + st.attacker_cum_pre_all_def.shield_deflection,
                    dodge: pre_def.dodge + st.attacker_cum_pre_all_def.dodge,
                },
                pre_pierce,
            )
        } else {
            (
                0.0,
                0.0,
                0.0,
                -0.0,
                -0.0,
                0.0,
                -0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                DefenderStats::default(),
                AttackerStats::default(),
            )
        };
        let attacker_hostile_isolytic_damage_reduction: f64 =
            if setup.attacker_has_hostile_isolytic_damage_reduction {
                combat_begin_round_level
                    .iter()
                    .map(|effect| scale_active_effect(effect, combat_begin_assimilated_this_round))
                    .chain(
                        full_round_start
                            .iter()
                            .map(|effect| scale_active_effect(effect, round_start_assimilated)),
                    )
                    .filter_map(|effect| match effect {
                        AbilityEffect::HostileIsolyticDamageReduction(v) if v > 0.0 => Some(v),
                        _ => None,
                    })
                    .sum()
            } else {
                0.0
            };
        if setup.attacker_has_round_start_flat_shield_drain && defender.shield_health > 0.0 {
            let flat_drain: f64 = full_round_start
                .iter()
                .filter_map(
                    |effect| match scale_active_effect(effect, round_start_assimilated) {
                        AbilityEffect::DefenderShieldDrainFlat(v) if v.is_finite() && v > 0.0 => {
                            Some(v)
                        }
                        AbilityEffect::ReactiveDefenseDelta {
                            target: CrewStatScaledTarget::DefenderShieldDrainFlat,
                            coefficient,
                            on_hit: false,
                            ..
                        } if round_start_bridge_def_bonus > 0.0 => {
                            let v = coefficient * round_start_bridge_def_bonus;
                            (v.is_finite() && v > 0.0).then_some(v)
                        }
                        _ => None,
                    },
                )
                .sum();
            if flat_drain > 0.0 {
                let shield_before_drain = st.defender_shield_remaining;
                st.defender_shield_remaining = (st.defender_shield_remaining - flat_drain).max(0.0);
                if setup.defender_shield_restore_on_deplete
                    && shield_before_drain > 0.0
                    && st.defender_shield_remaining <= 0.0
                {
                    st.defender_shield_remaining = defender.shield_health.max(0.0);
                }
                combat_ctx.defender_shield_pct =
                    st.defender_shield_remaining / defender.shield_health;
            }
        }
        if setup.defender_has_round_start_flat_shield_drain && attacker.shield_health > 0.0 {
            let def_persp_ctx = defender_perspective_context(
                &setup.defender_begin_ctx,
                combat_ctx,
                &st,
                setup.defender_is_player_ship,
            );
            let def_assim = st.defender_assimilated_rounds_remaining > 0;
            let flat_drain: f64 = defender_round_start_effects
                .iter()
                .filter(|effect| {
                    effect
                        .condition
                        .as_ref()
                        .is_none_or(|c| c.evaluate(&def_persp_ctx))
                })
                .filter_map(|effect| match scale_active_effect(effect, def_assim) {
                    AbilityEffect::DefenderShieldDrainFlat(v) if v.is_finite() && v > 0.0 => {
                        Some(v)
                    }
                    _ => None,
                })
                .sum();
            if flat_drain > 0.0 {
                st.attacker_shield_remaining = (st.attacker_shield_remaining - flat_drain).max(0.0);
                combat_ctx.attacker_shield_pct =
                    st.attacker_shield_remaining / attacker.shield_health;
            }
        }
        if setup.attacker_has_round_start_hull_max_drain && defender.hull_health > 0.0 {
            let mut total_frac = 0.0_f64;
            for effect in full_round_start.iter() {
                if let AbilityEffect::DefenderHullMaxDrainPerRound(frac) =
                    scale_active_effect(effect, round_start_assimilated)
                {
                    if frac.is_finite() && frac > 0.0 {
                        total_frac += frac;
                        record_ability_activations(
                            &mut trace,
                            round_index,
                            "round_start",
                            &attacker,
                            std::slice::from_ref(effect),
                            round_start_assimilated,
                        );
                    }
                }
            }
            if total_frac > 0.0 {
                let delta = (defender.hull_health.max(0.0) * total_frac)
                    .min(st.defender_effective_max_hull);
                if delta > 0.0 {
                    st.defender_effective_max_hull =
                        (st.defender_effective_max_hull - delta).max(0.0);
                    st.total_hull_damage += delta;
                    combat_ctx.defender_hull_pct = ((defender.hull_health - st.total_hull_damage)
                        .max(0.0)
                        / defender.hull_health.max(EPSILON))
                    .clamp(0.0, 1.0);
                }
            }
        }
        if setup.defender_has_round_start_hull_max_drain && attacker.hull_health > 0.0 {
            let def_persp_ctx = defender_perspective_context(
                &setup.defender_begin_ctx,
                combat_ctx,
                &st,
                setup.defender_is_player_ship,
            );
            let def_assim = st.defender_assimilated_rounds_remaining > 0;
            let total_frac: f64 = defender_round_start_effects
                .iter()
                .filter(|effect| {
                    effect
                        .condition
                        .as_ref()
                        .is_none_or(|c| c.evaluate(&def_persp_ctx))
                })
                .filter_map(|effect| match scale_active_effect(effect, def_assim) {
                    AbilityEffect::DefenderHullMaxDrainPerRound(frac)
                        if frac.is_finite() && frac > 0.0 =>
                    {
                        Some(frac)
                    }
                    _ => None,
                })
                .sum();
            if total_frac > 0.0 {
                let delta = (attacker.hull_health.max(0.0) * total_frac)
                    .min(st.attacker_effective_max_hull);
                if delta > 0.0 {
                    st.attacker_effective_max_hull =
                        (st.attacker_effective_max_hull - delta).max(0.0);
                    st.total_attacker_hull_damage += delta;
                    combat_ctx.attacker_hull_pct =
                        ((attacker.hull_health - st.total_attacker_hull_damage).max(0.0)
                            / attacker.hull_health.max(EPSILON))
                        .clamp(0.0, 1.0);
                }
            }
        }
        if st.total_hull_damage >= defender.hull_health
            || st.total_attacker_hull_damage >= attacker.hull_health
        {
            break;
        }
        let attacker_flat_weapon_damage_this_round =
            if setup.attacker_has_flat_weapon_damage_pre_crit {
                let mut sums = st.attacker_cb_flat_weapon_damage;
                if combat_begin_assimilated_this_round {
                    sums = ShotsBonusSums {
                        all: sums.all * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                        energy_only: sums.energy_only * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                        kinetic_only: sums.kinetic_only * ASSIMILATED_EFFECTIVENESS_MULTIPLIER,
                    };
                }
                for effect in full_round_start.iter() {
                    match scale_active_effect(effect, round_start_assimilated) {
                        AbilityEffect::FlatWeaponDamagePreCrit {
                            amount,
                            chance,
                            cumulative,
                        } if amount.is_finite() && amount > 0.0 => {
                            let c = chance.clamp(0.0, 1.0);
                            let triggered = if c >= 1.0 {
                                true
                            } else if c <= 0.0 {
                                false
                            } else {
                                ((rng.next_u64() as f64) / (u64::MAX as f64)) < c
                            };
                            if triggered {
                                if cumulative {
                                    st.attacker_cum_flat_weapon_damage
                                        .add(effect.weapon_scope, amount);
                                } else {
                                    sums.add(effect.weapon_scope, amount);
                                }
                            }
                        }
                        AbilityEffect::ReactiveDefenseDelta {
                            target: CrewStatScaledTarget::WeaponDamageFlatPreCrit,
                            coefficient,
                            cumulative,
                            on_hit: false,
                        } if round_start_bridge_def_bonus > 0.0 => {
                            let amount = coefficient * round_start_bridge_def_bonus;
                            if amount.is_finite() && amount > 0.0 {
                                if cumulative {
                                    st.attacker_cum_flat_weapon_damage
                                        .add(effect.weapon_scope, amount);
                                } else {
                                    sums.add(effect.weapon_scope, amount);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                sums.all += st.attacker_cum_flat_weapon_damage.all;
                sums.energy_only += st.attacker_cum_flat_weapon_damage.energy_only;
                sums.kinetic_only += st.attacker_cum_flat_weapon_damage.kinetic_only;
                sums
            } else {
                ShotsBonusSums::default()
            };
        let (
            defender_base_piercing_bonus,
            defender_base_armor_piercing_bonus,
            defender_base_shield_piercing_bonus,
            defender_base_accuracy_bonus,
            defender_hostile_base_defense_reduction,
            defender_hostile_base_armor_piercing_reduction,
        ) = if setup.defender_has_round_base_defense_or_pierce_rows {
            let def_persp_ctx = defender_perspective_context(
                &setup.defender_begin_ctx,
                combat_ctx,
                &st,
                setup.defender_is_player_ship,
            );
            let def_assim = st.defender_assimilated_rounds_remaining > 0;
            let (pb, apb, spb, accb, dr, apr) = resolve_defender_round_base_defense_and_pierce(
                defender_combat_begin_effects,
                defender_round_start_effects,
                &def_persp_ctx,
                def_assim,
                &mut st.defender_cum_base_piercing_bonus,
                &mut st.defender_cum_base_accuracy_bonus,
                &mut st.defender_cum_hostile_base_defense_reduction,
            );
            let def_cb_assim_mult = if def_assim {
                ASSIMILATED_EFFECTIVENESS_MULTIPLIER
            } else {
                1.0
            };
            (
                pb,
                apb,
                spb,
                accb,
                dr + st.defender_cb_chance_hostile_base_defense_reduction * def_cb_assim_mult,
                apr,
            )
        } else {
            (0.0, 0.0, 0.0, 0.0, 0.0, 0.0)
        };
        if setup.attacker_has_hostile_crit_chance_reduction {
            update_round_start_timed_crit_reduction(
                attacker_crew,
                combat_ctx,
                round_index,
                round_start_assimilated,
                &mut st.attacker_timed_crit_red,
                &mut st.attacker_cum_hostile_crit_chance_reduction,
            );
        }
        let defender_combat_begin_crit_red_this_round =
            if setup.defender_has_hostile_crit_chance_reduction {
                let def_persp_ctx = defender_perspective_context(
                    &setup.defender_begin_ctx,
                    combat_ctx,
                    &st,
                    setup.defender_is_player_ship,
                );
                let def_assim = st.defender_assimilated_rounds_remaining > 0;
                update_round_start_timed_crit_reduction(
                    defender_crew,
                    &def_persp_ctx,
                    round_index,
                    def_assim,
                    &mut st.defender_timed_crit_red,
                    &mut st.defender_cum_hostile_crit_chance_reduction,
                );
                active_combat_begin_hostile_crit_chance_reduction(
                    defender_crew,
                    &def_persp_ctx,
                    def_assim,
                )
            } else {
                0.0
            };
        if setup.round_start_has_post_proc_conditions {
            let round_start_extra = full_round_start.difference_from(&bench);
            if !round_start_extra.is_empty() {
                record_ability_activations(
                    &mut trace,
                    round_index,
                    "round_start",
                    &attacker,
                    round_start_extra.iter(),
                    round_start_assimilated,
                );
                if attacker_has_weapon_scoped_effects {
                    let extra_round_level = round_start_extra.filter_scope(false);
                    let extra_weapon_scoped = round_start_extra.filter_scope(true);
                    round_start_weapon_scoped =
                        round_start_weapon_scoped.union_with(&extra_weapon_scoped);
                    phase_effects.add_effects(
                        TimingWindow::RoundStart,
                        extra_round_level.iter(),
                        attacker.attack,
                        round_start_assimilated,
                        round_index,
                    );
                } else {
                    phase_effects.add_effects(
                        TimingWindow::RoundStart,
                        round_start_extra.iter(),
                        attacker.attack,
                        round_start_assimilated,
                        round_index,
                    );
                }
            }
        }

        // Galaxy Class earns one additive stack only when its round-start
        // condition succeeds. Previously earned stacks survive later gaps.
        if setup.has_galaxy_growth {
            for (idx, (effect, accumulated)) in round_start_effects
                .iter()
                .zip(galaxy_growth_by_source.iter_mut())
                .enumerate()
            {
                let AbilityEffect::GalaxyAdditiveWeaponDamageGrowth {
                    growth_per_round,
                    ceiling,
                } = scale_active_effect(effect, round_start_assimilated)
                else {
                    continue;
                };
                if full_round_start.contains_index(idx)
                    && growth_per_round.is_finite()
                    && growth_per_round > 0.0
                    && ceiling.is_finite()
                    && ceiling > 0.0
                {
                    *accumulated = (*accumulated + growth_per_round).min(ceiling.max(*accumulated));
                }
                if *accumulated > 0.0 && effect.weapon_scope == WeaponTypeScope::All {
                    phase_effects.add_effect(
                        TimingWindow::RoundStart,
                        AbilityEffect::BaseWeaponDamageBonus(*accumulated),
                        attacker.attack,
                        round_index,
                        Some((effect.ability_name.as_str(), effect.officer_id.as_deref())),
                    );
                }
            }
        }

        let osr_round_delta = setup
            .officer_stat_round
            .as_ref()
            .map(|ctx| ctx.delta_for_timing(combat_ctx, TimingWindow::RoundStart))
            .unwrap_or_default();
        if osr_round_delta.weapon_damage_pool_add.abs() > f64::EPSILON {
            phase_effects.add_effect(
                TimingWindow::RoundStart,
                AbilityEffect::BaseWeaponDamageBonus(osr_round_delta.weapon_damage_pool_add),
                attacker.attack,
                round_index,
                None,
            );
        }

        if round_start_bridge_def_bonus > 0.0 {
            let shield_delta: f64 = full_round_start
                .iter()
                .filter_map(
                    |effect| match scale_active_effect(effect, round_start_assimilated) {
                        AbilityEffect::ReactiveDefenseDelta {
                            target: CrewStatScaledTarget::ShieldRepairFlat,
                            coefficient,
                            on_hit: false,
                            ..
                        } => {
                            let v = coefficient * round_start_bridge_def_bonus;
                            (v.is_finite() && v > 0.0).then_some(v)
                        }
                        _ => None,
                    },
                )
                .sum();
            if shield_delta > 0.0 {
                phase_effects.add_effect(
                    TimingWindow::RoundStart,
                    AbilityEffect::ShieldRegen(shield_delta),
                    attacker.attack,
                    round_index,
                    Some(("reactive_defense_delta_shield_repair", None)),
                );
            }
        }

        apply_attacker_round_start_regen(
            &attacker,
            round_index,
            &full_round_start,
            round_start_assimilated,
            &mut phase_effects,
            &mut st.attacker_shield_remaining,
            &mut st.total_attacker_hull_damage,
            st.attacker_hull_gross_damage_last_round,
            st.attacker_shield_gross_damage_last_round,
        );

        let decay_fraction = if config.attacker_hyperthermic_decay_fraction > 0.0 {
            config.attacker_hyperthermic_decay_fraction
        } else {
            hyperthermic_decay_fraction
        };
        let decay = decay_fraction * attacker.hull_health.max(0.0);
        if decay > 0.0 {
            st.total_attacker_hull_damage += decay;
            if decay_fraction >= 1.0 {
                st.total_attacker_hull_damage = st
                    .total_attacker_hull_damage
                    .max(attacker.hull_health.max(0.0));
            }
            st.attacker_hull_gross_damage_this_round += decay;
        }

        // Prune expired shots bonuses and compute per-scope B_shots(r) sums for this round.
        if !st.shots_bonus_entries.is_empty() {
            st.shots_bonus_entries
                .retain(|e| e.expires_round >= round_index);
        }
        let b_shots = ShotsBonusSums::from_entries(&st.shots_bonus_entries, false);
        let timed_flat_shots = ShotsBonusSums::from_entries(&st.shots_bonus_entries, true);
        let attacker_flat_shots = if setup.attacker_has_flat_shots_bonus {
            let mut sums = timed_flat_shots;
            for effect in combat_begin_round_level.iter() {
                if let AbilityEffect::FlatShotsBonus(v) =
                    scale_active_effect(effect, combat_begin_assimilated_this_round)
                {
                    sums.add(effect.weapon_scope, v);
                }
            }
            for effect in full_round_start.iter() {
                if let AbilityEffect::FlatShotsBonus(v) =
                    scale_active_effect(effect, round_start_assimilated)
                {
                    sums.add(effect.weapon_scope, v);
                }
            }
            sums
        } else {
            timed_flat_shots
        };
        if !st.defender_shots_bonus_entries.is_empty() {
            st.defender_shots_bonus_entries
                .retain(|e| e.expires_round >= round_index);
        }
        let def_b_shots = ShotsBonusSums::from_entries(&st.defender_shots_bonus_entries, false);
        let def_timed_flat_shots =
            ShotsBonusSums::from_entries(&st.defender_shots_bonus_entries, true);
        let def_flat_shots = if setup.defender_has_flat_shots_bonus {
            sync_defender_ctx_dynamic(
                defender_aux_ctx,
                combat_ctx,
                &st,
                setup.defender_is_player_ship,
            );
            let def_assimilated = st.defender_assimilated_rounds_remaining > 0;
            let mut sums = def_timed_flat_shots;
            for effect in defender_combat_begin_effects
                .iter()
                .chain(defender_round_start_effects.iter())
            {
                if effect
                    .condition
                    .as_ref()
                    .is_some_and(|c| !c.evaluate(defender_aux_ctx))
                {
                    continue;
                }
                if let AbilityEffect::FlatShotsBonus(v) =
                    scale_active_effect(effect, def_assimilated)
                {
                    sums.add(effect.weapon_scope, v);
                }
            }
            sums
        } else {
            def_timed_flat_shots
        };
        if !st.defender_on_hit_stack_entries.is_empty() {
            st.defender_on_hit_stack_entries
                .retain(|e| e.expires_round >= round_index);
        }

        let attacker_opp_wd_red_this_round = if setup.attacker_has_opponent_weapon_damage_reduction
        {
            let assimilated = st.assimilated_rounds_remaining > 0;
            accumulate_round_start_opponent_wd_reduction(
                attacker_crew,
                combat_ctx,
                assimilated,
                &mut st.attacker_cum_opp_wd_red,
            );
            active_opponent_wd_reduction_sums(
                attacker_crew,
                combat_ctx,
                assimilated,
                st.attacker_cum_opp_wd_red,
            )
        } else {
            ShotsBonusSums::default()
        };
        let defender_opp_wd_red_this_round = if setup.defender_has_opponent_weapon_damage_reduction
        {
            let def_persp_ctx = defender_perspective_context(
                &setup.defender_begin_ctx,
                combat_ctx,
                &st,
                setup.defender_is_player_ship,
            );
            let assimilated = st.defender_assimilated_rounds_remaining > 0;
            accumulate_round_start_opponent_wd_reduction(
                defender_crew,
                &def_persp_ctx,
                assimilated,
                &mut st.defender_cum_opp_wd_red,
            );
            active_opponent_wd_reduction_sums(
                defender_crew,
                &def_persp_ctx,
                assimilated,
                st.defender_cum_opp_wd_red,
            )
        } else {
            ShotsBonusSums::default()
        };

        if emit_snapshots {
            let snap = build_combat_state_snapshot(
                SnapshotAnchor::AfterRoundStart,
                round_index,
                None,
                None,
                &attacker,
                defender,
                st.total_hull_damage,
                st.total_attacker_hull_damage,
                st.defender_shield_remaining,
                st.attacker_shield_remaining,
                combat_ctx,
                st.assimilated_rounds_remaining,
                st.defender_assimilated_rounds_remaining,
                Some(&phase_effects),
            );
            trace.record(state_snapshot_as_combat_event(&snap));
        }

        let round_end_assimilated_early = st.assimilated_rounds_remaining > 0;
        let mut phase_effects_round = phase_effects;
        let num_sub_rounds = attacker.weapon_count().max(defender.weapon_count());

        let attack_phase_assimilated = st.assimilated_rounds_remaining > 0;
        let attack_phase_filtered = filter_effects_mask(attack_phase_effects, combat_ctx);
        let defense_phase_filtered = filter_effects_mask(defense_phase_effects, combat_ctx);

        record_ability_activations(
            &mut trace,
            round_index,
            "attack",
            &attacker,
            attack_phase_filtered.iter(),
            attack_phase_assimilated,
        );
        let defense_phase_assimilated = st.assimilated_rounds_remaining > 0;
        record_ability_activations(
            &mut trace,
            round_index,
            "defense",
            &attacker,
            defense_phase_filtered.iter(),
            defense_phase_assimilated,
        );

        if !defender_defense_phase_effects.is_empty()
            || !setup.defender_combat_begin_damage_defenses.is_empty()
        {
            sync_defender_ctx_dynamic(
                defender_aux_ctx,
                combat_ctx,
                &st,
                setup.defender_is_player_ship,
            );
        }
        let defender_inbound_defense_filtered =
            filter_effects_mask(defender_defense_phase_effects, defender_aux_ctx);
        let mut hostile_combat_begin_isolytic_defense = 0.0;
        let mut defender_infusion_mitigation = 0.0;
        for effect in filter_effects_mask(
            &setup.defender_combat_begin_damage_defenses,
            defender_aux_ctx,
        )
        .iter()
        {
            match effect.effect {
                AbilityEffect::IsolyticDefenseBonus(v) => {
                    hostile_combat_begin_isolytic_defense += v
                }
                AbilityEffect::InfusionMitigation(v) => defender_infusion_mitigation += v,
                _ => {}
            }
        }
        record_ability_activations(
            &mut trace,
            round_index,
            "defense_inbound",
            defender,
            defender_inbound_defense_filtered.iter(),
            st.defender_assimilated_rounds_remaining > 0,
        );
        let use_simd_outbound_weapon_path = use_experimental_simd_damage_after_apex_base
            && defender_inbound_defense_filtered.is_empty()
            && defender_receive_damage_effects.is_empty();

        if setup.has_max_hp_multiplier_effects || setup.officer_stat_round.is_some() {
            let (round_hull_hp_mult, round_shield_hp_mult) = {
                let (mut hull, mut shield) = EffectAccumulator::sum_max_hp_multipliers_from_effects(
                    combat_begin_round_level.iter(),
                    combat_begin_assimilated_this_round,
                );
                let (start_hull, start_shield) =
                    EffectAccumulator::sum_max_hp_multipliers_from_effects(
                        full_round_start.iter(),
                        round_start_assimilated,
                    );
                hull += start_hull;
                shield += start_shield;
                let (atk_hull, atk_shield) = EffectAccumulator::sum_max_hp_multipliers_from_effects(
                    attack_phase_filtered.iter(),
                    attack_phase_assimilated,
                );
                hull += atk_hull + osr_round_delta.hull_max_fraction_add;
                shield += atk_shield + osr_round_delta.shield_max_fraction_add;
                (hull, shield)
            };
            let previous_hull_hp_factor = st.attacker_hull_hp_multiplier_factor;
            let previous_shield_hp_factor = st.attacker_shield_hp_multiplier_factor;
            let next_hull_hp_factor = if round_hull_hp_mult.is_finite() {
                1.0 + round_hull_hp_mult
            } else {
                previous_hull_hp_factor
            };
            let next_shield_hp_factor = if round_shield_hp_mult.is_finite() {
                1.0 + round_shield_hp_mult
            } else {
                previous_shield_hp_factor
            };
            EffectAccumulator::apply_max_hp_multiplier_sums_to_attacker(
                attacker.to_mut(),
                MaxHpMultiplierUpdate {
                    base_hull_max: max_att_hull,
                    base_shield_max: setup.attacker.shield_health.max(0.0),
                    previous_hull_factor: previous_hull_hp_factor,
                    previous_shield_factor: previous_shield_hp_factor,
                    hull_fraction_sum: round_hull_hp_mult,
                    shield_fraction_sum: round_shield_hp_mult,
                    attacker_shield_remaining: &mut st.attacker_shield_remaining,
                },
            );
            st.attacker_hull_hp_multiplier_factor = next_hull_hp_factor;
            st.attacker_shield_hp_multiplier_factor = next_shield_hp_factor;
        }

        if !st.on_hit_timed_bonuses.is_empty() {
            st.on_hit_timed_bonuses
                .retain(|entry| entry.expires_round >= round_index);
        }
        if !st.attacker_damage_taken_crit_stacks.is_empty() {
            st.attacker_damage_taken_crit_stacks
                .retain(|stack| stack.expires_round >= round_index);
        }
        if !st.defender_damage_taken_crit_stacks.is_empty() {
            st.defender_damage_taken_crit_stacks
                .retain(|stack| stack.expires_round >= round_index);
        }
        if !st.attacker_reactive_stacks.is_empty() {
            st.attacker_reactive_stacks
                .retain(|stack| stack.expires_round >= round_index);
        }
        if !st.defender_reactive_stacks.is_empty() {
            st.defender_reactive_stacks
                .retain(|stack| stack.expires_round >= round_index);
        }
        let mut phase_effects = EffectAccumulator::default();
        let mut after_subround_carry = EffectAccumulator::default();
        after_subround_carry.set_trace_contributions(trace.is_enabled());
        // Every weapon starts from the round's sums. The carry stays empty until an
        // after-subround effect applies.
        let mut weapon_round_base = EffectAccumulator::default();
        weapon_round_base.set_trace_contributions(trace.is_enabled());
        weapon_round_base.merge_from(&phase_effects_round);
        weapon_round_base.merge_carry_additive(&after_subround_carry);
        let mut after_subround_carry_filled = false;
        let has_on_hit_crit_stack_rows = setup.attack_phase_has_on_hit_crit_stacks
            && attack_phase_filtered
                .iter()
                .any(|e| matches!(e.effect, AbilityEffect::OnHitCritDamageStack { .. }));
        defender_shield_break_carry.clear();
        for weapon_index in 0..num_sub_rounds {
            if st.total_hull_damage >= defender.hull_health
                || st.total_attacker_hull_damage >= attacker.hull_health
            {
                break;
            }
            if st.defender_reload_delay_pending > 0 {
                st.defender_reload_delay_this_round = st
                    .defender_reload_delay_this_round
                    .saturating_add(st.defender_reload_delay_pending);
                st.defender_reload_delay_pending = 0;
            }
            phase_effects.copy_from(&weapon_round_base);
            if after_subround_carry_filled {
                phase_effects.merge_carry_additive(&after_subround_carry);
            }
            let weapon_base = attacker
                .weapon_attack(weapon_index)
                .unwrap_or(attacker.attack);
            // Morale (+10% all piercing stats, applied after all other bonuses) enters the
            // damage-through model in two places: the pierce damage-through scalar here (itself
            // derived from the piercing stats at scenario build), and the per-shot dynamic
            // mitigation in `fire_attacker_weapon` via `apply_morale_piercing`.
            let mut effective_pierce = attacker.weapon_pierce(weapon_index)
                + phase_effects_round.pre_attack_pierce_bonus();
            if morale_triggered || st.attacker_morale_rounds_remaining > 0 {
                effective_pierce *= 1.0 + MORALE_PIERCING_BONUS;
            }
            phase_effects.add_effects(
                TimingWindow::AttackPhase,
                attack_phase_filtered.iter(),
                weapon_base,
                attack_phase_assimilated,
                round_index,
            );
            phase_effects.add_effects(
                TimingWindow::DefensePhase,
                defense_phase_filtered.iter(),
                weapon_base,
                defense_phase_assimilated,
                round_index,
            );

            // Weapon-scoped CombatBegin / RoundStart scalars (ModuleKinetic / ModuleEnergy
            // officers): excluded from `weapon_round_base` above, applied here only to weapons
            // matching the scope. Untyped weapons match every scope (lenient), preserving
            // pre-typing behavior for data without weapon types.
            if attacker_has_weapon_scoped_effects {
                let weapon_type = attacker.weapon_type(weapon_index);
                for effect in combat_begin_weapon_scoped
                    .iter()
                    .filter(|e| e.weapon_scope.matches(weapon_type))
                {
                    phase_effects.add_effect(
                        TimingWindow::CombatBegin,
                        scale_effect(effect.effect, combat_begin_assimilated_this_round),
                        attacker.attack,
                        round_index,
                        Some((effect.ability_name.as_str(), effect.officer_id.as_deref())),
                    );
                }
                for effect in round_start_weapon_scoped
                    .iter()
                    .filter(|e| e.weapon_scope.matches(weapon_type))
                {
                    phase_effects.add_effect(
                        TimingWindow::RoundStart,
                        scale_effect(effect.effect, round_start_assimilated),
                        attacker.attack,
                        round_index,
                        Some((effect.ability_name.as_str(), effect.officer_id.as_deref())),
                    );
                }
                // Scoped growth also persists when its source is not eligible
                // this round, but applies only to matching weapons.
                for (effect, accumulated) in round_start_effects
                    .iter()
                    .zip(galaxy_growth_by_source.iter())
                {
                    if *accumulated > 0.0
                        && effect.weapon_scope != WeaponTypeScope::All
                        && effect.weapon_scope.matches(weapon_type)
                    {
                        phase_effects.add_effect(
                            TimingWindow::RoundStart,
                            AbilityEffect::BaseWeaponDamageBonus(*accumulated),
                            weapon_base,
                            round_index,
                            Some((effect.ability_name.as_str(), effect.officer_id.as_deref())),
                        );
                    }
                }
            }

            // Inject the composed additive bonus of currently-active on-hit crit stacks (one per
            // weapon that hit within the last `duration_rounds`) into this sub-round's additive
            // crit-damage channel (`CritDamage` op=`Add`, matching `DamageTakenCritStack` below
            // and live Polaron Prototype battle logs). No allocation and no RNG draws.
            if st.on_hit_crit_stack_bonus != 0.0 {
                let active_stacks = st
                    .on_hit_crit_stack_expires
                    .iter()
                    .filter(|&&expiry| expiry >= round_index)
                    .count();
                if active_stacks > 0 {
                    phase_effects.add_effect(
                        TimingWindow::AttackPhase,
                        AbilityEffect::BaseCritDamageBonus(
                            st.on_hit_crit_stack_bonus * active_stacks as f64,
                        ),
                        weapon_base,
                        round_index,
                        Some(("on_hit_crit_stacks", None)),
                    );
                }
            }

            // These grants were produced by earlier volleys, never the current weapon.
            if !st.on_hit_timed_bonuses.is_empty() {
                let weapon_type = attacker.weapon_type(weapon_index);
                for entry in &st.on_hit_timed_bonuses {
                    if !entry.weapon_scope.matches(weapon_type) {
                        continue;
                    }
                    let source = &attack_phase_effects[entry.source_idx];
                    let meta = Some((source.ability_name.as_str(), source.officer_id.as_deref()));
                    phase_effects.add_effect(
                        TimingWindow::AttackPhase,
                        AbilityEffect::CritChanceBonus(entry.crit_chance),
                        weapon_base,
                        round_index,
                        meta,
                    );
                    phase_effects.add_effect(
                        TimingWindow::AttackPhase,
                        AbilityEffect::IsolyticCascadeDamageBonus(entry.cascade_damage),
                        weapon_base,
                        round_index,
                        meta,
                    );
                }
            }

            // Recorded PvE logs alternate volleys with the hostile firing first in each
            // weapon sub-round. Delayed or inactive hostile weapons still suppress the
            // after-subround window, but they must not suppress the player volley.
            let attacker_crit_bonus = if st.attacker_damage_taken_crit_stacks.is_empty() {
                0.0
            } else {
                damage_taken_crit_total(&st.attacker_damage_taken_crit_stacks, false)
            };
            if attacker_crit_bonus != 0.0 {
                phase_effects.add_effect(
                    TimingWindow::AttackPhase,
                    AbilityEffect::BaseCritDamageBonus(attacker_crit_bonus),
                    weapon_base,
                    round_index,
                    Some(("damage_taken_crit_stacks", None)),
                );
            }
            let att_reactive = if st.attacker_reactive_stacks.is_empty() {
                ReactiveStackTotals::default()
            } else {
                sum_reactive_stacks(
                    &st.attacker_reactive_stacks,
                    defender.weapon_type(weapon_index),
                )
            };
            let def_reactive = if st.defender_reactive_stacks.is_empty() {
                ReactiveStackTotals::default()
            } else {
                sum_reactive_stacks(
                    &st.defender_reactive_stacks,
                    attacker.weapon_type(weapon_index),
                )
            };
            if att_reactive.crit_chance != 0.0 {
                phase_effects.add_effect(
                    TimingWindow::AttackPhase,
                    AbilityEffect::CritChanceBonus(att_reactive.crit_chance),
                    weapon_base,
                    round_index,
                    Some(("reactive_damage_taken", None)),
                );
            }
            if att_reactive.base_crit_damage != 0.0 {
                phase_effects.add_effect(
                    TimingWindow::AttackPhase,
                    AbilityEffect::BaseCritDamageBonus(att_reactive.base_crit_damage),
                    weapon_base,
                    round_index,
                    Some(("reactive_damage_taken", None)),
                );
            }
            if att_reactive.base_weapon_damage != 0.0 {
                phase_effects.add_effect(
                    TimingWindow::AttackPhase,
                    AbilityEffect::BaseWeaponDamageBonus(att_reactive.base_weapon_damage),
                    weapon_base,
                    round_index,
                    Some(("reactive_damage_taken", None)),
                );
            }
            if att_reactive.attacker_shield_mitigation != 0.0 {
                phase_effects.add_effect(
                    TimingWindow::DefensePhase,
                    AbilityEffect::AttackerShieldMitigationBonus(
                        att_reactive.attacker_shield_mitigation,
                    ),
                    weapon_base,
                    round_index,
                    Some(("reactive_damage_taken", None)),
                );
            }
            let attacker_hull_before = st.attacker_hull_gross_damage_this_round;
            let attacker_shield_before = st.attacker_shield_gross_damage_this_round;
            let attacker_gross_damage_before = attacker_hull_before + attacker_shield_before;
            let mut counter_crit_hit_this_subround = false;
            let attacker_weapon_fires = attacker.weapon_fires_in_round(weapon_index, round_index);
            let defender_weapon = defender.weapon_attack(weapon_index);
            let defender_weapon_ready = if weapon_index < MAX_TRACKED_WEAPON_SLOTS {
                round_index >= st.defender_weapon_next_fire_round[weapon_index]
            } else {
                defender.weapon_fires_in_round(weapon_index, round_index)
            };
            let skip_defender_weapon = defender_weapon.is_some()
                && (!defender_weapon_ready
                    || (setup.defender_has_borg_cutting_beam
                        && setup.attacker_suppresses_borg_cutting_beam
                        && weapon_index == 1)
                    || (setup.defender_has_denticle_blade
                        && hostile_denticle_blade_gates_weapon(defender_crew, weapon_index)
                        && !st.defender_denticle_blade_active));
            if !skip_defender_weapon {
                if let Some(defender_weapon_attack) = defender_weapon {
                    let counter_reactive_crit_chance_reduction = att_reactive
                        .opp_crit_chance_reduction
                        + st.attacker_cum_hostile_crit_chance_reduction
                        + st.attacker_timed_crit_red
                            .iter()
                            .map(|e| e.reduction)
                            .sum::<f64>();
                    fire_defender_counter(FireDefenderCounter {
                        st: &mut st,
                        mitigation_memo: counter_mitigation_memo,
                        phase_effects_round: &mut phase_effects_round,
                        trace: &mut trace,
                        rng: &mut rng,
                        combat_ctx,
                        aux_ctx,
                        defender_aux_ctx,
                        defender_is_player_ship: setup.defender_is_player_ship,
                        config,
                        attacker: &attacker,
                        defender,
                        attacker_crew,
                        defender_crew,
                        round_index,
                        weapon_index,
                        defender_weapon_attack,
                        def_b_shots,
                        def_flat_shots,
                        incoming_shot_deflection: setup.incoming_shot_deflection,
                        weapon_base,
                        attack_phase_assimilated,
                        use_experimental_simd_damage_after_apex_base,
                        attacker_ship_type,
                        attacker_dodge_bonus,
                        attacker_mitigation_additive,
                        attacker_base_mitigation_bonus: attacker_base_mitigation_bonus
                            - defender_hostile_base_defense_reduction,
                        attacker_base_armor_bonus,
                        attacker_base_dodge_bonus: attacker_base_dodge_bonus_round
                            + att_reactive.base_dodge,
                        attacker_hostile_isolytic_damage_reduction,
                        attacker_base_mitigation_add,
                        attacker_pre_all_def_add: DefenderStats {
                            armor: attacker_pre_all_def_round.armor + att_reactive.pre_all_def_add,
                            shield_deflection: attacker_pre_all_def_round.shield_deflection
                                + att_reactive.pre_all_def_add,
                            dodge: attacker_pre_all_def_round.dodge + att_reactive.pre_all_def_add,
                        },
                        attacker_base_piercing_reduction,
                        attacker_base_armor_piercing_reduction,
                        defender_base_piercing_bonus,
                        defender_base_armor_piercing_bonus,
                        defender_base_shield_piercing_bonus,
                        defender_base_accuracy_bonus,
                        phase_effects: &phase_effects,
                        defender_shield_break_effects,
                        defender_shield_break_carry,
                        defender_combat_begin_effects,
                        defender_round_start_effects,
                        defender_attack_phase_effects,
                        defender_defense_phase_effects,
                        receive_damage_effects,
                        self_shield_break_effects,
                        hull_breach_effects,
                        osr_defense_armor_add: osr_round_delta.defense_armor_add,
                        osr_defense_shield_deflection_add: osr_round_delta
                            .defense_shield_deflection_add,
                        osr_defense_dodge_add: osr_round_delta.defense_dodge_add,
                        attacker_shield_mitigation_forced_zero: setup
                            .attacker_shield_mitigation_forced_zero,
                        attacker_has_hostile_counter_debuff: setup
                            .attacker_has_hostile_counter_debuff,
                        attacker_has_hostile_crit_damage_reduction: setup
                            .attacker_has_hostile_crit_damage_reduction,
                        attacker_has_hostile_crit_chance_reduction: setup
                            .attacker_has_hostile_crit_chance_reduction,
                        counter_opponent_weapon_damage_reduction: attacker_opp_wd_red_this_round
                            .for_weapon(defender.weapon_type(weapon_index))
                            + att_reactive.opp_weapon_damage_reduction,
                        counter_reactive_crit_chance_reduction,
                        counter_apex_barrier_flat_bonus: att_reactive.apex_barrier_flat,
                        counter_apex_barrier_multiplier_bonus: att_reactive.apex_barrier_multiplier,
                        defender_reactive_crit_chance_bonus: def_reactive.crit_chance,
                        defender_reactive_base_crit_damage_bonus: def_reactive.base_crit_damage,
                        defender_reactive_weapon_damage_bonus: def_reactive.base_weapon_damage,
                        counter_crit_hit_this_subround: &mut counter_crit_hit_this_subround,
                        attacker_has_apex_barrier_bonus: setup.attacker_has_apex_barrier_bonus,
                        defender_has_kemocite: setup.defender_has_kemocite,
                        defender_has_on_hit_stacks: setup.defender_has_on_hit_stacks,
                        defender_polaron_damage_bonus: setup.defender_polaron_damage_bonus,
                        lethal_on_weapon_hit_officer: setup.lethal_on_weapon_hit_officer,
                    });
                    // Schedule this weapon's next fire round from its cooldown interval plus any
                    // active `AllReloadSpeed` debuff (including Uhura self-shield-break procs
                    // triggered during this volley). Weapons that did not fire keep their existing
                    // recharge countdown and cannot be pushed back further while reloading.
                    if weapon_index < MAX_TRACKED_WEAPON_SLOTS {
                        let base_interval = defender
                            .weapon_firing_schedule(weapon_index)
                            .map(|s| s.interval_rounds)
                            .unwrap_or(1);
                        let reload_delay =
                            if defender.weapon_type(weapon_index) == WeaponType::Polaron {
                                0
                            } else {
                                st.defender_reload_delay_this_round
                            };
                        st.defender_weapon_next_fire_round[weapon_index] = round_index
                            .saturating_add(base_interval)
                            .saturating_add(reload_delay);
                    }
                }
            }
            if st.total_attacker_hull_damage >= attacker.hull_health {
                break;
            }

            let weapon_index_u = weapon_index as u32;
            if emit_snapshots {
                let snap = build_combat_state_snapshot(
                    SnapshotAnchor::BeforeOutboundShot,
                    round_index,
                    Some(weapon_index_u),
                    None,
                    &attacker,
                    defender,
                    st.total_hull_damage,
                    st.total_attacker_hull_damage,
                    st.defender_shield_remaining,
                    st.attacker_shield_remaining,
                    combat_ctx,
                    st.assimilated_rounds_remaining,
                    st.defender_assimilated_rounds_remaining,
                    Some(&phase_effects),
                );
                trace.record(state_snapshot_as_combat_event(&snap));
            }

            let effective_apex_shred =
                (attacker.apex_shred + phase_effects.composed_apex_shred_bonus()).max(0.0);
            // Attacker-crew ApexBarrierBonus seats are defensive (counter-fire path only);
            // outbound damage faces only the defender's own barrier (scaled by defender reactive
            // ApexBarrierMultiplierBonus in PvP).
            let effective_apex_barrier =
                (defender.apex_barrier.max(0.0) + def_reactive.apex_barrier_flat).max(0.0)
                    * (1.0 + def_reactive.apex_barrier_multiplier);
            // Programmable Matter final-damage reduction rides the per-shot apex factor: both
            // multiply the combined post-compose pool (standard + isolytic), scalar and SIMD.
            let apex_damage_factor =
                compute_apex_damage_factor(effective_apex_shred, effective_apex_barrier)
                    * setup.outbound_final_damage_factor;

            let effective_shots = if attacker_weapon_fires {
                let wt = attacker.weapon_type(weapon_index);
                effective_shots_for_weapon_with_flat(
                    attacker.weapon_base_shots(weapon_index),
                    b_shots.for_weapon(wt),
                    attacker_flat_shots.for_weapon(wt),
                )
            } else {
                0
            };
            let defender_alive_before_shot = st.total_hull_damage < defender.hull_health;
            let shield_before_weapon = st.defender_shield_remaining;
            let defender_hull_before = st.total_hull_damage;
            let defender_shield_before = st.total_shield_damage;
            let defender_damage_before = defender_hull_before + defender_shield_before;
            let mut outbound_crit_hit_this_subround = false;
            let mut effective_attacker_crit_reduction = effective_attacker_crit_reduction;
            if !st.defender_damage_taken_crit_stacks.is_empty() {
                effective_attacker_crit_reduction.additive_points +=
                    damage_taken_crit_total(&st.defender_damage_taken_crit_stacks, true);
            }
            if effective_shots > 0 {
                let outbound_reactive_crit_chance_reduction = def_reactive
                    .opp_crit_chance_reduction
                    + defender_combat_begin_crit_red_this_round
                    + st.defender_cum_hostile_crit_chance_reduction
                    + st.defender_timed_crit_red
                        .iter()
                        .map(|e| e.reduction)
                        .sum::<f64>();
                let attacker_base_armor_piercing_bonus = attacker_base_armor_piercing_bonus_round
                    + st.attacker_cum_base_armor_piercing_bonus
                    - defender_hostile_base_armor_piercing_reduction;
                let attacker_pre_all_pierce_add = AttackerStats {
                    armor_piercing: attacker_pre_all_pierce_round.armor_piercing
                        + st.attacker_cum_pre_all_pierce.armor_piercing
                        + att_reactive.pre_all_pierce_add,
                    shield_piercing: attacker_pre_all_pierce_round.shield_piercing
                        + st.attacker_cum_pre_all_pierce.shield_piercing
                        + att_reactive.pre_all_pierce_add,
                    accuracy: attacker_pre_all_pierce_round.accuracy
                        + st.attacker_cum_pre_all_pierce.accuracy
                        + att_reactive.pre_all_pierce_add,
                };
                let attacker_hostile_all_defenses_flat_sub =
                    attacker_hostile_all_defenses_flat_sub_round
                        + st.attacker_cum_hostile_all_defenses_flat_sub;
                let attacker_hostile_base_dodge_reduction =
                    st.attacker_cum_hostile_base_dodge_reduction;
                let defender_cb_chance_shield_mit_bonus =
                    if st.defender_cb_chance_shield_mit.is_empty() {
                        0.0
                    } else {
                        let def_cb_assim = if st.defender_assimilated_rounds_remaining > 0 {
                            ASSIMILATED_EFFECTIVENESS_MULTIPLIER
                        } else {
                            1.0
                        };
                        st.defender_cb_chance_shield_mit
                            .iter()
                            .filter(|&&(_, expires)| round_index <= expires)
                            .map(|&(b, _)| b * def_cb_assim)
                            .sum::<f64>()
                    };
                fire_attacker_weapon(FireAttackerWeapon {
                    st: &mut st,
                    mitigation_memo: outbound_mitigation_memo,
                    phase_effects_round: &mut phase_effects_round,
                    trace: &mut trace,
                    rng: &mut rng,
                    combat_ctx,
                    aux_ctx,
                    defender_aux_ctx,
                    defender_is_player_ship: setup.defender_is_player_ship,
                    config,
                    attacker: &attacker,
                    defender,
                    round_index,
                    weapon_index,
                    shield_before_weapon,
                    attack_phase_filtered: &attack_phase_filtered,
                    defense_phase_filtered: &defense_phase_filtered,
                    defense_phase_assimilated,
                    weapon_base,
                    effective_pierce,
                    effective_shots,
                    apex_damage_factor,
                    effective_attacker_crit_reduction,
                    breach_crit_chance_per_hit,
                    breach_crit_damage_per_crit,
                    attack_phase_assimilated,
                    emit_snapshots,
                    use_simd_outbound_weapon_path,
                    attacker_accuracy_bonus,
                    attacker_base_armor_piercing_add,
                    attacker_base_piercing_bonus,
                    attacker_base_armor_piercing_bonus,
                    attacker_base_shield_piercing_bonus: attacker_base_shield_piercing_bonus_round,
                    attacker_base_accuracy_bonus: attacker_base_accuracy_bonus_round,
                    attacker_pre_all_pierce_add,
                    attacker_flat_weapon_damage_pre_crit: attacker_flat_weapon_damage_this_round
                        .for_weapon(attacker.weapon_type(weapon_index)),
                    attacker_hostile_base_defense_reduction,
                    attacker_hostile_base_dodge_reduction,
                    attacker_hostile_all_defenses_flat_sub,
                    phase_effects: &mut phase_effects,
                    hull_breach_effects,
                    defender_inbound_defense_filtered: &defender_inbound_defense_filtered,
                    hostile_combat_begin_isolytic_defense,
                    defender_infusion_mitigation,
                    defender_receive_damage_effects,
                    defender_isolytic_vulnerability: setup.defender_isolytic_vulnerability,
                    defender_negates_standard_damage: setup.defender_negates_standard_damage,
                    defender_shield_restore_on_deplete: setup.defender_shield_restore_on_deplete,
                    shield_routing_mitigation_override,
                    attack_phase_has_per_shot_triggers: setup.attack_phase_has_per_shot_triggers,
                    defense_phase_has_burning: setup.defense_phase_has_burning,
                    defender_inbound_defense_has_burning: setup
                        .defender_inbound_defense_has_burning,
                    outbound_opponent_weapon_damage_reduction: defender_opp_wd_red_this_round
                        .for_weapon(attacker.weapon_type(weapon_index))
                        + def_reactive.opp_weapon_damage_reduction,
                    outbound_reactive_crit_chance_reduction,
                    defender_reactive_shield_mitigation_bonus: def_reactive
                        .attacker_shield_mitigation
                        + defender_cb_chance_shield_mit_bonus,
                    outbound_crit_hit_this_subround: &mut outbound_crit_hit_this_subround,
                });
            }

            // Damage-taken effects resolve after both volleys of this sub-round.
            let attacker_took_hull =
                st.attacker_hull_gross_damage_this_round > attacker_hull_before;
            let attacker_took_shield =
                st.attacker_shield_gross_damage_this_round > attacker_shield_before;
            if setup.defense_phase_has_damage_taken_crit_stacks
                && st.attacker_hull_gross_damage_this_round
                    + st.attacker_shield_gross_damage_this_round
                    > attacker_gross_damage_before
            {
                grant_damage_taken_crit_stacks(
                    &mut st.attacker_damage_taken_crit_stacks,
                    &mut trace,
                    round_index,
                    &attacker,
                    defense_phase_filtered.iter(),
                    defense_phase_assimilated,
                );
            }
            if setup.defense_phase_has_reactive_damage_taken
                && (attacker_took_hull || attacker_took_shield || counter_crit_hit_this_subround)
            {
                let breach_before = st.defender_hull_breach_rounds;
                grant_reactive_damage_taken_stacks(
                    &mut st.attacker_reactive_stacks,
                    &mut st.defender_burning_rounds,
                    &mut st.defender_hull_breach_rounds,
                    &mut st.attacker_morale_rounds_remaining,
                    &mut st.defender_shield_remaining,
                    &mut trace,
                    &mut rng,
                    round_index,
                    &attacker,
                    defense_phase_filtered.iter(),
                    defense_phase_assimilated,
                    ReactiveDamageTakenEvents {
                        took_hull: attacker_took_hull,
                        took_shield: attacker_took_shield,
                        took_crit: counter_crit_hit_this_subround,
                        is_last_sub_round: weapon_index + 1 == num_sub_rounds,
                    },
                );
                combat_ctx.defender_burning_active = st.defender_burning_rounds > 0;
                combat_ctx.defender_hull_breach_active = st.defender_hull_breach_rounds > 0;
                combat_ctx.attacker_morale_active =
                    morale_triggered || st.attacker_morale_rounds_remaining > 0;
                if breach_before == 0
                    && st.defender_hull_breach_rounds > 0
                    && !hull_breach_effects.is_empty()
                {
                    copy_ctx_dynamic(aux_ctx, combat_ctx);
                    let hb_filtered =
                        filter_effects_by_condition_borrowed(hull_breach_effects, aux_ctx);
                    record_ability_activations(
                        &mut trace,
                        round_index,
                        "hull_breach",
                        &attacker,
                        hb_filtered.iter(),
                        st.assimilated_rounds_remaining > 0,
                    );
                    phase_effects_round.add_effects(
                        TimingWindow::HullBreach,
                        hb_filtered.iter(),
                        weapon_base,
                        st.assimilated_rounds_remaining > 0,
                        round_index,
                    );
                }
            }
            if st.attacker_morale_rounds_remaining > 0 {
                // Own shields can break into timed morale during the counter volley above.
                combat_ctx.attacker_morale_active = true;
            }
            let defender_took_hull = st.total_hull_damage > defender_hull_before;
            let defender_took_shield = st.total_shield_damage > defender_shield_before;
            if setup.defender_inbound_defense_has_damage_taken_crit_stacks
                && st.total_hull_damage + st.total_shield_damage > defender_damage_before
                && st.total_hull_damage < defender.hull_health
            {
                grant_damage_taken_crit_stacks(
                    &mut st.defender_damage_taken_crit_stacks,
                    &mut trace,
                    round_index,
                    defender,
                    defender_inbound_defense_filtered.iter(),
                    st.defender_assimilated_rounds_remaining > 0,
                );
            }
            if setup.defender_inbound_defense_has_reactive_damage_taken
                && (defender_took_hull || defender_took_shield || outbound_crit_hit_this_subround)
                && st.total_hull_damage < defender.hull_health
            {
                grant_reactive_damage_taken_stacks(
                    &mut st.defender_reactive_stacks,
                    &mut st.attacker_burning_rounds,
                    &mut st.attacker_hull_breach_rounds,
                    &mut st.defender_morale_rounds_remaining,
                    &mut st.attacker_shield_remaining,
                    &mut trace,
                    &mut rng,
                    round_index,
                    defender,
                    defender_inbound_defense_filtered.iter(),
                    st.defender_assimilated_rounds_remaining > 0,
                    ReactiveDamageTakenEvents {
                        took_hull: defender_took_hull,
                        took_shield: defender_took_shield,
                        took_crit: outbound_crit_hit_this_subround,
                        is_last_sub_round: weapon_index + 1 == num_sub_rounds,
                    },
                );
                combat_ctx.attacker_burning_active = st.attacker_burning_rounds > 0;
                combat_ctx.attacker_hull_breach_active = st.attacker_hull_breach_rounds > 0;
                combat_ctx.defender_morale_active = st.defender_morale_rounds_remaining > 0;
            }

            // Client trigger10 (enemy takes hit) fires after the weapon. A volley
            // grants once even when it has multiple shots; combat ends before more
            // grants if the target was destroyed. No RNG is consumed by certain buffs.
            if setup.attack_phase_has_on_hit_timed_bonuses
                && defender_alive_before_shot
                && st.total_hull_damage < defender.hull_health
                && effective_shots > 0
                && attacker.weapon_attack(weapon_index).is_some()
            {
                let weapon_type = attacker.weapon_type(weapon_index);
                for (source_idx, effect) in attack_phase_filtered.iter_indexed() {
                    if !effect.weapon_scope.matches(weapon_type) {
                        continue;
                    }
                    if let AbilityEffect::OnHitTimedBonus {
                        duration_rounds, ..
                    } = effect.effect
                    {
                        record_ability_activations(
                            &mut trace,
                            round_index,
                            "after_hit",
                            &attacker,
                            std::slice::from_ref(effect),
                            attack_phase_assimilated,
                        );
                        if let AbilityEffect::OnHitTimedBonus {
                            crit_chance,
                            cascade_damage,
                            ..
                        } = scale_active_effect(effect, attack_phase_assimilated)
                        {
                            st.on_hit_timed_bonuses.push(OnHitTimedBonusEntry {
                                expires_round: round_index
                                    .saturating_add(duration_rounds.max(1) - 1),
                                weapon_scope: effect.weapon_scope,
                                crit_chance,
                                cascade_damage,
                                source_idx,
                            });
                        }
                    }
                }
            }

            if setup.attack_phase_has_on_hit_crit_chance_reduction
                && defender_alive_before_shot
                && st.total_hull_damage < defender.hull_health
                && effective_shots > 0
                && attacker.weapon_attack(weapon_index).is_some()
            {
                let weapon_type = attacker.weapon_type(weapon_index);
                for effect in attack_phase_filtered.iter() {
                    if !effect.weapon_scope.matches(weapon_type) {
                        continue;
                    }
                    if let AbilityEffect::TimedHostileCritChanceReduction {
                        reduction,
                        cumulative: true,
                        ..
                    } = scale_active_effect(effect, attack_phase_assimilated)
                    {
                        st.attacker_cum_hostile_crit_chance_reduction += reduction;
                        record_ability_activations(
                            &mut trace,
                            round_index,
                            "after_hit",
                            &attacker,
                            std::slice::from_ref(effect),
                            attack_phase_assimilated,
                        );
                    }
                }
            }
            if setup.attack_phase_has_on_hit_pre_all_piercing
                && defender_alive_before_shot
                && st.total_hull_damage < defender.hull_health
                && effective_shots > 0
                && attacker.weapon_attack(weapon_index).is_some()
            {
                let weapon_type = attacker.weapon_type(weapon_index);
                for effect in attack_phase_filtered.iter() {
                    if !effect.weapon_scope.matches(weapon_type) {
                        continue;
                    }
                    if let AbilityEffect::OnHitPreAllPiercingAdd {
                        armor_piercing,
                        shield_piercing,
                        accuracy,
                    } = scale_active_effect(effect, attack_phase_assimilated)
                    {
                        st.attacker_cum_pre_all_pierce.armor_piercing += armor_piercing;
                        st.attacker_cum_pre_all_pierce.shield_piercing += shield_piercing;
                        st.attacker_cum_pre_all_pierce.accuracy += accuracy;
                        record_ability_activations(
                            &mut trace,
                            round_index,
                            "after_hit",
                            &attacker,
                            std::slice::from_ref(effect),
                            attack_phase_assimilated,
                        );
                    }
                }
            }
            if setup.attack_phase_has_on_hit_base_armor_piercing
                && defender_alive_before_shot
                && st.total_hull_damage < defender.hull_health
                && effective_shots > 0
                && attacker.weapon_attack(weapon_index).is_some()
            {
                let weapon_type = attacker.weapon_type(weapon_index);
                for effect in attack_phase_filtered.iter() {
                    if !effect.weapon_scope.matches(weapon_type) {
                        continue;
                    }
                    if let AbilityEffect::OnHitBaseArmorPiercingBonus(v) =
                        scale_active_effect(effect, attack_phase_assimilated)
                    {
                        st.attacker_cum_base_armor_piercing_bonus += v;
                        record_ability_activations(
                            &mut trace,
                            round_index,
                            "after_hit",
                            &attacker,
                            std::slice::from_ref(effect),
                            attack_phase_assimilated,
                        );
                    }
                }
            }
            if setup.attack_phase_has_on_hit_shield_drain
                && defender_alive_before_shot
                && st.total_hull_damage < defender.hull_health
                && effective_shots > 0
                && attacker.weapon_attack(weapon_index).is_some()
                && defender.shield_health > 0.0
            {
                let weapon_type = attacker.weapon_type(weapon_index);
                for effect in attack_phase_filtered.iter() {
                    if !effect.weapon_scope.matches(weapon_type) {
                        continue;
                    }
                    if let AbilityEffect::OnHitDefenderShieldDrainFlat(v) =
                        scale_active_effect(effect, attack_phase_assimilated)
                    {
                        if v.is_finite() && v > 0.0 {
                            let shield_before_drain = st.defender_shield_remaining;
                            st.defender_shield_remaining =
                                (st.defender_shield_remaining - v).max(0.0);
                            if setup.defender_shield_restore_on_deplete
                                && shield_before_drain > 0.0
                                && st.defender_shield_remaining <= 0.0
                            {
                                st.defender_shield_remaining = defender.shield_health.max(0.0);
                            }
                            record_ability_activations(
                                &mut trace,
                                round_index,
                                "after_hit",
                                &attacker,
                                std::slice::from_ref(effect),
                                attack_phase_assimilated,
                            );
                        }
                    }
                }
            }
            if setup.attack_phase_has_on_hit_hostile_all_defenses_flat_sub
                && defender_alive_before_shot
                && st.total_hull_damage < defender.hull_health
                && effective_shots > 0
                && attacker.weapon_attack(weapon_index).is_some()
            {
                let weapon_type = attacker.weapon_type(weapon_index);
                for effect in attack_phase_filtered.iter() {
                    if !effect.weapon_scope.matches(weapon_type) {
                        continue;
                    }
                    if let AbilityEffect::OnHitHostileAllDefensesFlatSub(v) =
                        scale_active_effect(effect, attack_phase_assimilated)
                    {
                        if v.is_finite() && v > 0.0 {
                            st.attacker_cum_hostile_all_defenses_flat_sub += v;
                            record_ability_activations(
                                &mut trace,
                                round_index,
                                "after_hit",
                                &attacker,
                                std::slice::from_ref(effect),
                                attack_phase_assimilated,
                            );
                        }
                    }
                }
            }
            if setup.attack_phase_has_on_hit_reactive_defense_delta
                && att_reactive.bridge_officer_defense > 0.0
                && defender_alive_before_shot
                && st.total_hull_damage < defender.hull_health
                && effective_shots > 0
                && attacker.weapon_attack(weapon_index).is_some()
            {
                let weapon_type = attacker.weapon_type(weapon_index);
                for effect in attack_phase_filtered.iter() {
                    if !effect.weapon_scope.matches(weapon_type) {
                        continue;
                    }
                    if let AbilityEffect::ReactiveDefenseDelta {
                        target,
                        coefficient,
                        on_hit: true,
                        ..
                    } = scale_active_effect(effect, attack_phase_assimilated)
                    {
                        let delta = coefficient * att_reactive.bridge_officer_defense;
                        if delta.is_finite() && delta > 0.0 {
                            match target {
                                CrewStatScaledTarget::DefenderShieldDrainFlat
                                    if defender.shield_health > 0.0 =>
                                {
                                    let shield_before_drain = st.defender_shield_remaining;
                                    st.defender_shield_remaining =
                                        (st.defender_shield_remaining - delta).max(0.0);
                                    if setup.defender_shield_restore_on_deplete
                                        && shield_before_drain > 0.0
                                        && st.defender_shield_remaining <= 0.0
                                    {
                                        st.defender_shield_remaining =
                                            defender.shield_health.max(0.0);
                                    }
                                }
                                CrewStatScaledTarget::DefenderAllDefensesFlatSub => {
                                    st.attacker_cum_hostile_all_defenses_flat_sub += delta;
                                }
                                CrewStatScaledTarget::AllPiercingPreAll => {
                                    st.attacker_cum_pre_all_pierce.armor_piercing += delta;
                                    st.attacker_cum_pre_all_pierce.shield_piercing += delta;
                                    st.attacker_cum_pre_all_pierce.accuracy += delta;
                                }
                                CrewStatScaledTarget::BaseArmorPiercingPreAll => {
                                    st.attacker_cum_pre_all_pierce.armor_piercing += delta;
                                }
                                CrewStatScaledTarget::BaseShieldPiercingPreAll => {
                                    st.attacker_cum_pre_all_pierce.shield_piercing += delta;
                                }
                                CrewStatScaledTarget::BaseAccuracyPreAll => {
                                    st.attacker_cum_pre_all_pierce.accuracy += delta;
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            if setup.defender_attack_phase_has_on_hit_crit_chance_reduction
                && !skip_defender_weapon
                && defender_weapon.is_some()
                && st.total_attacker_hull_damage < attacker.hull_health
            {
                let def_persp_ctx = defender_perspective_context(
                    &setup.defender_begin_ctx,
                    combat_ctx,
                    &st,
                    setup.defender_is_player_ship,
                );
                let def_assim = st.defender_assimilated_rounds_remaining > 0;
                let weapon_type = defender.weapon_type(weapon_index);
                for effect in defender_attack_phase_effects.iter() {
                    if !effect.weapon_scope.matches(weapon_type) {
                        continue;
                    }
                    if effect
                        .condition
                        .as_ref()
                        .is_some_and(|c| !c.evaluate(&def_persp_ctx))
                    {
                        continue;
                    }
                    if let AbilityEffect::TimedHostileCritChanceReduction {
                        reduction,
                        cumulative: true,
                        ..
                    } = scale_active_effect(effect, def_assim)
                    {
                        st.defender_cum_hostile_crit_chance_reduction += reduction;
                        record_ability_activations(
                            &mut trace,
                            round_index,
                            "after_hit",
                            defender,
                            std::slice::from_ref(effect),
                            def_assim,
                        );
                    }
                }
            }

            // Re-arm on-hit crit stacks: a weapon that fired (hits are guaranteed in this
            // engine, matching in-game behavior) refreshes its own stack slot. The refreshed
            // stack benefits LATER weapons this round and all weapons for `duration_rounds`;
            // semantics: at most one concurrent stack per weapon, refreshed on that weapon's
            // next hit ("once per weapon"). A stricter once-per-fight reading would need a
            // proc bitmask here; both readings agree for fights ≤ duration_rounds.
            if has_on_hit_crit_stack_rows
                && defender_alive_before_shot
                && effective_shots > 0
                && attacker.weapon_attack(weapon_index).is_some()
            {
                for effect in attack_phase_filtered.iter() {
                    if let AbilityEffect::OnHitCritDamageStack {
                        bonus,
                        duration_rounds,
                    } = scale_effect(effect.effect, attack_phase_assimilated)
                    {
                        let slot = weapon_index.min(MAX_TRACKED_WEAPON_SLOTS - 1);
                        // Active for `duration_rounds` counting this round.
                        st.on_hit_crit_stack_expires[slot] =
                            round_index + duration_rounds.max(1) - 1;
                        st.on_hit_crit_stack_bonus = bonus;
                    }
                }
            }

            let shield_broke_this_round =
                shield_before_weapon > 0.0 && st.defender_shield_remaining <= 0.0;
            if shield_broke_this_round
                && (!shield_break_effects.is_empty() || !defender_shield_break_effects.is_empty())
            {
                if !defender_shield_break_effects.is_empty() {
                    sync_defender_ctx_dynamic(
                        defender_aux_ctx,
                        combat_ctx,
                        &st,
                        setup.defender_is_player_ship,
                    );
                }
                process_defender_shield_break(
                    &mut trace,
                    &mut rng,
                    round_index,
                    &attacker,
                    defender,
                    combat_ctx,
                    defender_aux_ctx,
                    shield_break_effects,
                    defender_shield_break_effects,
                    attack_phase_assimilated,
                    weapon_base,
                    &mut phase_effects_round,
                    &mut st.defender_burning_rounds,
                    &mut st.defender_reload_delay_pending,
                    &mut st.defender_shield_remaining,
                    &mut st.total_hull_damage,
                    defender_shield_break_carry,
                );
                for (row, effect) in
                    filter_effects_mask(shield_break_effects, combat_ctx).iter_indexed()
                {
                    if let AbilityEffect::BaseWeaponDamageBonus(v) =
                        scale_active_effect(effect, attack_phase_assimilated)
                    {
                        push_shield_break_grant(
                            &mut st.attacker_reactive_stacks,
                            &mut st.enemy_shield_break_grants,
                            row,
                            ReactiveDamageTakenKind::BaseWeaponDamageBonus(v),
                        );
                    }
                }
            }

            if skip_defender_weapon
                || (!attacker_weapon_fires
                    && attacker.weapon_attack(weapon_index).is_some()
                    && defender_weapon.is_none())
            {
                continue;
            }

            if !after_subround_effects.is_empty() {
                set_ctx_dynamic(
                    aux_ctx,
                    round_index,
                    CtxVitals {
                        defender_hull_pct: 1.0
                            - (st.total_hull_damage / defender.hull_health.max(0.0)).min(1.0),
                        defender_shield_pct: if defender.shield_health > 0.0 {
                            st.defender_shield_remaining / defender.shield_health
                        } else {
                            1.0
                        },
                        attacker_hull_pct: 1.0
                            - (st.total_attacker_hull_damage / attacker.hull_health.max(0.0))
                                .min(1.0),
                        attacker_shield_pct: if attacker.shield_health > 0.0 {
                            st.attacker_shield_remaining / attacker.shield_health
                        } else {
                            1.0
                        },
                    },
                    CtxStatusFlags {
                        attacker_morale_active: combat_ctx.attacker_morale_active,
                        defender_morale_active: st.defender_morale_rounds_remaining > 0,
                        defender_burning_active: st.defender_burning_rounds > 0,
                        defender_hull_breach_active: st.defender_hull_breach_rounds > 0,
                        attacker_burning_active: st.attacker_burning_rounds > 0,
                        attacker_hull_breach_active: st.attacker_hull_breach_rounds > 0,
                        defender_assimilated_active: st.defender_assimilated_rounds_remaining > 0,
                    },
                );
                let after_subround_filtered = filter_effects_mask(after_subround_effects, aux_ctx);
                record_ability_activations(
                    &mut trace,
                    round_index,
                    "after_subround",
                    &attacker,
                    after_subround_filtered.iter(),
                    attack_phase_assimilated,
                );
                roll_burning_triggers(
                    &mut RoundPhaseCtx {
                        trace: &mut trace,
                        rng: &mut rng,
                        round_index,
                    },
                    after_subround_filtered.iter(),
                    attack_phase_assimilated,
                    "after_subround",
                    &attacker.id,
                    None,
                    &mut st.defender_burning_rounds,
                );
                after_subround_carry_filled |= !after_subround_filtered.is_empty();
                after_subround_carry.add_effects(
                    TimingWindow::AfterSubround,
                    after_subround_filtered.iter(),
                    weapon_base,
                    attack_phase_assimilated,
                    round_index,
                );
            }
        }

        let (bonus_damage, burning_damage, attacker_burning_damage) = apply_round_end_phase(
            &mut trace,
            &mut rng,
            aux_ctx,
            defender_aux_ctx,
            setup.defender_is_player_ship,
            round_index,
            &attacker,
            defender,
            defender_crew,
            combat_ctx,
            round_end_effects,
            defender_round_end_effects,
            attacker_fight_start_hull,
            round_end_assimilated_early,
            &mut phase_effects_round,
            &mut st.defender_burning_rounds,
            &mut st.defender_kemocite_stacks,
            st.attacker_burning_rounds,
            st.assimilated_rounds_remaining,
            st.defender_assimilated_rounds_remaining,
            &mut st.total_hull_damage,
            &mut st.total_attacker_hull_damage,
            st.defender_effective_max_hull,
            st.attacker_effective_max_hull,
            &mut st.attacker_hull_gross_damage_this_round,
            &mut st.attacker_shield_remaining,
            &mut st.defender_shield_remaining,
            &mut st.total_shield_damage,
            setup.defender_shield_damage_routing_regen.is_some(),
            setup.round_end_has_burning,
            setup.defender_has_kemocite,
            setup.defender_has_lethal_end_of_round,
            setup.attacker_suppresses_borg_cutting_beam,
        );

        if setup.attacker_has_round_end_hostile_dodge_reduction {
            // `aux_ctx` holds this round's closing vitals. Read the live status counters too, so a
            // breach landed by this round's own volleys counts at its end.
            aux_ctx.defender_hull_breach_active = st.defender_hull_breach_rounds > 0;
            aux_ctx.defender_burning_active = st.defender_burning_rounds > 0;
            for effect in filter_effects_mask(round_end_effects, aux_ctx).iter() {
                if let AbilityEffect::CumulativeHostileBaseDodgeReduction(v) =
                    scale_active_effect(effect, round_end_assimilated_early)
                {
                    st.attacker_cum_hostile_base_dodge_reduction += v;
                }
            }
        }

        st.defender_burning_rounds = st.defender_burning_rounds.saturating_sub(1);
        st.defender_hull_breach_rounds = st.defender_hull_breach_rounds.saturating_sub(1);
        st.attacker_burning_rounds = st.attacker_burning_rounds.saturating_sub(1);
        st.attacker_hull_breach_rounds = st.attacker_hull_breach_rounds.saturating_sub(1);
        st.assimilated_rounds_remaining = st.assimilated_rounds_remaining.saturating_sub(1);
        st.defender_assimilated_rounds_remaining =
            st.defender_assimilated_rounds_remaining.saturating_sub(1);
        st.attacker_morale_rounds_remaining = st.attacker_morale_rounds_remaining.saturating_sub(1);
        st.defender_morale_rounds_remaining = st.defender_morale_rounds_remaining.saturating_sub(1);

        trace.record_if(|| CombatEvent {
            event_type: "end_of_round_effects".to_string(),
            round_index,
            phase: "end".to_string(),
            source: EventSource {
                player_bonus_source: Some("round_end_bonus".to_string()),
                ..EventSource::default()
            },
            weapon_index: None,
            values: Map::from_iter([
                (
                    "bonus_damage".to_string(),
                    Value::from(round_f64(bonus_damage)),
                ),
                (
                    "burning_damage".to_string(),
                    Value::from(round_f64(burning_damage)),
                ),
                (
                    "attacker_burning_damage".to_string(),
                    Value::from(round_f64(attacker_burning_damage)),
                ),
                (
                    "running_hull_damage".to_string(),
                    Value::from(round_f64(st.total_hull_damage)),
                ),
            ]),
        });

        if emit_snapshots {
            set_ctx_dynamic(
                aux_ctx,
                round_index,
                CtxVitals {
                    defender_hull_pct: 1.0
                        - (st.total_hull_damage / defender.hull_health.max(0.0)).min(1.0),
                    defender_shield_pct: if defender.shield_health > 0.0 {
                        st.defender_shield_remaining / defender.shield_health
                    } else {
                        1.0
                    },
                    attacker_hull_pct: 1.0
                        - (st.total_attacker_hull_damage / attacker.hull_health.max(0.0)).min(1.0),
                    attacker_shield_pct: if attacker.shield_health > 0.0 {
                        st.attacker_shield_remaining / attacker.shield_health
                    } else {
                        1.0
                    },
                },
                CtxStatusFlags {
                    attacker_morale_active: combat_ctx.attacker_morale_active,
                    defender_morale_active: st.defender_morale_rounds_remaining > 0,
                    defender_burning_active: st.defender_burning_rounds > 0,
                    defender_hull_breach_active: st.defender_hull_breach_rounds > 0,
                    attacker_burning_active: st.attacker_burning_rounds > 0,
                    attacker_hull_breach_active: st.attacker_hull_breach_rounds > 0,
                    defender_assimilated_active: st.defender_assimilated_rounds_remaining > 0,
                },
            );
            let snap = build_combat_state_snapshot(
                SnapshotAnchor::EndOfRoundPostEffects,
                round_index,
                None,
                None,
                &attacker,
                defender,
                st.total_hull_damage,
                st.total_attacker_hull_damage,
                st.defender_shield_remaining,
                st.attacker_shield_remaining,
                aux_ctx,
                st.assimilated_rounds_remaining,
                st.defender_assimilated_rounds_remaining,
                Some(&phase_effects_round),
            );
            trace.record(state_snapshot_as_combat_event(&snap));
        }

        // Fight ends when defender or attacker runs out of hull (HHP).
        let defender_hull_now = (defender.hull_health - st.total_hull_damage).max(0.0);
        let mut attacker_hull_now = (attacker.hull_health - st.total_attacker_hull_damage).max(0.0);
        if defender_hull_now <= 0.0 && !kill_effects.is_empty() {
            attacker_hull_now = resolve_defender_kill(
                &mut trace,
                &mut rng,
                aux_ctx,
                round_index,
                &attacker,
                defender,
                combat_ctx,
                kill_effects,
                st.assimilated_rounds_remaining,
                st.defender_assimilated_rounds_remaining,
                st.defender_shield_remaining,
                st.attacker_shield_remaining,
                &mut st.total_attacker_hull_damage,
                &mut st.defender_burning_rounds,
            );
        }
        st.attacker_hull_gross_damage_last_round = st.attacker_hull_gross_damage_this_round;
        st.attacker_hull_gross_damage_this_round = 0.0;
        st.attacker_shield_gross_damage_last_round = st.attacker_shield_gross_damage_this_round;
        st.attacker_shield_gross_damage_this_round = 0.0;

        if defender_hull_now <= 0.0 || attacker_hull_now <= 0.0 {
            break;
        }
    }

    if !combat_end_effects.is_empty() || trace.is_enabled() {
        apply_combat_end_phase(
            &mut trace,
            aux_ctx,
            rounds_completed,
            &attacker,
            defender,
            combat_end_effects,
            &mut st.attacker_shield_remaining,
            &mut st.total_attacker_hull_damage,
            &mut st.defender_shield_remaining,
            &mut st.total_shield_damage,
            &mut st.total_hull_damage,
            setup.defender_shield_damage_routing_regen.is_some(),
        );
    }

    let total_damage = st.total_hull_damage + st.total_shield_damage;
    let total_isolytic_damage = st.total_isolytic_damage;
    let attacker_hull_remaining = (attacker.hull_health - st.total_attacker_hull_damage).max(0.0);
    let defender_hull_remaining = (defender.hull_health - st.total_hull_damage).max(0.0);
    let defender_shield_remaining = st.defender_shield_remaining;
    let attacker_shield_remaining = st.attacker_shield_remaining;
    // Both ships alive at the configured round cap = timeout. In game a timed-out fight yields
    // no kill/loot (the attacker survives but does not win), so a timeout is always a loss for
    // the attacker — there is no hull-comparison tiebreak. `winner_by_round_limit` reports that
    // the round limit (config.rounds, a hostile engagement limit like Q Junior's Twist, or
    // MAX_COMBAT_ROUNDS) is what ended the fight.
    let winner_by_round_limit = rounds_completed == rounds_to_simulate
        && defender_hull_remaining > 0.0
        && attacker_hull_remaining > 0.0;
    let attacker_won = attacker_hull_remaining > 0.0 && defender_hull_remaining <= 0.0;
    restore_scratch!();

    SimulationResult {
        total_damage: round_f64(total_damage),
        total_isolytic_damage: round_f64(total_isolytic_damage),
        attacker_won,
        winner_by_round_limit,
        rounds_simulated: rounds_completed,
        attacker_hull_remaining: round_f64(attacker_hull_remaining),
        defender_hull_remaining: round_f64(defender_hull_remaining),
        defender_shield_remaining: round_f64(defender_shield_remaining),
        attacker_shield_remaining: round_f64(attacker_shield_remaining),
        events: trace.events(),
        conqueror_borg_beam_suppression,
    }
}

/// Batch-process M combat trials from a single precomputed setup with different seeds.
/// Returns M results in the order of the provided seeds.
pub fn simulate_combat_batch(setup: &PreCombatSetup, seeds: &[u64]) -> Vec<SimulationResult> {
    let mut scratch = CombatTrialScratch::for_setup(setup);
    seeds
        .iter()
        .map(|&seed| simulate_combat_from_setup_with_scratch(setup, seed, &mut scratch))
        .collect()
}

/// Borrowed per-round context shared by engine-internal helpers (burning, assimilation,
/// hull breach). Keeps the round-phase contract explicit: every per-round helper threads
/// the same `Rng`, `TraceCollector`, and `round_index` so seeds stay deterministic.
pub(crate) struct RoundPhaseCtx<'a> {
    pub trace: &'a mut TraceCollector,
    pub rng: &'a mut Rng,
    pub round_index: u32,
}

/// Defender-kill resolution: `Kill` effect activations, on-kill burning rolls, and on-kill hull
/// regen for the attacker. Returns the attacker's recomputed hull after regen. The kill context
/// pins `defender_hull_pct` to 0 and (deliberately, matching the original literal) uses a
/// shieldless-else of 0.0 for `defender_shield_pct` — unlike every other context in the loop.
///
/// Extracted verbatim from `simulate_combat_from_setup` (roadmap task 12); RNG draw order
/// unchanged.
#[allow(clippy::too_many_arguments)]
#[inline]
fn resolve_defender_kill(
    trace: &mut TraceCollector,
    rng: &mut Rng,
    aux_ctx: &mut CombatContext,
    round_index: u32,
    attacker: &Combatant,
    defender: &Combatant,
    combat_ctx: &CombatContext,
    kill_effects: &[ActiveAbilityEffect],
    assimilated_rounds_remaining: u32,
    defender_assimilated_rounds_remaining: u32,
    defender_shield_remaining: f64,
    attacker_shield_remaining: f64,
    total_attacker_hull_damage: &mut f64,
    defender_burning_rounds: &mut u32,
) -> f64 {
    set_ctx_dynamic(
        aux_ctx,
        round_index,
        CtxVitals {
            defender_hull_pct: 0.0,
            defender_shield_pct: if defender.shield_health > 0.0 {
                defender_shield_remaining / defender.shield_health
            } else {
                0.0
            },
            attacker_hull_pct: 1.0
                - (*total_attacker_hull_damage / attacker.hull_health.max(0.0)).min(1.0),
            attacker_shield_pct: if attacker.shield_health > 0.0 {
                attacker_shield_remaining / attacker.shield_health
            } else {
                1.0
            },
        },
        CtxStatusFlags {
            attacker_morale_active: combat_ctx.attacker_morale_active,
            defender_morale_active: combat_ctx.defender_morale_active,
            defender_burning_active: combat_ctx.defender_burning_active,
            defender_hull_breach_active: combat_ctx.defender_hull_breach_active,
            attacker_burning_active: combat_ctx.attacker_burning_active,
            attacker_hull_breach_active: combat_ctx.attacker_hull_breach_active,
            defender_assimilated_active: defender_assimilated_rounds_remaining > 0,
        },
    );
    let kill_filtered = filter_effects_mask(kill_effects, aux_ctx);
    let kill_assimilated = assimilated_rounds_remaining > 0;
    record_ability_activations(
        trace,
        round_index,
        "kill",
        attacker,
        kill_filtered.iter(),
        kill_assimilated,
    );
    roll_burning_triggers(
        &mut RoundPhaseCtx {
            trace: &mut *trace,
            rng: &mut *rng,
            round_index,
        },
        kill_filtered.iter(),
        kill_assimilated,
        "kill",
        &attacker.id,
        None,
        defender_burning_rounds,
    );
    let on_kill_regen = sum_on_kill_hull_regen(kill_filtered.iter(), kill_assimilated);
    *total_attacker_hull_damage =
        (*total_attacker_hull_damage - on_kill_regen * attacker.hull_health.max(0.0)).max(0.0);
    (attacker.hull_health - *total_attacker_hull_damage).max(0.0)
}

/// Combat-end phase: CombatEnd effect activations, attacker regen, and final defender damage
/// (deathrattle-style), with the summary trace event. No RNG draws. Result assembly stays in
/// the orchestrator.
///
/// Extracted verbatim from `simulate_combat_from_setup` (roadmap task 12); float evaluation
/// order unchanged. The combat-end context zeroes every status flag, matching the original
/// literal.
#[allow(clippy::too_many_arguments)]
#[inline]
fn apply_combat_end_phase(
    trace: &mut TraceCollector,
    aux_ctx: &mut CombatContext,
    rounds_completed: u32,
    attacker: &Combatant,
    defender: &Combatant,
    combat_end_effects: &[ActiveAbilityEffect],
    attacker_shield_remaining: &mut f64,
    total_attacker_hull_damage: &mut f64,
    defender_shield_remaining: &mut f64,
    total_shield_damage: &mut f64,
    total_hull_damage: &mut f64,
    shield_routing_active: bool,
) {
    let (ce_shield_heal, ce_hull_heal, ce_defender_damage) = if combat_end_effects.is_empty() {
        (0.0, 0.0, 0.0)
    } else {
        set_ctx_dynamic(
            aux_ctx,
            rounds_completed,
            CtxVitals {
                defender_hull_pct: 1.0
                    - (*total_hull_damage / defender.hull_health.max(0.0)).min(1.0),
                defender_shield_pct: if defender.shield_health > 0.0 {
                    *defender_shield_remaining / defender.shield_health
                } else {
                    1.0
                },
                attacker_hull_pct: 1.0
                    - (*total_attacker_hull_damage / attacker.hull_health.max(0.0)).min(1.0),
                attacker_shield_pct: if attacker.shield_health > 0.0 {
                    *attacker_shield_remaining / attacker.shield_health
                } else {
                    1.0
                },
            },
            CtxStatusFlags {
                attacker_morale_active: false,
                defender_morale_active: false,
                defender_burning_active: false,
                defender_hull_breach_active: false,
                attacker_burning_active: false,
                attacker_hull_breach_active: false,
                defender_assimilated_active: false,
            },
        );
        let combat_end_filtered = filter_effects_mask(combat_end_effects, aux_ctx);
        record_ability_activations(
            trace,
            rounds_completed,
            "combat_end",
            attacker,
            combat_end_filtered.iter(),
            false,
        );

        // Apply CombatEnd timing window effects: hull/shield damage, healing, and regen from
        // attacker crew abilities that trigger at combat end (e.g. final-blow damage, deathrattle,
        // combat-summary bonuses). Mirrors the RoundEnd pattern: build an EffectAccumulator,
        // add CombatEnd-tagged effects, then apply regen and damage to the appropriate sides.
        let mut combat_end_acc = EffectAccumulator::default();
        combat_end_acc.add_effects(
            TimingWindow::CombatEnd,
            combat_end_filtered.iter(),
            attacker.attack,
            false,
            rounds_completed,
        );

        // Regen from attacker crew CombatEnd effects (applies to attacker's ship).
        let ce_shield_regen = combat_end_acc.composed_shield_regen();
        let ce_hull_regen = combat_end_acc.composed_hull_regen();
        let ce_shield_regen_frac = combat_end_acc.composed_shield_regen_max_fraction();
        let ce_hull_regen_frac = combat_end_acc.composed_hull_regen_max_fraction();
        let ce_shield_heal =
            ce_shield_regen + ce_shield_regen_frac * attacker.shield_health.max(0.0);
        let ce_hull_heal = ce_hull_regen + ce_hull_regen_frac * attacker.hull_health.max(0.0);
        *attacker_shield_remaining =
            (*attacker_shield_remaining + ce_shield_heal).min(attacker.shield_health.max(0.0));
        *total_attacker_hull_damage = (*total_attacker_hull_damage - ce_hull_heal).max(0.0);

        // Apply CombatEnd damage from attacker crew effects to the defender.
        let ce_defender_damage = combat_end_acc.compose_round_end_damage(0.0);
        if ce_defender_damage > 0.0 {
            // Breen shield-damage routing directs this non-weapon damage into the shield pool too.
            let ce_shield_mitigation = if shield_routing_active {
                1.0
            } else {
                defender.shield_mitigation
            };
            let (dmg_to_shield, dmg_to_hull) = apply_shield_hull_split(
                ce_defender_damage,
                ce_shield_mitigation,
                *defender_shield_remaining,
            );
            *defender_shield_remaining = (*defender_shield_remaining - dmg_to_shield).max(0.0);
            *total_shield_damage += dmg_to_shield;
            *total_hull_damage += dmg_to_hull;
        }
        (ce_shield_heal, ce_hull_heal, ce_defender_damage)
    };

    trace.record_if(|| CombatEvent {
        event_type: "combat_end_effects".to_string(),
        round_index: rounds_completed,
        phase: "combat_end".to_string(),
        source: EventSource {
            player_bonus_source: Some("combat_end".to_string()),
            ..EventSource::default()
        },
        weapon_index: None,
        values: Map::from_iter([
            (
                "attacker_shield_heal".to_string(),
                Value::from(round_f64(ce_shield_heal)),
            ),
            (
                "attacker_hull_heal".to_string(),
                Value::from(round_f64(ce_hull_heal)),
            ),
            (
                "defender_damage".to_string(),
                Value::from(round_f64(ce_defender_damage)),
            ),
        ]),
    });
}

/// Round-end phase, everything before the status-counter decrements (which stay in the
/// orchestrator): attacker RoundEnd accumulator add + activations, the after-weapons context,
/// round-end burning rolls, apex-scaled bonus/burning hull damage, attacker round-end regen, and
/// defender round-end regen. Returns `(bonus_damage, burning_damage, attacker_burning_damage)`
/// for the end-of-round trace event.
///
/// Extracted verbatim from `simulate_combat_from_setup` (roadmap task 12); RNG draw order and
/// float evaluation order unchanged.
#[allow(clippy::too_many_arguments)]
#[inline]
fn apply_round_end_phase(
    trace: &mut TraceCollector,
    rng: &mut Rng,
    aux_ctx: &mut CombatContext,
    defender_aux_ctx: &mut CombatContext,
    defender_is_player_ship: bool,
    round_index: u32,
    attacker: &Combatant,
    defender: &Combatant,
    defender_crew: &CrewConfiguration,
    combat_ctx: &CombatContext,
    round_end_effects: &[ActiveAbilityEffect],
    defender_round_end_effects: &[ActiveAbilityEffect],
    attacker_fight_start_hull: f64,
    round_end_assimilated_early: bool,
    phase_effects_round: &mut EffectAccumulator,
    defender_burning_rounds: &mut u32,
    defender_kemocite_stacks: &mut u32,
    attacker_burning_rounds: u32,
    attacker_assimilated_rounds_remaining: u32,
    defender_assimilated_rounds_remaining: u32,
    total_hull_damage: &mut f64,
    total_attacker_hull_damage: &mut f64,
    defender_effective_max_hull: f64,
    attacker_effective_max_hull: f64,
    attacker_hull_gross_damage_this_round: &mut f64,
    attacker_shield_remaining: &mut f64,
    defender_shield_remaining: &mut f64,
    total_shield_damage: &mut f64,
    shield_routing_active: bool,
    round_end_has_burning: bool,
    defender_has_kemocite: bool,
    defender_has_lethal_end_of_round: bool,
    attacker_suppresses_borg_cutting_beam: bool,
) -> (f64, f64, f64) {
    let need_ctx_after_weapons = !round_end_effects.is_empty()
        || round_end_has_burning
        || defender_has_lethal_end_of_round
        || !defender_round_end_effects.is_empty();
    if need_ctx_after_weapons {
        set_ctx_dynamic(
            aux_ctx,
            round_index,
            CtxVitals {
                defender_hull_pct: 1.0
                    - (*total_hull_damage / defender.hull_health.max(0.0)).min(1.0),
                defender_shield_pct: if defender.shield_health > 0.0 {
                    *defender_shield_remaining / defender.shield_health
                } else {
                    1.0
                },
                attacker_hull_pct: 1.0
                    - (*total_attacker_hull_damage / attacker.hull_health.max(0.0)).min(1.0),
                attacker_shield_pct: if attacker.shield_health > 0.0 {
                    *attacker_shield_remaining / attacker.shield_health
                } else {
                    1.0
                },
            },
            CtxStatusFlags {
                attacker_morale_active: combat_ctx.attacker_morale_active,
                defender_morale_active: combat_ctx.defender_morale_active,
                defender_burning_active: combat_ctx.defender_burning_active,
                defender_hull_breach_active: combat_ctx.defender_hull_breach_active,
                attacker_burning_active: combat_ctx.attacker_burning_active,
                attacker_hull_breach_active: combat_ctx.attacker_hull_breach_active,
                defender_assimilated_active: defender_assimilated_rounds_remaining > 0,
            },
        );
        aux_ctx.attacker_hull_pct_of_fight_start = if attacker_fight_start_hull > 0.0 {
            let hull_now = (attacker.hull_health - *total_attacker_hull_damage).max(0.0);
            Some(hull_now / attacker_fight_start_hull)
        } else {
            None
        };
    }

    if !round_end_effects.is_empty() {
        let round_end_filtered = filter_effects_mask(round_end_effects, aux_ctx);
        if !round_end_filtered.is_empty() {
            phase_effects_round.add_effects(
                TimingWindow::RoundEnd,
                round_end_filtered.iter(),
                attacker.attack,
                round_end_assimilated_early,
                round_index,
            );

            record_ability_activations(
                trace,
                round_index,
                "round_end",
                attacker,
                round_end_filtered.iter(),
                round_end_assimilated_early,
            );
        }
    }

    // RoundEnd burning: roll after outbound/counter damage so conditions use end-of-round hull/shield;
    // procs apply before the burn tick for this same round.
    if round_end_has_burning {
        let round_end_burn_filtered = filter_effects_mask(round_end_effects, aux_ctx);
        roll_burning_triggers(
            &mut RoundPhaseCtx {
                trace: &mut *trace,
                rng: &mut *rng,
                round_index,
            },
            round_end_burn_filtered.iter(),
            round_end_assimilated_early,
            "round_end",
            &attacker.id,
            None,
            defender_burning_rounds,
        );
    }

    if defender_has_kemocite {
        hostile_kemocite_try_add_stack(
            defender_crew,
            *defender_burning_rounds > 0,
            defender_kemocite_stacks,
        );
    }

    let round_end_apex_shred =
        (attacker.apex_shred + phase_effects_round.composed_apex_shred_bonus()).max(0.0);
    // Same convention as the per-shot outbound site: the attacker's own barrier seats
    // do not shield the defender from the attacker's round-end/burning damage.
    let round_end_apex_barrier = defender.apex_barrier.max(0.0);
    let round_end_apex_factor =
        10000.0 / (10000.0 + round_end_apex_barrier / (1.0 + round_end_apex_shred).max(EPSILON));
    let bonus_damage = phase_effects_round.compose_round_end_damage(attacker.end_of_round_damage);
    // Burning: binary per-round tick — 1% of effective max hull while state active
    // (Δ HHP_burn = 0.01 × HHP_max_eff; shrinks linearly when Tal/Severus reduces max hull).
    let burning_damage = if *defender_burning_rounds > 0 {
        defender_effective_max_hull.max(0.0) * BURNING_HULL_DAMAGE_PER_ROUND
    } else {
        0.0
    };
    let attacker_burning_damage = if attacker_burning_rounds > 0 {
        attacker_effective_max_hull.max(0.0) * BURNING_HULL_DAMAGE_PER_ROUND
    } else {
        0.0
    };
    // Round-end and burning apply to hull only (shields do not absorb these) — except under
    // Breen shield-damage routing, where ALL incoming damage is directed into the shield pool
    // (overflow past remaining SHP spills to hull; the designed-counter bypass is a weapon-fire
    // mechanic and does not apply to these non-weapon terms).
    // Live Borg Type 03.2 Solo Armada logs (Apex Barrier 27,273-30,000) confirm Burning removes
    // exact 1.000% of effective max hull per round with zero Apex Barrier reduction.
    let round_end_defender_damage = bonus_damage * round_end_apex_factor + burning_damage;
    if shield_routing_active {
        let (re_to_shield, re_to_hull) =
            apply_shield_hull_split(round_end_defender_damage, 1.0, *defender_shield_remaining);
        *defender_shield_remaining = (*defender_shield_remaining - re_to_shield).max(0.0);
        *total_shield_damage += re_to_shield;
        *total_hull_damage += re_to_hull;
    } else {
        *total_hull_damage += round_end_defender_damage;
    }
    *total_attacker_hull_damage += defender.end_of_round_damage;
    *attacker_hull_gross_damage_this_round += defender.end_of_round_damage;
    // Same "is the defender dead?" value the round loop checks once this phase returns, so a
    // hostile destroyed this round cannot fire its scheduled lethal beam on the way down.
    if defender_has_lethal_end_of_round {
        let defender_hull_after_round_end = (defender.hull_health - *total_hull_damage).max(0.0);
        let lethal_damage = hostile_lethal_end_of_round_hull_damage_with_suppression(
            defender_crew,
            aux_ctx,
            round_index,
            attacker.hull_health.max(0.0),
            *total_attacker_hull_damage,
            defender_hull_after_round_end,
            attacker_suppresses_borg_cutting_beam,
        );
        if lethal_damage > 0.0 {
            // Guard against IEEE-754 1-ULP rounding in `D + (H - D) < H` for large hulls,
            // which otherwise leaves `attacker_hull_now > 0.0`, lets round-end hull regen fire,
            // and allows the ship to survive past an unconditional lethal round (e.g. Round 8).
            *total_attacker_hull_damage =
                (*total_attacker_hull_damage + lethal_damage).max(attacker.hull_health.max(0.0));
            *attacker_hull_gross_damage_this_round += lethal_damage;
        }
    }
    // The attacker's own burning tick is self-inflicted DOT: the DEFENDER's apex barrier /
    // the attacker's apex shred (round_end_apex_factor, outbound direction) must not scale it —
    // same as the other player-inbound round-end terms above (end_of_round_damage, lethal).
    *total_attacker_hull_damage += attacker_burning_damage;
    *attacker_hull_gross_damage_this_round += attacker_burning_damage;

    // Regen: shield and hull restoration at round end from attacker's crew (officer/data regen effects apply to the ship with the crew).
    let shield_regen = phase_effects_round.composed_shield_regen();
    let hull_regen = phase_effects_round.composed_hull_regen();
    let shield_regen_frac = phase_effects_round.composed_shield_regen_max_fraction();
    let hull_regen_frac = phase_effects_round.composed_hull_regen_max_fraction();
    if shield_regen != 0.0
        || hull_regen != 0.0
        || shield_regen_frac != 0.0
        || hull_regen_frac != 0.0
    {
        let shield_heal = shield_regen + shield_regen_frac * attacker.shield_health.max(0.0);
        let hull_heal = hull_regen + hull_regen_frac * attacker.hull_health.max(0.0);
        *attacker_shield_remaining =
            (*attacker_shield_remaining + shield_heal).min(attacker.shield_health.max(0.0));
        // Hull regen only applies while the attacker is still alive after round-end hull damage
        // (lethal beam, burning, defender end_of_round_damage, etc.). At HHP ≤ 0 the fight ends;
        // regen must not reduce cumulative damage in the same phase.
        if *total_attacker_hull_damage < attacker.hull_health.max(0.0) {
            *total_attacker_hull_damage = (*total_attacker_hull_damage - hull_heal).max(0.0);
        }
    }

    if !defender_round_end_effects.is_empty() {
        if defender_is_player_ship {
            set_ctx_dynamic(
                defender_aux_ctx,
                round_index,
                CtxVitals {
                    defender_hull_pct: aux_ctx.attacker_hull_pct,
                    defender_shield_pct: aux_ctx.attacker_shield_pct,
                    attacker_hull_pct: aux_ctx.defender_hull_pct,
                    attacker_shield_pct: aux_ctx.defender_shield_pct,
                },
                CtxStatusFlags {
                    attacker_morale_active: aux_ctx.defender_morale_active,
                    defender_morale_active: aux_ctx.attacker_morale_active,
                    defender_burning_active: aux_ctx.attacker_burning_active,
                    defender_hull_breach_active: aux_ctx.attacker_hull_breach_active,
                    attacker_burning_active: aux_ctx.defender_burning_active,
                    attacker_hull_breach_active: aux_ctx.defender_hull_breach_active,
                    defender_assimilated_active: attacker_assimilated_rounds_remaining > 0,
                },
            );
        } else {
            copy_ctx_dynamic(defender_aux_ctx, aux_ctx);
        }
        let defender_round_end_filtered =
            filter_effects_mask(defender_round_end_effects, defender_aux_ctx);
        let defender_re_assimilated = defender_assimilated_rounds_remaining > 0;
        record_ability_activations(
            trace,
            round_index,
            "round_end",
            defender,
            defender_round_end_filtered.iter(),
            defender_re_assimilated,
        );
        let mut defender_round_end_acc = EffectAccumulator::default();
        defender_round_end_acc.add_effects(
            TimingWindow::RoundEnd,
            defender_round_end_filtered.iter(),
            defender.attack,
            defender_re_assimilated,
            round_index,
        );
        let def_re_shield = defender_round_end_acc.composed_shield_regen();
        let def_re_hull = defender_round_end_acc.composed_hull_regen();
        let def_re_shield_frac = defender_round_end_acc.composed_shield_regen_max_fraction();
        let def_re_hull_frac = defender_round_end_acc.composed_hull_regen_max_fraction();
        let def_re_shield_heal =
            def_re_shield + def_re_shield_frac * defender.shield_health.max(0.0);
        let def_re_hull_heal = def_re_hull + def_re_hull_frac * defender.hull_health.max(0.0);
        *defender_shield_remaining =
            (*defender_shield_remaining + def_re_shield_heal).min(defender.shield_health.max(0.0));
        // A defender destroyed by the weapon volley or round-end damage cannot repair itself back
        // into the fight. The attacker-side round-end path uses the same alive-before-heal rule.
        if *total_hull_damage < defender.hull_health.max(0.0) {
            *total_hull_damage = (*total_hull_damage - def_re_hull_heal).max(0.0);
        }
    }

    (bonus_damage, burning_damage, attacker_burning_damage)
}

/// Defender-shield-break processing, run once when the defender's shields first hit zero within a
/// weapon sub-round: attacker `ShieldBreak` effects (accumulator add, burning rolls, fire-delay
/// rolls) followed by defender `ShieldBreak` regen, with non-regen defender effects pushed onto
/// the carry list consumed by counter-fire in later weapons this round.
///
/// Extracted verbatim from `simulate_combat_from_setup` (roadmap task 12); RNG draw order
/// unchanged.
#[allow(clippy::too_many_arguments)]
#[inline]
fn process_defender_shield_break(
    trace: &mut TraceCollector,
    rng: &mut Rng,
    round_index: u32,
    attacker: &Combatant,
    defender: &Combatant,
    combat_ctx: &CombatContext,
    defender_ctx: &CombatContext,
    shield_break_effects: &[ActiveAbilityEffect],
    defender_shield_break_effects: &[ActiveAbilityEffect],
    attack_phase_assimilated: bool,
    weapon_base: f64,
    phase_effects_round: &mut EffectAccumulator,
    defender_burning_rounds: &mut u32,
    defender_weapon_fire_delayed_rounds: &mut u32,
    defender_shield_remaining: &mut f64,
    total_hull_damage: &mut f64,
    defender_shield_break_carry: &mut Vec<usize>,
) {
    if !shield_break_effects.is_empty() {
        let shield_break_filtered = filter_effects_mask(shield_break_effects, combat_ctx);
        record_ability_activations(
            trace,
            round_index,
            "shield_break",
            attacker,
            shield_break_filtered.iter(),
            attack_phase_assimilated,
        );
        phase_effects_round.add_effects(
            TimingWindow::ShieldBreak,
            shield_break_filtered.iter(),
            weapon_base,
            attack_phase_assimilated,
            round_index,
        );
        roll_burning_triggers(
            &mut RoundPhaseCtx {
                trace: &mut *trace,
                rng: &mut *rng,
                round_index,
            },
            shield_break_filtered.iter(),
            attack_phase_assimilated,
            "shield_break",
            &attacker.id,
            None,
            defender_burning_rounds,
        );

        for effect in shield_break_filtered.iter() {
            if let AbilityEffect::DefenderFireDelay {
                chance,
                delay_rounds,
                requires_critical,
            } = scale_effect(effect.effect, attack_phase_assimilated)
            {
                apply_defender_fire_delay(
                    trace,
                    rng,
                    round_index,
                    "shield_break",
                    &attacker.id,
                    &effect.ability_name,
                    chance,
                    delay_rounds,
                    requires_critical,
                    false,
                    defender_weapon_fire_delayed_rounds,
                );
            }
        }
    }

    if !defender_shield_break_effects.is_empty() {
        let def_sb_filtered = filter_effects_mask(defender_shield_break_effects, defender_ctx);
        record_ability_activations(
            trace,
            round_index,
            "shield_break",
            defender,
            def_sb_filtered.iter(),
            false,
        );
        for (idx, e) in def_sb_filtered.iter_indexed() {
            match scale_effect(e.effect, false) {
                AbilityEffect::ShieldRegen(v) => {
                    *defender_shield_remaining =
                        (*defender_shield_remaining + v).min(defender.shield_health.max(0.0));
                }
                AbilityEffect::ShieldRegenMaxFraction(f) => {
                    let heal = f * defender.shield_health.max(0.0);
                    *defender_shield_remaining =
                        (*defender_shield_remaining + heal).min(defender.shield_health.max(0.0));
                }
                AbilityEffect::ChanceShieldRegenMaxFraction { chance, fraction } => {
                    let c = chance.clamp(0.0, 1.0);
                    let triggered = if c >= 1.0 {
                        true
                    } else if c <= 0.0 {
                        false
                    } else {
                        ((rng.next_u64() as f64) / (u64::MAX as f64)) < c
                    };
                    if triggered {
                        let heal = fraction * defender.shield_health.max(0.0);
                        *defender_shield_remaining = (*defender_shield_remaining + heal)
                            .min(defender.shield_health.max(0.0));
                    }
                }
                AbilityEffect::HullRegen(v) => {
                    if *total_hull_damage < defender.hull_health.max(0.0) {
                        *total_hull_damage = (*total_hull_damage - v).max(0.0);
                    }
                }
                AbilityEffect::HullRegenMaxFraction(f) => {
                    if *total_hull_damage < defender.hull_health.max(0.0) {
                        let heal = f * defender.hull_health.max(0.0);
                        *total_hull_damage = (*total_hull_damage - heal).max(0.0);
                    }
                }
                _ => defender_shield_break_carry.push(idx),
            }
        }
    }
}

/// Defender crew ShotsBonus for counter-fire: process the defender's RoundStart effects with the
/// same combat context the attacker's rolls used.
///
/// Extracted verbatim from `simulate_combat_from_setup` (roadmap task 12); RNG draw order
/// unchanged.
#[allow(clippy::too_many_arguments)]
fn roll_defender_round_start_shots_bonus(
    trace: &mut TraceCollector,
    rng: &mut Rng,
    round_index: u32,
    defender_id: &str,
    defender_round_start_effects: &[ActiveAbilityEffect],
    combat_ctx: &CombatContext,
    defender_assimilated_rounds_remaining: u32,
    defender_shots_bonus_entries: &mut Vec<ShotsBonusEntry>,
) {
    let defender_rstart_filtered = filter_effects_mask(defender_round_start_effects, combat_ctx);
    let defender_rstart_assimilated = defender_assimilated_rounds_remaining > 0;
    for effect in defender_rstart_filtered.iter() {
        let effective_effect = scale_effect(effect.effect, defender_rstart_assimilated);
        if let AbilityEffect::ShotsBonus {
            chance,
            bonus_pct,
            duration_rounds,
        } = effective_effect
        {
            let shots_roll = (rng.next_u64() as f64) / (u64::MAX as f64);
            let triggered = shots_roll < chance.clamp(0.0, 1.0);
            if triggered {
                let duration = duration_rounds.max(1);
                defender_shots_bonus_entries.push(ShotsBonusEntry {
                    bonus: bonus_pct,
                    // Active for `duration` rounds counting the earn round (ring convention).
                    expires_round: round_index + duration - 1,
                    scope: effect.weapon_scope,
                    flat: false,
                });
            }
            trace.record_if(|| CombatEvent {
                event_type: "defender_shots_bonus_trigger".to_string(),
                round_index,
                phase: "round_start".to_string(),
                source: EventSource {
                    hostile_ability_id: Some(effect.ability_name.clone()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: Map::from_iter([
                    ("roll".to_string(), Value::from(round_f64(shots_roll))),
                    ("triggered".to_string(), Value::Bool(triggered)),
                    ("chance".to_string(), Value::from(round_f64(chance))),
                    ("bonus_pct".to_string(), Value::from(round_f64(bonus_pct))),
                    ("duration_rounds".to_string(), Value::from(duration_rounds)),
                    (
                        "weapon_scope".to_string(),
                        Value::from(effect.weapon_scope.as_str()),
                    ),
                ]),
            });
        }
        roll_timed_flat_shots(
            trace,
            rng,
            round_index,
            "round_start",
            defender_id,
            effect,
            defender_rstart_assimilated,
            defender_shots_bonus_entries,
        );
    }
}

/// Rolls one [`AbilityEffect::TimedFlatShotsBonus`] row when its trigger fires; other effects are
/// ignored. A guaranteed grant draws no RNG. `round_index` is `0` at combat begin, whose grants
/// start in round 1.
#[allow(clippy::too_many_arguments)]
fn roll_timed_flat_shots(
    trace: &mut TraceCollector,
    rng: &mut Rng,
    round_index: u32,
    phase: &str,
    owner_id: &str,
    effect: &ActiveAbilityEffect,
    assimilated: bool,
    entries: &mut Vec<ShotsBonusEntry>,
) {
    let AbilityEffect::TimedFlatShotsBonus {
        chance,
        shots,
        duration_rounds,
    } = scale_effect(effect.effect, assimilated)
    else {
        return;
    };
    let roll = (chance < 1.0).then(|| (rng.next_u64() as f64) / (u64::MAX as f64));
    let triggered = roll.is_none_or(|roll| roll < chance.max(0.0));
    if triggered {
        entries.push(ShotsBonusEntry {
            bonus: shots,
            // Active for `duration_rounds` rounds counting the grant round.
            expires_round: round_index
                .max(1)
                .saturating_add(duration_rounds.max(1) - 1),
            scope: effect.weapon_scope,
            flat: true,
        });
    }
    trace.record_if(|| CombatEvent {
        event_type: "flat_shots_trigger".to_string(),
        round_index,
        phase: phase.to_string(),
        source: EventSource {
            officer_id: Some(owner_id.to_string()),
            ship_ability_id: Some(effect.ability_name.clone()),
            ..EventSource::default()
        },
        weapon_index: None,
        values: Map::from_iter([
            ("roll".to_string(), Value::from(roll.map(round_f64))),
            ("triggered".to_string(), Value::Bool(triggered)),
            ("chance".to_string(), Value::from(round_f64(chance))),
            ("shots".to_string(), Value::from(round_f64(shots))),
            ("duration_rounds".to_string(), Value::from(duration_rounds)),
        ]),
    });
}

/// Morale activation roll, after every other round-start RNG consumer. Combines every eligible
/// morale source into one roll (chance = 1 − ∏(1 − cᵢ), treating sources as independent) so
/// the RNG draw count stays at most one per round regardless of how many morale officers are
/// crewed. Eligible sources: round-start `bench` rows, combat-begin rows (`passive`-trigger
/// morale officers), and — only while the attacker's shields are depleted — one-round
/// self-shield-break rows. A [`AbilityEffect::TimedMorale`] self-shield-break row (Arkady) rolls
/// once when the shields break instead; see [`grant_own_shield_break_effect`].
///
/// Returns the number of rounds the roll grants counting this one; `0` when it fails. The same
/// draw picks the duration, so a longer source wins exactly as often as its own chance says.
#[allow(clippy::too_many_arguments)]
fn roll_morale_activation(
    trace: &mut TraceCollector,
    rng: &mut Rng,
    round_index: u32,
    bench: &ActiveMask<'_>,
    combat_begin: &[ActiveAbilityEffect],
    self_shield_break: &[ActiveAbilityEffect],
    ctx: &CombatContext,
    round_start_assimilated: bool,
) -> u32 {
    // (source name, chance, rounds)
    let sources = || {
        let always = bench.iter().chain(combat_begin.iter());
        let while_depleted = self_shield_break.iter().filter(|e| {
            matches!(e.effect, AbilityEffect::Morale(_))
                && e.condition.as_ref().is_none_or(|c| c.evaluate(ctx))
        });
        always.chain(while_depleted).filter_map(|effect| {
            let (chance, rounds) = match scale_effect(effect.effect, round_start_assimilated) {
                AbilityEffect::Morale(chance) => (chance, 1),
                AbilityEffect::TimedMorale {
                    chance,
                    duration_rounds,
                } => (chance, duration_rounds.max(1)),
                _ => return None,
            };
            Some((effect.ability_name.as_str(), chance.clamp(0.0, 1.0), rounds))
        })
    };
    let chance_lasting = |min_rounds: u32| {
        1.0 - sources()
            .filter(|&(_, _, rounds)| rounds >= min_rounds)
            .fold(1.0_f64, |miss, (_, chance, _)| miss * (1.0 - chance))
    };

    let Some((morale_source, _, _)) = sources().next() else {
        return 0;
    };
    let longest = sources().map(|(_, _, rounds)| rounds).max().unwrap_or(1);
    let morale_chance = chance_lasting(1);
    let morale_roll = (rng.next_u64() as f64) / (u64::MAX as f64);
    let triggered = morale_roll < morale_chance;
    let mut granted_rounds = if triggered { longest } else { 0 };
    while granted_rounds > 1 && morale_roll >= chance_lasting(granted_rounds) {
        granted_rounds = sources()
            .map(|(_, _, rounds)| rounds)
            .filter(|&rounds| rounds < granted_rounds)
            .max()
            .unwrap_or(1);
    }
    trace.record_if(|| {
        let mut values = Map::from_iter([
            ("triggered".to_string(), Value::Bool(triggered)),
            ("roll".to_string(), Value::from(round_f64(morale_roll))),
            ("chance".to_string(), Value::from(round_f64(morale_chance))),
            (
                "applied_to".to_string(),
                Value::String("all_piercing".to_string()),
            ),
            (
                "multiplier".to_string(),
                Value::from(1.0 + MORALE_PIERCING_BONUS),
            ),
        ]);
        if longest > 1 {
            values.insert("duration_rounds".to_string(), Value::from(granted_rounds));
        }
        CombatEvent {
            event_type: "morale_activation".to_string(),
            round_index,
            phase: "round_start".to_string(),
            source: EventSource {
                ship_ability_id: Some(morale_source.to_string()),
                ..EventSource::default()
            },
            weapon_index: None,
            values,
        }
    });
    granted_rounds
}

/// Applies one own-shield-break row that outlives the break itself: bonuses that stay for the rest
/// of the fight (Kerla dodge, Harry Mudd weapon damage), timed morale (Arkady) and enemy fire delay
/// (Uhura). Regeneration, burning and same-round rows are handled by the caller. Like every other
/// damage-taken grant, these are read from the next weapon sub-round on.
#[allow(clippy::too_many_arguments)]
fn grant_own_shield_break_effect(
    st: &mut CombatRunState,
    trace: &mut TraceCollector,
    rng: &mut Rng,
    round_index: u32,
    attacker_id: &str,
    row: usize,
    effect: &ActiveAbilityEffect,
    assimilated: bool,
) {
    match scale_active_effect(effect, assimilated) {
        AbilityEffect::DefenderFireDelay {
            chance,
            delay_rounds,
            requires_critical,
        } => {
            apply_defender_fire_delay(
                trace,
                rng,
                round_index,
                "self_shield_break",
                attacker_id,
                &effect.ability_name,
                chance,
                delay_rounds,
                requires_critical,
                false,
                &mut st.defender_reload_delay_this_round,
            );
        }
        AbilityEffect::TimedMorale {
            chance,
            duration_rounds,
        } => {
            let chance = chance.clamp(0.0, 1.0);
            let roll = (rng.next_u64() as f64) / (u64::MAX as f64);
            let triggered = roll < chance;
            if triggered {
                st.attacker_morale_rounds_remaining = st
                    .attacker_morale_rounds_remaining
                    .max(duration_rounds.max(1));
            }
            trace.record_if(|| CombatEvent {
                event_type: "morale_activation".to_string(),
                round_index,
                phase: "self_shield_break".to_string(),
                source: EventSource {
                    ship_ability_id: Some(effect.ability_name.clone()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: Map::from_iter([
                    ("triggered".to_string(), Value::Bool(triggered)),
                    ("roll".to_string(), Value::from(round_f64(roll))),
                    ("chance".to_string(), Value::from(round_f64(chance))),
                    (
                        "duration_rounds".to_string(),
                        Value::from(if triggered { duration_rounds } else { 0 }),
                    ),
                ]),
            });
        }
        AbilityEffect::BaseWeaponDamageBonus(v) => push_shield_break_grant(
            &mut st.attacker_reactive_stacks,
            &mut st.own_shield_break_grants,
            row,
            ReactiveDamageTakenKind::BaseWeaponDamageBonus(v),
        ),
        AbilityEffect::BaseDodgeBonus(v) => push_shield_break_grant(
            &mut st.attacker_reactive_stacks,
            &mut st.own_shield_break_grants,
            row,
            ReactiveDamageTakenKind::BaseDodgeBonus(v),
        ),
        _ => {}
    }
}

/// Adds a shield-break bonus for the rest of the fight, at most once per row. `granted` holds one
/// bit per row; a setup never carries anywhere near 32 shield-break rows, and rows past that share
/// the last bit rather than stacking.
fn push_shield_break_grant(
    stacks: &mut Vec<ReactiveDamageTakenStack>,
    granted: &mut u32,
    row: usize,
    kind: ReactiveDamageTakenKind,
) {
    let bit = 1_u32 << row.min(31);
    if *granted & bit != 0 {
        return;
    }
    *granted |= bit;
    stacks.push(ReactiveDamageTakenStack {
        expires_round: u32::MAX,
        kind,
        weapon_scope: WeaponTypeScope::All,
    });
}

/// Attacker round-start regen: CombatBegin + RoundStart shield/hull regen applied before weapon
/// sub-rounds (then cleared from the accumulator so round-end regen doesn't double-apply), plus
/// the previous-round hull/shield heal fractions (PIC Hugh style). No RNG draws.
///
/// Extracted verbatim from `simulate_combat_from_setup` (roadmap task 12); float evaluation
/// order unchanged.
#[allow(clippy::too_many_arguments)]
#[inline]
fn apply_attacker_round_start_regen(
    attacker: &Combatant,
    round_index: u32,
    round_start_filtered: &ActiveMask<'_>,
    round_start_assimilated: bool,
    phase_effects: &mut EffectAccumulator,
    attacker_shield_remaining: &mut f64,
    total_attacker_hull_damage: &mut f64,
    attacker_hull_gross_damage_last_round: f64,
    attacker_shield_gross_damage_last_round: f64,
) {
    // Shield/hull regen from [`TimingWindow::CombatBegin`] + [`TimingWindow::RoundStart`]: apply
    // at the **start** of this round (before weapon sub-rounds), then remove from the accumulator
    // so it is not applied again at round end with ReceiveDamage/RoundEnd regen.
    let att_rs_shield = phase_effects.composed_shield_regen();
    let att_rs_hull = phase_effects.composed_hull_regen();
    let att_rs_shield_frac = phase_effects.composed_shield_regen_max_fraction();
    let att_rs_hull_frac = phase_effects.composed_hull_regen_max_fraction();
    if att_rs_shield != 0.0
        || att_rs_hull != 0.0
        || att_rs_shield_frac != 0.0
        || att_rs_hull_frac != 0.0
    {
        let max_shield = attacker.shield_health.max(0.0);
        if att_rs_shield != 0.0 {
            *attacker_shield_remaining = (*attacker_shield_remaining + att_rs_shield)
                .min(max_shield.max(*attacker_shield_remaining));
        }
        if att_rs_shield_frac != 0.0 {
            // Live STFC Morale captures (5/5 U.S.S. Reliant logs) show RoundStart
            // ModShieldHpRepair (`NS Morale SHP`, +10% max SHP) overfills shields
            // above max_ship_shps (e.g. 31.16M -> 34.27M in R1, 32.33M -> 35.45M in R2).
            *attacker_shield_remaining =
                (*attacker_shield_remaining + att_rs_shield_frac * max_shield).max(0.0);
        }
        let hull_heal = att_rs_hull + att_rs_hull_frac * attacker.hull_health.max(0.0);
        if hull_heal != 0.0 {
            *total_attacker_hull_damage = (*total_attacker_hull_damage - hull_heal).max(0.0);
        }
    }
    phase_effects.clear_shield_hull_regen_stacks();

    // Reuse eligibility sampled after the round-start state rolls, before healing.
    // PIC Hugh: heal a fraction of hull damage taken in the **previous** combat round (round 1: none).
    if round_index >= 2 && !round_start_filtered.is_empty() {
        if attacker_hull_gross_damage_last_round > 0.0 {
            let prev_round_frac = EffectAccumulator::sum_hull_regen_prev_round_fraction(
                round_start_filtered.iter(),
                round_start_assimilated,
            )
            .min(1.0);
            if prev_round_frac > 0.0 {
                let heal = prev_round_frac * attacker_hull_gross_damage_last_round;
                *total_attacker_hull_damage = (*total_attacker_hull_damage - heal).max(0.0);
            }
        }

        if attacker_shield_gross_damage_last_round > 0.0 {
            let shield_prev_frac = EffectAccumulator::sum_shield_regen_prev_round_fraction(
                round_start_filtered.iter(),
                round_start_assimilated,
            )
            .min(1.0);
            if shield_prev_frac > 0.0 {
                let heal_sh = shield_prev_frac * attacker_shield_gross_damage_last_round;
                *attacker_shield_remaining =
                    (*attacker_shield_remaining + heal_sh).min(attacker.shield_health.max(0.0));
            }
        }
    }
}

/// Attacker round-start proc rolls over the pre-filtered `bench` effects: assimilation,
/// hull breach (with the first-transition timing window), burning, shots bonus, defender
/// fire delay, and random defender state — one roll block per effect in list order.
///
/// Extracted verbatim from `simulate_combat_from_setup` (roadmap task 12); the RNG draw
/// order is load-bearing for same-seed determinism and must not change.
#[allow(clippy::too_many_arguments)]
#[inline]
fn roll_attacker_round_start_procs<'a, I>(
    trace: &mut TraceCollector,
    rng: &mut Rng,
    round_index: u32,
    attacker: &Combatant,
    bench: I,
    round_start_assimilated: bool,
    hull_breach_effects: &[ActiveAbilityEffect],
    combat_ctx: &CombatContext,
    aux_ctx: &mut CombatContext,
    phase_effects: &mut EffectAccumulator,
    defender_is_player_ship: bool,
    defender_burning_rounds: &mut u32,
    defender_hull_breach_rounds: &mut u32,
    defender_assimilated_rounds_remaining: &mut u32,
    defender_morale_rounds_remaining: &mut u32,
    shots_bonus_entries: &mut Vec<ShotsBonusEntry>,
    defender_weapon_fire_delayed_rounds: &mut u32,
) where
    I: IntoIterator<Item = &'a ActiveAbilityEffect>,
{
    for effect in bench {
        let effective_effect = scale_effect(effect.effect, round_start_assimilated);

        if let AbilityEffect::Assimilated {
            chance,
            duration_rounds,
        } = effective_effect
        {
            // Assimilate targets the opponent and only applies to player ships; against an NPC
            // hostile it is inert (no RNG draw, no state change).
            let assimilated_roll = if defender_is_player_ship {
                let roll = (rng.next_u64() as f64) / (u64::MAX as f64);
                if roll < chance.clamp(0.0, 1.0) {
                    *defender_assimilated_rounds_remaining =
                        (*defender_assimilated_rounds_remaining).max(duration_rounds.max(1));
                }
                Some(roll)
            } else {
                None
            };
            trace.record_if(|| {
                assimilated_trigger_event(
                    round_index,
                    "round_start",
                    &attacker.id,
                    &effect.ability_name,
                    assimilated_roll,
                    chance,
                    duration_rounds,
                    defender_is_player_ship,
                )
            });
        }

        if let AbilityEffect::HullBreach {
            chance,
            duration_rounds,
            requires_critical,
        } = effective_effect
        {
            if requires_critical {
                continue;
            }

            let hull_breach_roll = (rng.next_u64() as f64) / (u64::MAX as f64);
            let triggered = hull_breach_roll < chance.clamp(0.0, 1.0);
            let breach_before = *defender_hull_breach_rounds;
            if triggered {
                *defender_hull_breach_rounds =
                    (*defender_hull_breach_rounds).max(duration_rounds.max(1));
            }
            if breach_before == 0
                && *defender_hull_breach_rounds > 0
                && !hull_breach_effects.is_empty()
            {
                let weapon_base_rs = attacker.weapon_attack(0).unwrap_or(attacker.attack);
                copy_ctx_dynamic(aux_ctx, combat_ctx);
                apply_hull_breach_timing_window(
                    &mut RoundPhaseCtx {
                        trace: &mut *trace,
                        rng: &mut *rng,
                        round_index,
                    },
                    HullBreachSide::Defender,
                    attacker,
                    hull_breach_effects,
                    aux_ctx,
                    round_start_assimilated,
                    weapon_base_rs,
                    phase_effects,
                    defender_burning_rounds,
                );
            }
            trace.record_if(|| CombatEvent {
                event_type: "hull_breach_trigger".to_string(),
                round_index,
                phase: "round_start".to_string(),
                source: EventSource {
                    officer_id: Some(attacker.id.clone()),
                    ship_ability_id: Some(effect.ability_name.clone()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: Map::from_iter([
                    ("roll".to_string(), Value::from(round_f64(hull_breach_roll))),
                    ("triggered".to_string(), Value::Bool(triggered)),
                    ("chance".to_string(), Value::from(round_f64(chance))),
                    ("duration_rounds".to_string(), Value::from(duration_rounds)),
                ]),
            });
        }

        roll_burning_triggers(
            &mut RoundPhaseCtx {
                trace: &mut *trace,
                rng: &mut *rng,
                round_index,
            },
            std::slice::from_ref(effect),
            round_start_assimilated,
            "round_start",
            &attacker.id,
            None,
            defender_burning_rounds,
        );

        if let AbilityEffect::ShotsBonus {
            chance,
            bonus_pct,
            duration_rounds,
        } = effective_effect
        {
            let shots_roll = (rng.next_u64() as f64) / (u64::MAX as f64);
            let triggered = shots_roll < chance.clamp(0.0, 1.0);
            if triggered {
                let duration = duration_rounds.max(1);
                shots_bonus_entries.push(ShotsBonusEntry {
                    bonus: bonus_pct,
                    // Active for `duration` rounds counting the earn round (ring convention).
                    expires_round: round_index + duration - 1,
                    scope: effect.weapon_scope,
                    flat: false,
                });
            }
            trace.record_if(|| CombatEvent {
                event_type: "shots_bonus_trigger".to_string(),
                round_index,
                phase: "round_start".to_string(),
                source: EventSource {
                    officer_id: Some(attacker.id.clone()),
                    ship_ability_id: Some(effect.ability_name.clone()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: Map::from_iter([
                    ("roll".to_string(), Value::from(round_f64(shots_roll))),
                    ("triggered".to_string(), Value::Bool(triggered)),
                    ("chance".to_string(), Value::from(round_f64(chance))),
                    ("bonus_pct".to_string(), Value::from(round_f64(bonus_pct))),
                    ("duration_rounds".to_string(), Value::from(duration_rounds)),
                    (
                        "weapon_scope".to_string(),
                        Value::from(effect.weapon_scope.as_str()),
                    ),
                ]),
            });
        }

        roll_timed_flat_shots(
            trace,
            rng,
            round_index,
            "round_start",
            &attacker.id,
            effect,
            round_start_assimilated,
            shots_bonus_entries,
        );

        if let AbilityEffect::DefenderFireDelay {
            chance,
            delay_rounds,
            requires_critical,
        } = effective_effect
        {
            apply_defender_fire_delay(
                trace,
                rng,
                round_index,
                "round_start",
                &attacker.id,
                &effect.ability_name,
                chance,
                delay_rounds,
                requires_critical,
                false,
                defender_weapon_fire_delayed_rounds,
            );
        }

        if let AbilityEffect::RandomDefenderState {
            chance,
            duration_rounds,
            state_outcome_count,
            state_outcomes,
        } = effective_effect
        {
            let roll = (rng.next_u64() as f64) / (u64::MAX as f64);
            let triggered = roll < chance.clamp(0.0, 1.0);
            let mut state_applied = String::from("none");
            if triggered {
                let breach_before = *defender_hull_breach_rounds;
                let weights = crate::combat::abilities::random_defender_state_outcomes(
                    state_outcome_count,
                    &state_outcomes,
                );
                let state_id =
                    crate::combat::abilities::pick_weighted_state_id(weights, rng.next_u64());
                let label = crate::combat::abilities::apply_defender_random_state_id(
                    state_id,
                    duration_rounds,
                    defender_burning_rounds,
                    defender_hull_breach_rounds,
                    defender_assimilated_rounds_remaining,
                    defender_morale_rounds_remaining,
                );
                state_applied = label.to_string();
                if breach_before == 0
                    && *defender_hull_breach_rounds > 0
                    && label == "hull_breach"
                    && !hull_breach_effects.is_empty()
                {
                    let weapon_base_rs = attacker.weapon_attack(0).unwrap_or(attacker.attack);
                    copy_ctx_dynamic(aux_ctx, combat_ctx);
                    apply_hull_breach_timing_window(
                        &mut RoundPhaseCtx {
                            trace: &mut *trace,
                            rng: &mut *rng,
                            round_index,
                        },
                        HullBreachSide::Defender,
                        attacker,
                        hull_breach_effects,
                        aux_ctx,
                        round_start_assimilated,
                        weapon_base_rs,
                        phase_effects,
                        defender_burning_rounds,
                    );
                }
            }
            trace.record_if(|| CombatEvent {
                event_type: "random_defender_state_trigger".to_string(),
                round_index,
                phase: "round_start".to_string(),
                source: EventSource {
                    officer_id: Some(attacker.id.clone()),
                    ship_ability_id: Some(effect.ability_name.clone()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: Map::from_iter([
                    ("roll".to_string(), Value::from(round_f64(roll))),
                    ("triggered".to_string(), Value::Bool(triggered)),
                    ("chance".to_string(), Value::from(round_f64(chance))),
                    ("duration_rounds".to_string(), Value::from(duration_rounds)),
                    ("state".to_string(), Value::String(state_applied)),
                ]),
            });
        }
    }
}

/// Parameters for [`fire_attacker_weapon`] (see [`FireDefenderCounter`] for why this is a struct).
struct FireAttackerWeapon<'a> {
    st: &'a mut CombatRunState,
    mitigation_memo: &'a mut MitigationMemo,
    phase_effects_round: &'a mut EffectAccumulator,
    trace: &'a mut TraceCollector,
    rng: &'a mut Rng,
    combat_ctx: &'a CombatContext,
    aux_ctx: &'a mut CombatContext,
    defender_aux_ctx: &'a mut CombatContext,
    defender_is_player_ship: bool,
    config: &'a SimulationConfig,
    attacker: &'a Combatant,
    defender: &'a Combatant,
    round_index: u32,
    weapon_index: usize,
    shield_before_weapon: f64,
    attack_phase_filtered: &'a ActiveMask<'a>,
    defense_phase_filtered: &'a ActiveMask<'a>,
    defense_phase_assimilated: bool,
    weapon_base: f64,
    effective_pierce: f64,
    effective_shots: u32,
    apex_damage_factor: f64,
    effective_attacker_crit_reduction: ActiveHostileCritReduction,
    breach_crit_chance_per_hit: f64,
    breach_crit_damage_per_crit: f64,
    attack_phase_assimilated: bool,
    emit_snapshots: bool,
    use_simd_outbound_weapon_path: bool,
    attacker_accuracy_bonus: f64,
    attacker_base_armor_piercing_add: f64,
    attacker_base_piercing_bonus: f64,
    attacker_base_armor_piercing_bonus: f64,
    attacker_base_shield_piercing_bonus: f64,
    attacker_base_accuracy_bonus: f64,
    attacker_pre_all_pierce_add: AttackerStats,
    attacker_flat_weapon_damage_pre_crit: f64,
    attacker_hostile_base_defense_reduction: f64,
    attacker_hostile_base_dodge_reduction: f64,
    attacker_hostile_all_defenses_flat_sub: f64,
    phase_effects: &'a mut EffectAccumulator,
    hull_breach_effects: &'a [ActiveAbilityEffect],
    defender_inbound_defense_filtered: &'a ActiveMask<'a>,
    hostile_combat_begin_isolytic_defense: f64,
    defender_infusion_mitigation: f64,
    defender_receive_damage_effects: &'a [ActiveAbilityEffect],
    defender_isolytic_vulnerability: bool,
    defender_negates_standard_damage: bool,
    defender_shield_restore_on_deplete: bool,
    /// `Some(effective mitigation)` while Breen shield-damage routing is active: replaces the
    /// normal mitigation/bypass composition so all damage routes to shields, less only the
    /// setup-resolved designed-counter bypass. `None` = normal path.
    shield_routing_mitigation_override: Option<f64>,
    attack_phase_has_per_shot_triggers: bool,
    defense_phase_has_burning: bool,
    defender_inbound_defense_has_burning: bool,
    outbound_opponent_weapon_damage_reduction: f64,
    outbound_reactive_crit_chance_reduction: f64,
    defender_reactive_shield_mitigation_bonus: f64,
    outbound_crit_hit_this_subround: &'a mut bool,
}

/// Attacker outbound fire for one weapon sub-round: the per-shot hit loop (attack roll, mitigation,
/// damage-through, crit/proc, isolytic, apex, shield/hull split, burning/breach/assimilation
/// triggers) plus the SIMD batch flush. Mutates cumulative damage, shields, and defender status
/// counters on `st`.
///
/// Extracted verbatim from `simulate_combat_from_setup` (roadmap task 12); RNG draw order and
/// float evaluation order unchanged.
fn fire_attacker_weapon(p: FireAttackerWeapon) {
    let FireAttackerWeapon {
        st,
        mitigation_memo,
        phase_effects_round,
        trace,
        rng,
        combat_ctx,
        aux_ctx,
        defender_aux_ctx,
        defender_is_player_ship,
        config,
        attacker,
        defender,
        round_index,
        weapon_index,
        shield_before_weapon,
        attack_phase_filtered,
        defense_phase_filtered,
        defense_phase_assimilated,
        weapon_base,
        effective_pierce,
        effective_shots,
        apex_damage_factor,
        effective_attacker_crit_reduction,
        breach_crit_chance_per_hit,
        breach_crit_damage_per_crit,
        attack_phase_assimilated,
        emit_snapshots,
        use_simd_outbound_weapon_path,
        attacker_accuracy_bonus,
        attacker_base_armor_piercing_add,
        attacker_base_piercing_bonus,
        attacker_base_armor_piercing_bonus,
        attacker_base_shield_piercing_bonus,
        attacker_base_accuracy_bonus,
        attacker_pre_all_pierce_add,
        attacker_flat_weapon_damage_pre_crit,
        attacker_hostile_base_defense_reduction,
        attacker_hostile_base_dodge_reduction,
        attacker_hostile_all_defenses_flat_sub,
        phase_effects,
        hull_breach_effects,
        defender_inbound_defense_filtered,
        hostile_combat_begin_isolytic_defense,
        defender_infusion_mitigation,
        defender_receive_damage_effects,
        defender_isolytic_vulnerability,
        defender_negates_standard_damage,
        defender_shield_restore_on_deplete,
        shield_routing_mitigation_override,
        attack_phase_has_per_shot_triggers,
        defense_phase_has_burning,
        defender_inbound_defense_has_burning,
        outbound_opponent_weapon_damage_reduction,
        outbound_reactive_crit_chance_reduction,
        defender_reactive_shield_mitigation_bonus,
        outbound_crit_hit_this_subround,
    } = p;
    let weapon_index_u = weapon_index as u32;
    let defender_inbound_assimilated = st.defender_assimilated_rounds_remaining > 0;
    let (inb_def_mit, inb_iso_def, inb_shield_mit, inb_shield_bypass) =
        if defender_inbound_defense_filtered.is_empty() {
            (0.0, 0.0, 0.0, 0.0)
        } else {
            let mut inbound_defender_effects = EffectAccumulator::default();
            inbound_defender_effects.set_trace_contributions(false);
            inbound_defender_effects.add_effects(
                TimingWindow::DefensePhase,
                defender_inbound_defense_filtered.iter(),
                weapon_base,
                defender_inbound_assimilated,
                round_index,
            );
            (
                inbound_defender_effects.defense_mitigation_bonus(),
                inbound_defender_effects.composed_isolytic_defense_bonus(),
                inbound_defender_effects.composed_shield_mitigation_bonus(),
                inbound_defender_effects.composed_shield_mitigation_bypass(),
            )
        };
    let attacker_is_polaron_weapon = attacker.weapon_type(weapon_index) == WeaponType::Polaron;
    // Measured Infusion is an additional share of the full pre-mitigation weapon roll.
    // https://stfc.phd/library/concept/infusion
    let infusion_ratio = if attacker_is_polaron_weapon || defender_isolytic_vulnerability {
        0.0
    } else {
        phase_effects.infusion_damage_share()
    };
    let use_simd_outbound_weapon_path = use_simd_outbound_weapon_path
        && infusion_ratio == 0.0
        && !defender_negates_standard_damage
        && !defender_shield_restore_on_deplete;

    // Every batch flushes at four hits; inactive lanes never reach the kernel or HP loop.
    let mut simd_damage_batch = [0.0_f64; 4];
    let mut simd_isolytic_batch = [0.0_f64; 4];
    let mut simd_shield_mitigation_batch = [0.0_f64; 4];
    let mut simd_damage_after_apex_batch = [0.0_f64; 4];
    let mut simd_batch_len = 0;

    // No shot of the volley changes the piercing or defense stats, so they enter the mitigation
    // curve once per volley.
    let mut mitigation_trace_breakdown = None;
    let mut armor_piercing_delta = 0.0;
    let effective_mitigation = if let Some(params) = &defender.hostile_mitigation_params {
        let mut adjusted_attacker = params
            .base_attacker_weapon_stats
            .get(weapon_index)
            .copied()
            .unwrap_or(params.base_attacker_stats);
        let effective_ap_bonus = attacker_base_piercing_bonus + attacker_base_armor_piercing_bonus;
        let effective_sp_bonus = attacker_base_piercing_bonus + attacker_base_shield_piercing_bonus;
        let effective_acc_bonus = attacker_base_piercing_bonus + attacker_base_accuracy_bonus;
        if effective_ap_bonus != 0.0 || effective_sp_bonus != 0.0 || effective_acc_bonus != 0.0 {
            let prof = params.profile_piercing_fractions.unwrap_or_default();
            let scale = |stat: f64, p_prof: f64, bonus: f64| {
                let pool = (1.0 + p_prof.max(0.0)).max(EPSILON);
                stat * ((pool + bonus).max(0.0) / pool)
            };
            if effective_ap_bonus != 0.0 {
                adjusted_attacker.armor_piercing = scale(
                    adjusted_attacker.armor_piercing,
                    prof.armor_piercing,
                    effective_ap_bonus,
                );
            }
            if effective_sp_bonus != 0.0 {
                adjusted_attacker.shield_piercing = scale(
                    adjusted_attacker.shield_piercing,
                    prof.shield_piercing,
                    effective_sp_bonus,
                );
            }
            if effective_acc_bonus != 0.0 {
                adjusted_attacker.accuracy = scale(
                    adjusted_attacker.accuracy,
                    prof.accuracy,
                    effective_acc_bonus,
                );
            }
        }
        if attacker_pre_all_pierce_add.armor_piercing != 0.0
            || attacker_pre_all_pierce_add.shield_piercing != 0.0
            || attacker_pre_all_pierce_add.accuracy != 0.0
        {
            let prof = params.profile_piercing_fractions.unwrap_or_default();
            let mult_ap = (1.0 + prof.armor_piercing.max(0.0) + effective_ap_bonus).max(0.0);
            let mult_sp = (1.0 + prof.shield_piercing.max(0.0) + effective_sp_bonus).max(0.0);
            let mult_acc = (1.0 + prof.accuracy.max(0.0) + effective_acc_bonus).max(0.0);
            adjusted_attacker.armor_piercing = (adjusted_attacker.armor_piercing
                + attacker_pre_all_pierce_add.armor_piercing * mult_ap)
                .max(0.0);
            adjusted_attacker.shield_piercing = (adjusted_attacker.shield_piercing
                + attacker_pre_all_pierce_add.shield_piercing * mult_sp)
                .max(0.0);
            adjusted_attacker.accuracy = (adjusted_attacker.accuracy
                + attacker_pre_all_pierce_add.accuracy * mult_acc)
                .max(0.0);
        }
        adjusted_attacker.accuracy += attacker_accuracy_bonus;
        if attacker_base_armor_piercing_add != 0.0 {
            let without_addition = params
                .base_attacker_weapon_stats
                .get(weapon_index)
                .copied()
                .unwrap_or(params.base_attacker_stats);
            let mut with_addition = without_addition;
            with_addition.armor_piercing =
                (with_addition.armor_piercing + attacker_base_armor_piercing_add).max(0.0);
            adjusted_attacker.armor_piercing =
                (adjusted_attacker.armor_piercing + attacker_base_armor_piercing_add).max(0.0);
            let pierce_defender_stats = params
                .weapon_pierce_defender_stats
                .unwrap_or(params.defender_stats);
            armor_piercing_delta =
                pierce_damage_through_bonus(pierce_defender_stats, with_addition, params.ship_type)
                    - pierce_damage_through_bonus(
                        pierce_defender_stats,
                        without_addition,
                        params.ship_type,
                    );
            // Existing weapon pierce is precomputed from the same row
            // and receives this same morale factor above.
            if combat_ctx.attacker_morale_active {
                armor_piercing_delta *= 1.0 + MORALE_PIERCING_BONUS;
            }
        }
        // Morale: +10% on all piercing stats, applied last (after all other bonuses).
        if combat_ctx.attacker_morale_active {
            adjusted_attacker = apply_morale_piercing(adjusted_attacker);
        }
        let adjusted_defender = if attacker_hostile_base_defense_reduction > 0.0
            || attacker_hostile_base_dodge_reduction > 0.0
            || attacker_hostile_all_defenses_flat_sub > 0.0
        {
            let def_mult = (1.0 - attacker_hostile_base_defense_reduction).max(0.0);
            // Dodge-only and all-defense reductions share one additive percentage pool.
            let dodge_mult = (1.0
                - attacker_hostile_base_defense_reduction
                - attacker_hostile_base_dodge_reduction)
                .max(0.0);
            let flat_sub = attacker_hostile_all_defenses_flat_sub.max(0.0);
            DefenderStats {
                armor: (params.defender_stats.armor * def_mult - flat_sub).max(0.0),
                shield_deflection: (params.defender_stats.shield_deflection * def_mult - flat_sub)
                    .max(0.0),
                dodge: (params.defender_stats.dodge * dodge_mult - flat_sub).max(0.0),
            }
        } else {
            params.defender_stats
        };
        let breakdown = mitigation_memo.breakdown(
            weapon_index,
            combat_ctx.attacker_morale_active,
            adjusted_defender,
            adjusted_attacker,
            params.ship_type,
            params.mystery_mitigation_factor,
        );
        mitigation_trace_breakdown = Some((breakdown, params.floor, params.ceiling));
        breakdown.raw_mitigation.clamp(params.floor, params.ceiling)
    } else {
        defender.mitigation
    };
    let mitigation_multiplier = (1.0 - effective_mitigation).max(0.0);
    // At most one `DefenderFireDelay` proc per effect seat per weapon volley (live Chang captures
    // show 0/35 repeat triggers on remaining shots of a multi-shot volley after the first proc).
    let mut attack_delay_triggered_mask: u64 = 0;

    for hit_index in 0..effective_shots {
        // The caller has already checked that the defender is alive before this
        // weapon. Only a preceding shot from this same volley can end it early.
        if hit_index > 0 && st.total_hull_damage >= defender.hull_health {
            break;
        }
        if let Some(attacker_weapon_attack) = attacker.weapon_attack(weapon_index) {
            let pre_mult = phase_effects.pre_attack_multiplier();
            let g_galaxy = phase_effects.galaxy_additive_weapon_frac();
            let p_prof = config.profile_weapon_damage_fraction;
            let galaxy_dilution =
                if g_galaxy != 0.0 && g_galaxy.is_finite() && (1.0 + p_prof) > 1e-12 {
                    (1.0 + g_galaxy / (1.0 + p_prof)).max(0.0)
                } else {
                    1.0
                };
            let effective_attack = if outbound_opponent_weapon_damage_reduction > 0.0 {
                match config.weapon_damage_profile_additive_pool {
                    Some(p) if p > 0.0 && p.is_finite() => {
                        attacker_weapon_attack
                            * (p + pre_mult + g_galaxy - outbound_opponent_weapon_damage_reduction)
                                .max(0.0)
                            / (1.0 + p)
                    }
                    _ if p_prof > 0.0 && p_prof.is_finite() => {
                        let pool = 1.0 + p_prof;
                        attacker_weapon_attack
                            * pre_mult
                            * ((pool + g_galaxy - outbound_opponent_weapon_damage_reduction)
                                .max(0.0)
                                / pool)
                    }
                    _ => {
                        attacker_weapon_attack
                            * (pre_mult - outbound_opponent_weapon_damage_reduction).max(0.0)
                            * galaxy_dilution
                    }
                }
            } else {
                match config.weapon_damage_profile_additive_pool {
                    Some(p) if p > 0.0 && p.is_finite() => {
                        // Experimental: one additive pool for profile weapon_damage + dynamic pre-attack sum.
                        // Galaxy growth `g` shares the same additive pool as `p` (see findings doc).
                        attacker_weapon_attack * (p + pre_mult + g_galaxy) / (1.0 + p)
                    }
                    _ => attacker_weapon_attack * pre_mult * galaxy_dilution,
                }
            };
            // The component-base contribution is separate from the profile-scaled
            // weapon value.  Multiplying the latter by a base-damage bonus would
            // apply the profile and officer multipliers to it a second time.
            // Verified `op 5` `AllDamage` (`FlatWeaponDamagePreCrit`) adds flat
            // pre-crit damage per shot before crit multiplication, mitigation, and isolytic.
            let effective_attack = effective_attack
                + attacker
                    .weapon_component_base_attack(weapon_index)
                    .unwrap_or(0.0)
                    * phase_effects.component_base_weapon_damage_frac()
                + attacker_flat_weapon_damage_pre_crit;

            let roll = (rng.next_u64() as f64) / (u64::MAX as f64);
            trace.record_if(|| CombatEvent {
                event_type: "attack_roll".to_string(),
                round_index,
                phase: "attack".to_string(),
                source: EventSource {
                    officer_id: Some(attacker.id.clone()),
                    ..EventSource::default()
                },
                weapon_index: Some(weapon_index_u),
                values: Map::from_iter([
                    ("roll".to_string(), Value::from(round_f64(roll))),
                    ("hit_index".to_string(), Value::from(hit_index)),
                    (
                        "base_attack".to_string(),
                        Value::from(attacker_weapon_attack),
                    ),
                    (
                        "effective_attack".to_string(),
                        Value::from(round_f64(effective_attack)),
                    ),
                ]),
            });

            trace.record_if(|| CombatEvent {
                event_type: "mitigation_calc".to_string(),
                round_index,
                phase: "defense".to_string(),
                source: EventSource {
                    hostile_ability_id: Some(format!("{}_mitigation", defender.id)),
                    ..EventSource::default()
                },
                weapon_index: Some(weapon_index_u),
                values: {
                    let mut values = Map::from_iter([
                        (
                            "mitigation".to_string(),
                            Value::from(round_f64(effective_mitigation)),
                        ),
                        (
                            "multiplier".to_string(),
                            Value::from(round_f64(mitigation_multiplier)),
                        ),
                    ]);
                    if let Some((breakdown, floor, ceiling)) = mitigation_trace_breakdown {
                        values.insert(
                            "mitigation_raw".to_string(),
                            Value::from(round_f64(breakdown.raw_mitigation)),
                        );
                        values.insert(
                            "mitigation_floor".to_string(),
                            Value::from(round_f64(floor)),
                        );
                        values.insert(
                            "mitigation_ceiling".to_string(),
                            Value::from(round_f64(ceiling)),
                        );
                        values.insert(
                            "c_armor".to_string(),
                            Value::from(round_f64(breakdown.c_armor)),
                        );
                        values.insert(
                            "c_shield".to_string(),
                            Value::from(round_f64(breakdown.c_shield)),
                        );
                        values.insert(
                            "c_dodge".to_string(),
                            Value::from(round_f64(breakdown.c_dodge)),
                        );
                        values.insert(
                            "armor_ratio".to_string(),
                            Value::from(round_f64(breakdown.armor_ratio)),
                        );
                        values.insert(
                            "shield_ratio".to_string(),
                            Value::from(round_f64(breakdown.shield_ratio)),
                        );
                        values.insert(
                            "dodge_ratio".to_string(),
                            Value::from(round_f64(breakdown.dodge_ratio)),
                        );
                        values.insert(
                            "f_armor".to_string(),
                            Value::from(round_f64(breakdown.f_armor)),
                        );
                        values.insert(
                            "f_shield".to_string(),
                            Value::from(round_f64(breakdown.f_shield)),
                        );
                        values.insert(
                            "f_dodge".to_string(),
                            Value::from(round_f64(breakdown.f_dodge)),
                        );
                        values.insert(
                            "weighted_armor".to_string(),
                            Value::from(round_f64(breakdown.weighted_armor)),
                        );
                        values.insert(
                            "weighted_shield".to_string(),
                            Value::from(round_f64(breakdown.weighted_shield)),
                        );
                        values.insert(
                            "weighted_dodge".to_string(),
                            Value::from(round_f64(breakdown.weighted_dodge)),
                        );
                        values.insert(
                            "mystery_mitigation_factor".to_string(),
                            Value::from(round_f64(breakdown.mystery_mitigation_factor)),
                        );
                        values.insert(
                            "one_minus_mystery".to_string(),
                            Value::from(round_f64(breakdown.one_minus_mystery)),
                        );
                    }
                    values
                },
            });

            let combined_defense_mitigation_bonus =
                phase_effects.defense_mitigation_bonus() + inb_def_mit;

            // Damage-through factor: fraction of attack that gets through (can exceed 1.0 with pierce).
            let damage_through_factor = compute_damage_through_factor(
                mitigation_multiplier,
                effective_pierce + armor_piercing_delta,
                combined_defense_mitigation_bonus,
            );
            trace.record_if(|| CombatEvent {
                event_type: "pierce_calc".to_string(),
                round_index,
                phase: "attack".to_string(),
                source: EventSource {
                    officer_id: Some(attacker.id.clone()),
                    player_bonus_source: Some("attack_pierce_bonus".to_string()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: {
                    let mut values = Map::from_iter([
                        (
                            "pierce".to_string(),
                            Value::from(effective_pierce + armor_piercing_delta),
                        ),
                        (
                            "damage_through_factor".to_string(),
                            Value::from(round_f64(damage_through_factor)),
                        ),
                    ]);
                    if attacker_base_armor_piercing_add != 0.0 {
                        values.insert(
                            "armor_piercing_raw_add".to_string(),
                            Value::from(attacker_base_armor_piercing_add),
                        );
                        values.insert(
                            "armor_piercing_raw_context_available".to_string(),
                            Value::Bool(defender.hostile_mitigation_params.is_some()),
                        );
                    }
                    values
                },
            });

            let hull_breach_active = st.defender_hull_breach_rounds > 0;
            // Breach-gated cumulative crit growth (Hegh'ta / Rotarran). The bonus reflects
            // only events that occurred *before* this shot; the counters grow afterwards.
            // Crit chance grows additively (clamps to [0,1] in the roll); crit damage grows
            // as additive percentage points on the crit multiplier (per-crit stat bonus).
            let breach_crit_chance_add = breach_crit_chance_per_hit * st.breach_hits as f64;
            let breach_crit_damage_add = breach_crit_damage_per_crit * st.breach_crits as f64;
            let outbound_mult_crit_red = if attacker_is_polaron_weapon {
                0.0
            } else {
                effective_attacker_crit_reduction
                    .multiplicative_fraction
                    .clamp(0.0, 0.95)
            };
            let crit = resolve_vehicle_weapon_crit(
                attacker.weapon_crit_chance(weapon_index),
                phase_effects.crit_chance_bonus() + breach_crit_chance_add
                    - outbound_reactive_crit_chance_reduction,
                attacker.weapon_crit_multiplier(weapon_index)
                    + phase_effects.base_crit_damage_bonus(),
                phase_effects.crit_damage_multiplier(),
                breach_crit_damage_add,
                if attacker_is_polaron_weapon {
                    0.0
                } else {
                    effective_attacker_crit_reduction.additive_points
                },
                outbound_mult_crit_red,
                attacker.crit_damage_floor,
                hull_breach_active,
                &mut *rng,
            );
            let mut crit_multiplier = crit.multiplier;
            let is_crit = crit.is_crit;
            // True Critical Mitigation (Academy Survey Critical Defense, Toryn, ...) applies
            // AFTER crit damage floor and Hull Breach; bypassed by Polaron weapons.
            if is_crit && !attacker_is_polaron_weapon {
                let cm_red = effective_attacker_crit_reduction.crit_mitigation_reduction();
                if cm_red > 0.0 {
                    crit_multiplier *= (1.0 - cm_red).max(0.05);
                }
            }
            if is_crit {
                *outbound_crit_hit_this_subround = true;
            }
            // Grow the cumulative breach crit counters after this shot resolves, so the
            // bonus benefits subsequent hits/crits (not the current one).
            if hull_breach_active {
                if breach_crit_chance_per_hit > 0.0 {
                    st.breach_hits += 1;
                }
                if is_crit && breach_crit_damage_per_crit > 0.0 {
                    st.breach_crits += 1;
                }
            }
            trace.record_if(|| CombatEvent {
                event_type: "crit_resolution".to_string(),
                round_index,
                phase: "attack".to_string(),
                source: EventSource {
                    officer_id: Some(attacker.id.clone()),
                    ship_ability_id: Some("crit_matrix".to_string()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: Map::from_iter([
                    ("roll".to_string(), Value::from(round_f64(crit.roll))),
                    ("is_crit".to_string(), Value::Bool(crit.is_crit)),
                    ("multiplier".to_string(), Value::from(crit_multiplier)),
                    (
                        "effective_crit_chance".to_string(),
                        Value::from(round_f64(crit.effective_crit_chance)),
                    ),
                    (
                        "attacker_crit_reduction_additive".to_string(),
                        Value::from(round_f64(effective_attacker_crit_reduction.additive_points)),
                    ),
                    (
                        "attacker_crit_reduction_mult".to_string(),
                        Value::from(round_f64(
                            effective_attacker_crit_reduction.multiplicative_fraction,
                        )),
                    ),
                    (
                        "crit_damage_floor".to_string(),
                        Value::from(round_f64(attacker.crit_damage_floor)),
                    ),
                    (
                        "hull_breach_active".to_string(),
                        Value::Bool(hull_breach_active),
                    ),
                ]),
            });

            if attack_phase_has_per_shot_triggers {
                let weapon_type = attacker.weapon_type(weapon_index);
                for (effect_idx, effect) in attack_phase_filtered.iter().enumerate() {
                    if !effect.weapon_scope.matches(weapon_type) {
                        continue;
                    }
                    let effective_effect = scale_effect(effect.effect, attack_phase_assimilated);

                    if let AbilityEffect::Assimilated {
                        chance,
                        duration_rounds,
                    } = effective_effect
                    {
                        // Opponent-targeted and player-ships-only: inert (no RNG draw) vs NPCs.
                        let assimilated_roll = if defender_is_player_ship {
                            let roll = (rng.next_u64() as f64) / (u64::MAX as f64);
                            if roll < chance.clamp(0.0, 1.0) {
                                st.defender_assimilated_rounds_remaining = st
                                    .defender_assimilated_rounds_remaining
                                    .max(duration_rounds.max(1));
                            }
                            Some(roll)
                        } else {
                            None
                        };
                        trace.record_if(|| {
                            assimilated_trigger_event(
                                round_index,
                                "attack",
                                &attacker.id,
                                &effect.ability_name,
                                assimilated_roll,
                                chance,
                                duration_rounds,
                                defender_is_player_ship,
                            )
                        });
                    }

                    if let AbilityEffect::HullBreach {
                        chance,
                        duration_rounds,
                        requires_critical,
                    } = effective_effect
                    {
                        if requires_critical && !is_crit {
                            continue;
                        }

                        let hull_breach_roll = (rng.next_u64() as f64) / (u64::MAX as f64);
                        let triggered = hull_breach_roll < chance.clamp(0.0, 1.0);
                        let breach_before = st.defender_hull_breach_rounds;
                        if triggered {
                            st.defender_hull_breach_rounds =
                                st.defender_hull_breach_rounds.max(duration_rounds.max(1));
                        }
                        if breach_before == 0
                            && st.defender_hull_breach_rounds > 0
                            && !hull_breach_effects.is_empty()
                        {
                            copy_ctx_dynamic(aux_ctx, combat_ctx);
                            aux_ctx.defender_hull_pct = 1.0
                                - (st.total_hull_damage / defender.hull_health.max(0.0)).min(1.0);
                            aux_ctx.defender_shield_pct = if defender.shield_health > 0.0 {
                                st.defender_shield_remaining / defender.shield_health
                            } else {
                                1.0
                            };
                            apply_hull_breach_timing_window(
                                &mut RoundPhaseCtx {
                                    trace: &mut *trace,
                                    rng: &mut *rng,
                                    round_index,
                                },
                                HullBreachSide::Defender,
                                attacker,
                                hull_breach_effects,
                                aux_ctx,
                                attack_phase_assimilated,
                                weapon_base,
                                &mut *phase_effects_round,
                                &mut st.defender_burning_rounds,
                            );
                        }
                        trace.record_if(|| CombatEvent {
                            event_type: "hull_breach_trigger".to_string(),
                            round_index,
                            phase: "attack".to_string(),
                            source: EventSource {
                                officer_id: Some(attacker.id.clone()),
                                ship_ability_id: Some(effect.ability_name.clone()),
                                ..EventSource::default()
                            },
                            weapon_index: None,
                            values: Map::from_iter([
                                ("roll".to_string(), Value::from(round_f64(hull_breach_roll))),
                                ("triggered".to_string(), Value::Bool(triggered)),
                                ("chance".to_string(), Value::from(round_f64(chance))),
                                ("duration_rounds".to_string(), Value::from(duration_rounds)),
                                (
                                    "requires_critical".to_string(),
                                    Value::Bool(requires_critical),
                                ),
                            ]),
                        });
                    }

                    if let AbilityEffect::DefenderFireDelay {
                        chance,
                        delay_rounds,
                        requires_critical,
                    } = effective_effect
                    {
                        let bit = 1u64 << effect_idx.min(63);
                        if (attack_delay_triggered_mask & bit) == 0
                            && apply_defender_fire_delay(
                                &mut *trace,
                                &mut *rng,
                                round_index,
                                "attack",
                                &attacker.id,
                                &effect.ability_name,
                                chance,
                                delay_rounds,
                                requires_critical,
                                is_crit,
                                &mut st.defender_reload_delay_pending,
                            )
                        {
                            attack_delay_triggered_mask |= bit;
                        }
                    }

                    roll_burning_triggers(
                        &mut RoundPhaseCtx {
                            trace: &mut *trace,
                            rng: &mut *rng,
                            round_index,
                        },
                        std::slice::from_ref(effect),
                        attack_phase_assimilated,
                        "attack",
                        &attacker.id,
                        None,
                        &mut st.defender_burning_rounds,
                    );
                }
            }

            if defense_phase_has_burning {
                for effect in defense_phase_filtered.iter() {
                    roll_burning_triggers(
                        &mut RoundPhaseCtx {
                            trace: &mut *trace,
                            rng: &mut *rng,
                            round_index,
                        },
                        std::slice::from_ref(effect),
                        defense_phase_assimilated,
                        "defense",
                        &attacker.id,
                        None,
                        &mut st.defender_burning_rounds,
                    );
                }
            }

            if defender_inbound_defense_has_burning {
                for effect in defender_inbound_defense_filtered.iter() {
                    roll_burning_triggers(
                        &mut RoundPhaseCtx {
                            trace: &mut *trace,
                            rng: &mut *rng,
                            round_index,
                        },
                        std::slice::from_ref(effect),
                        defender_inbound_assimilated,
                        "defense_inbound",
                        &defender.id,
                        None,
                        &mut st.defender_burning_rounds,
                    );
                }
            }

            let w_proc_chance = attacker.weapon_proc_chance(weapon_index);
            let (did_proc, proc_roll) = roll_weapon_intrinsic_proc(w_proc_chance, &mut *rng);
            let proc_multiplier = if did_proc {
                attacker.weapon_proc_multiplier(weapon_index)
            } else {
                1.0
            };
            trace.record_if(|| CombatEvent {
                event_type: "proc_triggers".to_string(),
                round_index,
                phase: "proc".to_string(),
                source: EventSource {
                    officer_id: Some(attacker.id.clone()),
                    ship_ability_id: Some("officer_proc".to_string()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: Map::from_iter([
                    ("roll".to_string(), Value::from(round_f64(proc_roll))),
                    ("triggered".to_string(), Value::Bool(did_proc)),
                    ("multiplier".to_string(), Value::from(proc_multiplier)),
                ]),
            });

            // Isolytic damage bypasses conventional mitigation. Keep the
            // pre-mitigation weapon leg separate from the mitigated standard
            // leg through the same attack-phase modifiers.
            let unmitigated_weapon_damage = effective_attack * crit_multiplier * proc_multiplier;
            let pre_attack_damage = unmitigated_weapon_damage * damage_through_factor;
            phase_effects.set_pre_attack_damage_base(pre_attack_damage);
            let pre_attack_damage = phase_effects.composed_pre_attack_damage();
            let damage = phase_effects.compose_attack_phase_damage(pre_attack_damage);

            trace.record_if(|| {
                let mut values = phase_effects.stack_resolution_values();
                values.insert(
                    "pre_attack_damage_composed".to_string(),
                    Value::from(round_f64(pre_attack_damage)),
                );
                values.insert(
                    "damage_after_attack_phase_compose".to_string(),
                    Value::from(round_f64(damage)),
                );
                CombatEvent {
                    event_type: "stack_resolution".to_string(),
                    round_index,
                    phase: "attack".to_string(),
                    source: EventSource {
                        officer_id: Some(attacker.id.clone()),
                        player_bonus_source: Some("effect_stacks".to_string()),
                        ..EventSource::default()
                    },
                    weapon_index: Some(weapon_index_u),
                    values,
                }
            });

            // Isolytic bypasses conventional mitigation but remains subject to
            // isolytic defense and the final Apex Barrier. Its base shares
            // attack-phase multipliers but not conventional piercing flats.
            // https://startrekfleetcommand.com/news/update-55-voyager-part-2/
            let effective_isolytic_damage = (attacker.isolytic_damage
                + phase_effects.composed_isolytic_damage_bonus())
            .max(0.0);
            // Defender's isolytic defense only: `phase_effects` holds the *attacker's* own
            // `IsolyticDefenseBonus` (e.g. DTI Temporal Device, Mara Dalen), which protects
            // the attacker against inbound counter-fire and must never shield the defender
            // from the attacker's outbound shots.
            let effective_isolytic_defense =
                (defender.isolytic_defense + hostile_combat_begin_isolytic_defense + inb_iso_def)
                    .max(0.0);
            let effective_isolytic_cascade = phase_effects
                .composed_isolytic_cascade_damage_bonus()
                .max(0.0);
            let unmitigated_after_attack_phase =
                phase_effects.compose_unmitigated_weapon_damage(unmitigated_weapon_damage);
            let isolytic_taken = compute_isolytic_taken(
                unmitigated_after_attack_phase,
                effective_isolytic_damage,
                effective_isolytic_defense,
                effective_isolytic_cascade,
            );

            let standard_damage_leg = if defender_negates_standard_damage {
                0.0
            } else {
                damage
            };
            let infusion_taken = if infusion_ratio > 0.0 {
                unmitigated_after_attack_phase
                    * infusion_ratio
                    * infusion_or_polaron_damage_factor(defender_infusion_mitigation)
            } else {
                0.0
            };

            // Apex barrier: apply once to combined pool (standard_net + isolytic_taken), unless the
            // defender has Isolytic Vulnerability — then only the isolytic leg depletes HP.
            let damage_before_apex = combine_outbound_damage_before_apex(
                standard_damage_leg,
                isolytic_taken,
                defender_isolytic_vulnerability,
            );
            let damage_after_apex = damage_before_apex * apex_damage_factor;
            let infusion_after_apex = infusion_taken * apex_damage_factor;

            // Shield mitigation: S * damage to shield, (1-S) * damage to hull (STFC Toolbox game-mechanics).
            // Additive bonuses (e.g. Quantum Slipstream cumulative debuff) compose first,
            // then any multiplicative bypass (e.g. Harrison "Sabotage") scales the result
            // by (1 - bypass). Bypass total is clamped to [0, 1] so it cannot exceed 100%.
            // Under Breen shield-damage routing the composition is replaced wholesale: all
            // damage routes to shields (mitigation 1.0) less only the designed-counter bypass;
            // the per-hit officer/FT bypass channel cannot alter it.
            let effective_shield_mitigation =
                if let Some(routed_mitigation) = shield_routing_mitigation_override {
                    routed_mitigation
                } else if defender_shield_restore_on_deplete {
                    // Shield Sweep increases base Shield Mitigation Floor by 100%, so all
                    // non-Infusion shieldable damage is absorbed by shields regardless of
                    // additive Shield Mitigation debuffs or multiplicative bypass effects.
                    1.0
                } else {
                    let pre_bypass_shield_mitigation = (defender.shield_mitigation
                        + phase_effects.composed_shield_mitigation_bonus()
                        + inb_shield_mit
                        + defender_reactive_shield_mitigation_bonus)
                        .clamp(0.0, 1.0);
                    let total_bypass_fraction = (phase_effects.composed_shield_mitigation_bypass()
                        + inb_shield_bypass)
                        .clamp(0.0, 1.0);
                    (pre_bypass_shield_mitigation * (1.0 - total_bypass_fraction)).clamp(0.0, 1.0)
                };
            let shield_mitigation = if st.defender_shield_remaining > 0.0 {
                effective_shield_mitigation
            } else {
                0.0
            };

            if use_simd_outbound_weapon_path {
                // The SIMD kernel consumes parallel slices: damage / isolytic_taken /
                // shield_mitigation. The damage push was missing, so the kernel was
                // called with `damage_after_attack_phase=&[]` (len 0) and
                // `isolytic_taken=&[isolytic_taken]` (len 1), the length-mismatch
                // error was silently dropped via `let _`, the output buffer stayed
                // empty, and zero damage was applied on every avx2_supported() host.
                simd_damage_batch[simd_batch_len] = damage;
                simd_isolytic_batch[simd_batch_len] = isolytic_taken;
                simd_shield_mitigation_batch[simd_batch_len] = effective_shield_mitigation;
                simd_batch_len += 1;

                let flush_batch = simd_batch_len == 4 || hit_index + 1 == effective_shots;
                if flush_batch {
                    let _ = compute_damage_after_apex_batch(
                        &simd_damage_batch[..simd_batch_len],
                        &simd_isolytic_batch[..simd_batch_len],
                        apex_damage_factor,
                        defender_isolytic_vulnerability,
                        &mut simd_damage_after_apex_batch[..simd_batch_len],
                    );
                    for lane in 0..simd_batch_len {
                        if lane > 0 && st.total_hull_damage >= defender.hull_health {
                            break;
                        }
                        st.total_isolytic_damage +=
                            simd_isolytic_batch[lane].max(0.0) * apex_damage_factor;
                        let lane_shield_mitigation = if st.defender_shield_remaining > 0.0 {
                            simd_shield_mitigation_batch[lane]
                        } else {
                            0.0
                        };
                        let (actual_shield_damage, hull_damage_this_round) =
                            apply_shield_hull_split(
                                simd_damage_after_apex_batch[lane],
                                lane_shield_mitigation,
                                st.defender_shield_remaining,
                            );
                        st.defender_shield_remaining =
                            (st.defender_shield_remaining - actual_shield_damage).max(0.0);
                        st.total_hull_damage += hull_damage_this_round;
                        st.total_shield_damage += actual_shield_damage;
                    }
                    simd_batch_len = 0;
                }
                continue;
            }

            st.total_isolytic_damage += isolytic_taken.max(0.0) * apex_damage_factor;

            let shield_before_hit = st.defender_shield_remaining;
            let (actual_shield_damage, pool_hull_damage) = if defender_shield_restore_on_deplete
                && shield_before_hit > 0.0
                && shield_routing_mitigation_override.is_none()
            {
                // Shield Sweep expands max shield drastically at combat start (observed
                // 1.5e16 SHP in live Polaron Prototype logs vs ~12.2M catalog SHP), enforces
                // a 100% Shield Mitigation Floor, and refills shields on depletion, so a single
                // Isolytic/Standard hit larger than catalog base SHP never overflows to hull.
                (damage_after_apex.max(0.0), 0.0)
            } else {
                apply_shield_hull_split(
                    damage_after_apex,
                    shield_mitigation,
                    st.defender_shield_remaining,
                )
            };
            // Infusion Damage ∄ bypasses shields completely and applies directly to hull.
            let hull_damage_this_round = pool_hull_damage + infusion_after_apex;
            let hull_damage_before_hit = st.total_hull_damage;

            st.defender_shield_remaining =
                (st.defender_shield_remaining - actual_shield_damage).max(0.0);
            if defender_shield_restore_on_deplete
                && shield_before_hit > 0.0
                && st.defender_shield_remaining <= 0.0
            {
                st.defender_shield_remaining = defender.shield_health.max(0.0);
            }
            st.total_hull_damage += hull_damage_this_round;
            st.total_shield_damage += actual_shield_damage;

            if hull_damage_this_round > 0.0 && !defender_receive_damage_effects.is_empty() {
                let def_rd_assim = st.defender_assimilated_rounds_remaining > 0;
                let updated_def_hull_pct =
                    1.0 - (st.total_hull_damage / defender.hull_health.max(0.0)).min(1.0);
                let updated_def_shield_pct = if defender.shield_health > 0.0 {
                    st.defender_shield_remaining / defender.shield_health
                } else {
                    1.0
                };
                if defender_is_player_ship {
                    sync_defender_ctx_dynamic(defender_aux_ctx, combat_ctx, st, true);
                    defender_aux_ctx.attacker_hull_pct = updated_def_hull_pct;
                    defender_aux_ctx.attacker_shield_pct = updated_def_shield_pct;
                } else {
                    copy_ctx_dynamic(defender_aux_ctx, combat_ctx);
                    defender_aux_ctx.defender_hull_pct = updated_def_hull_pct;
                    defender_aux_ctx.defender_shield_pct = updated_def_shield_pct;
                }
                let def_rd_filtered =
                    filter_effects_mask(defender_receive_damage_effects, defender_aux_ctx);
                roll_burning_triggers(
                    &mut RoundPhaseCtx {
                        trace: &mut *trace,
                        rng: &mut *rng,
                        round_index,
                    },
                    def_rd_filtered.iter(),
                    def_rd_assim,
                    "receive_damage",
                    &defender.id,
                    None,
                    &mut st.defender_burning_rounds,
                );
            }

            trace.record_if(|| {
                // Legacy result counters retain overkill. These separate gauges
                // measure actual weapon HP removal before any later regeneration.
                let applied_hull_damage = hull_damage_this_round
                    .max(0.0)
                    .min((defender.hull_health - hull_damage_before_hit).max(0.0));
                let applied_weapon_damage = actual_shield_damage + applied_hull_damage;
                // Attribute simultaneous hull overkill proportionally across the hull legs.
                let applied_pool_hull = if infusion_after_apex > 0.0 && hull_damage_this_round > 0.0
                {
                    applied_hull_damage * (pool_hull_damage / hull_damage_this_round)
                } else {
                    applied_hull_damage
                };
                // Standard and isolytic share the same post-apex routing pool.
                // Attribution is proportional; vulnerability makes this fraction 1.
                let isolytic_fraction = if damage_after_apex > 0.0 {
                    (isolytic_taken.max(0.0) * apex_damage_factor / damage_after_apex)
                        .clamp(0.0, 1.0)
                } else {
                    0.0
                };
                CombatEvent {
                    event_type: "damage_application".to_string(),
                    round_index,
                    phase: "damage".to_string(),
                    source: EventSource {
                        officer_id: Some(attacker.id.clone()),
                        hostile_ability_id: Some(format!("{}_hull", defender.id)),
                        ..EventSource::default()
                    },
                    weapon_index: Some(weapon_index_u),
                    values: {
                        let mut values = Map::from_iter([
                            (
                                "damage_after_apex".to_string(),
                                Value::from(round_f64(damage_after_apex + infusion_after_apex)),
                            ),
                            (
                                "isolytic_component".to_string(),
                                Value::from(round_f64(isolytic_taken)),
                            ),
                            (
                                "isolytic_vulnerability".to_string(),
                                Value::Bool(defender_isolytic_vulnerability),
                            ),
                            (
                                "shield_mitigation".to_string(),
                                Value::from(round_f64(shield_mitigation)),
                            ),
                            (
                                "shield_damage".to_string(),
                                Value::from(round_f64(actual_shield_damage)),
                            ),
                            (
                                "hull_damage".to_string(),
                                Value::from(round_f64(hull_damage_this_round)),
                            ),
                            (
                                "applied_weapon_damage".to_string(),
                                Value::from(round_f64(applied_weapon_damage)),
                            ),
                            (
                                "applied_isolytic_damage".to_string(),
                                Value::from(round_f64(
                                    (actual_shield_damage + applied_pool_hull) * isolytic_fraction,
                                )),
                            ),
                            (
                                "hull_overkill_damage".to_string(),
                                Value::from(round_f64(
                                    (hull_damage_this_round - applied_hull_damage).max(0.0),
                                )),
                            ),
                            (
                                "discarded_shield_damage".to_string(),
                                Value::from(round_f64(
                                    (damage_after_apex + infusion_after_apex
                                        - actual_shield_damage
                                        - hull_damage_this_round)
                                        .max(0.0),
                                )),
                            ),
                            (
                                "running_hull_damage".to_string(),
                                Value::from(round_f64(st.total_hull_damage)),
                            ),
                            (
                                "defender_shield_remaining".to_string(),
                                Value::from(round_f64(st.defender_shield_remaining)),
                            ),
                            (
                                "shield_broke".to_string(),
                                Value::Bool(
                                    shield_before_weapon > 0.0
                                        && st.defender_shield_remaining <= 0.0,
                                ),
                            ),
                            (
                                "assimilated_active".to_string(),
                                Value::Bool(st.assimilated_rounds_remaining > 0),
                            ),
                            ("hit_index".to_string(), Value::from(hit_index)),
                        ]);
                        if infusion_after_apex > 0.0 {
                            values.insert(
                                "infusion_component".to_string(),
                                Value::from(round_f64(infusion_after_apex)),
                            );
                        }
                        values
                    },
                }
            });
            if emit_snapshots {
                let snap = build_combat_state_snapshot(
                    SnapshotAnchor::AfterOutboundDamage,
                    round_index,
                    Some(weapon_index_u),
                    Some(hit_index),
                    attacker,
                    defender,
                    st.total_hull_damage,
                    st.total_attacker_hull_damage,
                    st.defender_shield_remaining,
                    st.attacker_shield_remaining,
                    combat_ctx,
                    st.assimilated_rounds_remaining,
                    st.defender_assimilated_rounds_remaining,
                    Some(&*phase_effects),
                );
                trace.record(state_snapshot_as_combat_event(&snap));
            }
        }
    }
}

/// Parameters for [`fire_defender_counter`]. Grouped into a struct because the verbatim
/// counter-fire body references ~38 outer bindings; a positional signature that wide is
/// unreadable and easy to misorder.
struct FireDefenderCounter<'a> {
    st: &'a mut CombatRunState,
    mitigation_memo: &'a mut MitigationMemo,
    phase_effects_round: &'a mut EffectAccumulator,
    trace: &'a mut TraceCollector,
    rng: &'a mut Rng,
    combat_ctx: &'a CombatContext,
    aux_ctx: &'a mut CombatContext,
    defender_aux_ctx: &'a mut CombatContext,
    defender_is_player_ship: bool,
    config: &'a SimulationConfig,
    attacker: &'a Combatant,
    defender: &'a Combatant,
    attacker_crew: &'a CrewConfiguration,
    defender_crew: &'a CrewConfiguration,
    round_index: u32,
    weapon_index: usize,
    defender_weapon_attack: f64,
    def_b_shots: ShotsBonusSums,
    def_flat_shots: ShotsBonusSums,
    incoming_shot_deflection: u32,
    weapon_base: f64,
    attack_phase_assimilated: bool,
    use_experimental_simd_damage_after_apex_base: bool,
    attacker_ship_type: ShipType,
    attacker_dodge_bonus: f64,
    attacker_mitigation_additive: f64,
    attacker_base_mitigation_bonus: f64,
    attacker_base_armor_bonus: f64,
    attacker_base_dodge_bonus: f64,
    attacker_hostile_isolytic_damage_reduction: f64,
    attacker_base_mitigation_add: f64,
    attacker_pre_all_def_add: DefenderStats,
    attacker_base_piercing_reduction: f64,
    attacker_base_armor_piercing_reduction: f64,
    defender_base_piercing_bonus: f64,
    defender_base_armor_piercing_bonus: f64,
    defender_base_shield_piercing_bonus: f64,
    defender_base_accuracy_bonus: f64,
    phase_effects: &'a EffectAccumulator,
    defender_shield_break_effects: &'a [ActiveAbilityEffect],
    defender_shield_break_carry: &'a [usize],
    defender_combat_begin_effects: &'a [ActiveAbilityEffect],
    defender_round_start_effects: &'a [ActiveAbilityEffect],
    defender_attack_phase_effects: &'a [ActiveAbilityEffect],
    defender_defense_phase_effects: &'a [ActiveAbilityEffect],
    receive_damage_effects: &'a [ActiveAbilityEffect],
    self_shield_break_effects: &'a [ActiveAbilityEffect],
    hull_breach_effects: &'a [ActiveAbilityEffect],
    osr_defense_armor_add: f64,
    osr_defense_shield_deflection_add: f64,
    osr_defense_dodge_add: f64,
    attacker_shield_mitigation_forced_zero: bool,
    attacker_has_hostile_counter_debuff: bool,
    attacker_has_hostile_crit_damage_reduction: bool,
    attacker_has_hostile_crit_chance_reduction: bool,
    counter_opponent_weapon_damage_reduction: f64,
    counter_reactive_crit_chance_reduction: f64,
    counter_apex_barrier_flat_bonus: f64,
    counter_apex_barrier_multiplier_bonus: f64,
    defender_reactive_crit_chance_bonus: f64,
    defender_reactive_base_crit_damage_bonus: f64,
    defender_reactive_weapon_damage_bonus: f64,
    counter_crit_hit_this_subround: &'a mut bool,
    attacker_has_apex_barrier_bonus: bool,
    defender_has_kemocite: bool,
    defender_has_on_hit_stacks: bool,
    defender_polaron_damage_bonus: f64,
    lethal_on_weapon_hit_officer: Option<&'static str>,
}

/// Defender counter-fire for one weapon sub-round: hostile weapon shots vs the player ship,
/// reusing the same mitigation / damage-through / isolytic / apex / shield-hull helpers as the
/// outbound path. Includes per-shot crit (with player CDR), proc bonuses, hull-breach-on-attacker
/// rolls, self-shield-break handling, and the ReceiveDamage accumulator merge.
///
/// The caller checks each weapon's firing schedule and whether a conventional weapon is delayed.
fn fire_defender_counter(p: FireDefenderCounter) {
    let FireDefenderCounter {
        st,
        mitigation_memo,
        phase_effects_round,
        trace,
        rng,
        combat_ctx,
        aux_ctx,
        defender_aux_ctx,
        defender_is_player_ship,
        config,
        attacker,
        defender,
        attacker_crew,
        defender_crew,
        round_index,
        weapon_index,
        defender_weapon_attack,
        def_b_shots,
        def_flat_shots,
        incoming_shot_deflection,
        weapon_base,
        attack_phase_assimilated,
        use_experimental_simd_damage_after_apex_base,
        attacker_ship_type,
        attacker_dodge_bonus,
        attacker_mitigation_additive,
        attacker_base_mitigation_bonus,
        attacker_base_armor_bonus,
        attacker_base_dodge_bonus,
        attacker_hostile_isolytic_damage_reduction,
        attacker_base_mitigation_add,
        attacker_pre_all_def_add,
        attacker_base_piercing_reduction,
        attacker_base_armor_piercing_reduction,
        defender_base_piercing_bonus,
        defender_base_armor_piercing_bonus,
        defender_base_shield_piercing_bonus,
        defender_base_accuracy_bonus,
        phase_effects,
        defender_shield_break_effects,
        defender_shield_break_carry,
        defender_combat_begin_effects,
        defender_round_start_effects,
        defender_attack_phase_effects,
        defender_defense_phase_effects,
        receive_damage_effects,
        self_shield_break_effects,
        hull_breach_effects,
        osr_defense_armor_add,
        osr_defense_shield_deflection_add,
        osr_defense_dodge_add,
        attacker_shield_mitigation_forced_zero,
        attacker_has_hostile_counter_debuff,
        attacker_has_hostile_crit_damage_reduction,
        attacker_has_hostile_crit_chance_reduction,
        counter_opponent_weapon_damage_reduction,
        counter_reactive_crit_chance_reduction,
        counter_apex_barrier_flat_bonus,
        counter_apex_barrier_multiplier_bonus,
        defender_reactive_crit_chance_bonus,
        defender_reactive_base_crit_damage_bonus,
        defender_reactive_weapon_damage_bonus,
        counter_crit_hit_this_subround,
        attacker_has_apex_barrier_bonus,
        defender_has_kemocite,
        defender_has_on_hit_stacks,
        defender_polaron_damage_bonus,
        lethal_on_weapon_hit_officer,
    } = p;
    let is_polaron_weapon = defender.weapon_type(weapon_index) == WeaponType::Polaron;
    // Defender counter-attack: hostile weapon fire vs the player ship (attacker struct).
    // Uses the same damage-through, isolytic, apex, and shield/hull helpers as outbound shots
    // so the two paths stay in sync. Shot count mirrors outbound: `effective_shots_for_weapon`
    // on `defender.weapon_base_shots` with defender crew `ShotsBonus`.
    let def_base_shots = defender.weapon_base_shots(weapon_index);
    let def_wt = defender.weapon_type(weapon_index);
    let shots_before_deflection = effective_shots_for_weapon_with_flat(
        def_base_shots,
        def_b_shots.for_weapon(def_wt),
        def_flat_shots.for_weapon(def_wt),
    );
    let def_effective_shots = shots_before_deflection.saturating_sub(incoming_shot_deflection);
    if def_effective_shots < shots_before_deflection {
        trace.record_if(|| CombatEvent {
            event_type: "incoming_shot_deflection".to_string(),
            round_index,
            phase: "counter".to_string(),
            source: EventSource {
                officer_id: Some(attacker.id.clone()),
                ..EventSource::default()
            },
            weapon_index: Some(weapon_index as u32),
            values: Map::from_iter([
                (
                    "shots_before".to_string(),
                    Value::from(shots_before_deflection),
                ),
                ("shots_after".to_string(), Value::from(def_effective_shots)),
            ]),
        });
        if def_effective_shots == 0 {
            return;
        }
    }
    // Bane of the Enemy: the first landed shot destroys the ship, so the rest of the volley has no
    // target. That shot still resolves normally (damage, stacks, crit rolls) before the kill below.
    let def_effective_shots = if lethal_on_weapon_hit_officer.is_some() {
        def_effective_shots.min(1)
    } else {
        def_effective_shots
    };

    let need_defender_effects_ctx = !defender_combat_begin_effects.is_empty()
        || !defender_round_start_effects.is_empty()
        || !defender_attack_phase_effects.is_empty()
        || !defender_defense_phase_effects.is_empty();
    let need_attacker_counter_ctx = !defender_is_player_ship && need_defender_effects_ctx;
    if need_attacker_counter_ctx {
        set_ctx_dynamic(
            aux_ctx,
            round_index,
            CtxVitals {
                defender_hull_pct: combat_ctx.defender_hull_pct,
                defender_shield_pct: combat_ctx.defender_shield_pct,
                attacker_hull_pct: combat_ctx.attacker_hull_pct,
                attacker_shield_pct: combat_ctx.attacker_shield_pct,
            },
            CtxStatusFlags {
                attacker_morale_active: false,
                defender_morale_active: st.defender_morale_rounds_remaining > 0,
                defender_burning_active: false,
                defender_hull_breach_active: false,
                attacker_burning_active: combat_ctx.attacker_burning_active,
                attacker_hull_breach_active: combat_ctx.attacker_hull_breach_active,
                defender_assimilated_active: st.defender_assimilated_rounds_remaining > 0,
            },
        );
    }
    if need_defender_effects_ctx {
        if defender_is_player_ship {
            sync_defender_ctx_dynamic(defender_aux_ctx, combat_ctx, st, true);
        } else {
            copy_ctx_dynamic(defender_aux_ctx, aux_ctx);
        }
    }
    let defender_combat_begin_filtered =
        filter_effects_mask(defender_combat_begin_effects, defender_aux_ctx);
    let defender_round_start_filtered =
        filter_effects_mask(defender_round_start_effects, defender_aux_ctx);
    // The same owner-relative RoundStart effect used by attacker-owned
    // Slipstream targets the player when carried by the defender. Resolve it
    // before the first counter shot, without scaling the completed own/KSG
    // pool or accumulating again per hit. Other shield-effect families retain
    // their existing direction and timing.
    let defender_opponent_shield_mitigation_bonus: f64 = defender_round_start_filtered
        .iter()
        .filter_map(|effect| match effect.effect {
            AbilityEffect::CumulativeOpponentShieldMitigationDebuff { per_round, cap } => {
                let reduction = (per_round * f64::from(round_index)).min(cap);
                (reduction.is_finite() && reduction > 0.0).then_some(-reduction)
            }
            _ => None,
        })
        .sum();
    let defender_attack_filtered =
        filter_effects_mask(defender_attack_phase_effects, defender_aux_ctx);
    let defender_defense_filtered =
        filter_effects_mask(defender_defense_phase_effects, defender_aux_ctx);
    // ModAllPiercing/MultiplyAdd changes all three native counter-weapon stats
    // before the nonlinear mitigation curve. It is not damage-through pierce.
    let counter_pierce_bonus_fraction: f64 = defender_combat_begin_filtered
        .iter()
        .chain(defender_round_start_filtered.iter())
        .filter_map(|e| match e.effect {
            AbilityEffect::HostileCounterPierceMultiplier { bonus } => Some(bonus),
            _ => None,
        })
        .sum();
    let hostile_counter_piercing_factor = if attacker_has_hostile_counter_debuff {
        let (hostile_counter_debuff, duration) =
            hostile_counter_stat_debuff_from_crew(attacker_crew, combat_ctx);
        if round_in_inclusive_first_n(round_index, duration) {
            1.0 - hostile_counter_debuff
        } else {
            1.0
        }
    } else {
        1.0
    };

    // Inbound counter-fire uses the same raw-stat curve before and after a
    // conditional research bonus activates. Combatant defense fields hold
    // fractional bonuses; the context supplies the unbuffed ship stats.
    // Missing/all-zero raw stats retain the legacy weighted-fraction fallback.
    // Flat damage reductions remain separate from either base calculation.
    let raw_stat_mitigation = attacker
        .hostile_mitigation_params
        .as_ref()
        .filter(|params| {
            params.defender_stats.armor > 0.0
                || params.defender_stats.shield_deflection > 0.0
                || params.defender_stats.dodge > 0.0
        })
        .map(|params| {
            let pre_all_base = DefenderStats {
                armor: (params.defender_stats.armor + attacker_pre_all_def_add.armor).max(0.0),
                shield_deflection: (params.defender_stats.shield_deflection
                    + attacker_pre_all_def_add.shield_deflection)
                    .max(0.0),
                dodge: (params.defender_stats.dodge + attacker_pre_all_def_add.dodge).max(0.0),
            };
            let mut stats = crate::combat::mitigation::apply_base_mitigation_stat_bonuses(
                pre_all_base,
                DefenderStats {
                    armor: attacker.armor + attacker_base_armor_bonus,
                    shield_deflection: attacker.shield_deflection,
                    dodge: attacker.dodge + attacker_base_dodge_bonus,
                },
                attacker_base_mitigation_bonus,
            );
            // Officer-stat round deltas are already raw defense amounts. The
            // setup baseline was normalized into Combatant's fractional fields.
            stats.armor =
                (stats.armor + osr_defense_armor_add + attacker_base_mitigation_add).max(0.0);
            stats.shield_deflection = (stats.shield_deflection
                + osr_defense_shield_deflection_add
                + attacker_base_mitigation_add)
                .max(0.0);
            stats.dodge =
                (stats.dodge + osr_defense_dodge_add + attacker_base_mitigation_add).max(0.0);
            if params.round_native_defense_stats {
                // Native stat helpers round the final nonnegative point value
                // away from zero at midpoints, before the mitigation curve.
                stats.armor = stats.armor.round();
                stats.shield_deflection = stats.shield_deflection.round();
                stats.dodge = stats.dodge.round();
            }
            let opponent = params
                .base_attacker_weapon_stats
                .get(weapon_index)
                .copied()
                .unwrap_or(params.base_attacker_stats);
            let ap_delta =
                defender_base_armor_piercing_bonus - attacker_base_armor_piercing_reduction;
            let opponent = if let Some(prof) = params.profile_piercing_fractions {
                let scale = |stat: f64, p_prof: f64, extra: f64| {
                    let pool = (1.0 + p_prof.max(0.0)).max(EPSILON);
                    stat * ((pool
                        + counter_pierce_bonus_fraction
                        + defender_base_piercing_bonus
                        + extra
                        - attacker_base_piercing_reduction)
                        .max(0.0)
                        / pool)
                        * hostile_counter_piercing_factor
                };
                AttackerStats {
                    armor_piercing: scale(opponent.armor_piercing, prof.armor_piercing, ap_delta),
                    shield_piercing: scale(
                        opponent.shield_piercing,
                        prof.shield_piercing,
                        defender_base_shield_piercing_bonus,
                    ),
                    accuracy: scale(
                        opponent.accuracy,
                        prof.accuracy,
                        defender_base_accuracy_bonus,
                    ),
                }
            } else {
                let ap_multiplier =
                    (1.0 + counter_pierce_bonus_fraction + defender_base_piercing_bonus + ap_delta
                        - attacker_base_piercing_reduction)
                        .max(0.0)
                        * hostile_counter_piercing_factor;
                let sp_multiplier = (1.0
                    + counter_pierce_bonus_fraction
                    + defender_base_piercing_bonus
                    + defender_base_shield_piercing_bonus
                    - attacker_base_piercing_reduction)
                    .max(0.0)
                    * hostile_counter_piercing_factor;
                let acc_multiplier = (1.0
                    + counter_pierce_bonus_fraction
                    + defender_base_piercing_bonus
                    + defender_base_accuracy_bonus
                    - attacker_base_piercing_reduction)
                    .max(0.0)
                    * hostile_counter_piercing_factor;
                AttackerStats {
                    armor_piercing: opponent.armor_piercing * ap_multiplier,
                    shield_piercing: opponent.shield_piercing * sp_multiplier,
                    accuracy: opponent.accuracy * acc_multiplier,
                }
            };
            // Morale increases the three raw piercing stats, before their
            // ratios enter the mitigation curve.
            let opponent = if st.defender_morale_rounds_remaining > 0 {
                apply_morale_piercing(opponent)
            } else {
                opponent
            };
            let breakdown = mitigation_memo.breakdown(
                weapon_index,
                st.defender_morale_rounds_remaining > 0,
                stats,
                opponent,
                params.ship_type,
                params.mystery_mitigation_factor,
            );
            let mitigation = breakdown.raw_mitigation.clamp(params.floor, params.ceiling);
            // Raw piercing has already been applied to the component ratios.
            // Adding a second synthetic damage-through term double-counts it:
            // independently captured inbound hits partition raw damage into
            // mitigation, apex, hull and shield without that extra term.
            (stats, breakdown, mitigation, 0.0)
        });
    let eff_player_mitigation = if let Some((_, _, mitigation, _)) = raw_stat_mitigation {
        // Flat legacy damage reductions stay separate from the raw defense curve.
        let (_, _, c_dodge) = attacker_ship_type.coefficients();
        (mitigation
            + attacker.damage_reduction
            + attacker_mitigation_additive
            + c_dodge * attacker_dodge_bonus)
            .clamp(0.0, 1.0)
    } else {
        let (c_armor, c_shield, c_dodge) = attacker_ship_type.coefficients();
        let component_sum = c_armor * (attacker.armor + osr_defense_armor_add)
            + c_shield * (attacker.shield_deflection + osr_defense_shield_deflection_add)
            + c_dodge * (attacker.dodge + attacker_dodge_bonus + osr_defense_dodge_add)
            + attacker.damage_reduction;
        let base = if component_sum > 0.0 {
            component_sum
        } else {
            attacker.mitigation + attacker_dodge_bonus * c_dodge
        };
        (base + attacker_mitigation_additive).clamp(0.0, 1.0)
    };
    let counter_mitigation_mult = (1.0 - eff_player_mitigation).max(0.0);

    // Static hostile buffs for this weapon sub-round. Each shot starts from these sums (see
    // `shot_channels` below), so officer `Proc*` rolls do not accumulate across hits.
    let mut defender_phase_effects = EffectAccumulator::default();
    let defender_has_filtered_effects = !defender_combat_begin_filtered.is_empty()
        || !defender_round_start_filtered.is_empty()
        || !defender_attack_filtered.is_empty()
        || !defender_defense_filtered.is_empty();
    // Counter-fire batching may precompute crit/proc rolls before applying hit damage. Keep the
    // scalar ordering whenever any seat can observe or mutate per-hit combat state; this makes an
    // untraced Monte Carlo trial agree with its traced replay. Pure counter damage remains eligible
    // for the SIMD arithmetic kernel.
    let use_simd_counter_damage = use_experimental_simd_damage_after_apex_base
        && !is_polaron_weapon
        && !defender_has_filtered_effects
        && defender_shield_break_carry.is_empty()
        && receive_damage_effects.is_empty()
        && self_shield_break_effects.is_empty()
        && hull_breach_effects.is_empty()
        && st.defender_on_hit_stack_entries.is_empty();

    // Crew-derived CDR for this round (per-round sum of active seats, already
    // clamped to [0, 0.95] inside the resolver — see PR #188). Evaluate on the
    // live attacker `combat_ctx` so post-proc status gates (e.g. NS HB Crit Damage
    // Reduction `DefenderHullBreach`, Morale-gated CDR) see this round's active states.
    let hostile_crit_reduction = if attacker_has_hostile_crit_damage_reduction {
        hostile_crit_damage_reduction_active_at_round(attacker_crew, combat_ctx, round_index)
    } else {
        ActiveHostileCritReduction::default()
    };
    // Combat-begin enemy crit-chance debuffs affect only counter-fire. Their
    // conditions (including finite round range) are evaluated on the player's
    // combat context, rather than the opponent's swapped context.
    let hostile_crit_chance_reduction: f64 = if attacker_has_hostile_crit_chance_reduction {
        attacker_crew
            .seats
            .iter()
            .filter(|seat| seat.ability.timing == TimingWindow::CombatBegin)
            .filter(|seat| {
                seat.ability
                    .condition
                    .as_ref()
                    .is_none_or(|condition| condition.evaluate(combat_ctx))
            })
            .filter_map(|seat| {
                match scale_effect(seat.ability.effect, st.assimilated_rounds_remaining > 0) {
                    AbilityEffect::HostileCritChanceReduction(value) => Some(value.max(0.0)),
                    _ => None,
                }
            })
            .sum()
    } else {
        0.0
    };
    if !defender_combat_begin_filtered.is_empty() {
        defender_phase_effects.add_effects(
            TimingWindow::CombatBegin,
            defender_combat_begin_filtered.iter(),
            defender_weapon_attack,
            false,
            round_index,
        );
    }
    if !defender_round_start_filtered.is_empty() {
        defender_phase_effects.add_effects(
            TimingWindow::RoundStart,
            defender_round_start_filtered.iter(),
            defender_weapon_attack,
            false,
            round_index,
        );
    }
    if !defender_shield_break_carry.is_empty() {
        defender_phase_effects.add_effects(
            TimingWindow::ShieldBreak,
            defender_shield_break_carry
                .iter()
                .map(|&idx| &defender_shield_break_effects[idx]),
            defender_weapon_attack,
            false,
            round_index,
        );
    }
    if !defender_attack_filtered.is_empty() {
        defender_phase_effects.add_effects(
            TimingWindow::AttackPhase,
            defender_attack_filtered.iter(),
            defender_weapon_attack,
            false,
            round_index,
        );
    }
    if !defender_defense_filtered.is_empty() {
        defender_phase_effects.add_effects(
            TimingWindow::DefensePhase,
            defender_defense_filtered.iter(),
            defender_weapon_attack,
            false,
            round_index,
        );
    }

    if defender_has_kemocite {
        let kemocite_bonus =
            hostile_kemocite_attack_multiplier_bonus(defender_crew, st.defender_kemocite_stacks);
        if kemocite_bonus > 0.0 {
            defender_phase_effects.add_effect(
                TimingWindow::AttackPhase,
                AbilityEffect::AttackMultiplier(kemocite_bonus),
                defender_weapon_attack,
                round_index,
                Some(("hostile_kemocite", None)),
            );
        }
    }
    if is_polaron_weapon && defender_polaron_damage_bonus > 0.0 {
        defender_phase_effects.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(defender_polaron_damage_bonus),
            defender_weapon_attack,
            round_index,
            Some(("hostile_polaron_weaponry", None)),
        );
    }
    if !is_polaron_weapon && counter_opponent_weapon_damage_reduction > 0.0 {
        defender_phase_effects.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(-counter_opponent_weapon_damage_reduction),
            defender_weapon_attack,
            round_index,
            Some(("opponent_weapon_damage_reduction", None)),
        );
    }
    if defender_reactive_weapon_damage_bonus > 0.0 {
        defender_phase_effects.add_effect(
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(defender_reactive_weapon_damage_bonus),
            defender_weapon_attack,
            round_index,
            Some(("reactive_damage_taken", None)),
        );
    }
    if defender_reactive_crit_chance_bonus > 0.0 {
        defender_phase_effects.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::CritChanceBonus(defender_reactive_crit_chance_bonus),
            defender_weapon_attack,
            round_index,
            Some(("reactive_damage_taken", None)),
        );
    }
    if defender_reactive_base_crit_damage_bonus > 0.0 {
        defender_phase_effects.add_effect(
            TimingWindow::AttackPhase,
            AbilityEffect::BaseCritDamageBonus(defender_reactive_base_crit_damage_bonus),
            defender_weapon_attack,
            round_index,
            Some(("reactive_damage_taken", None)),
        );
    }

    let mut counter_hull_damage_this_subround = false;

    // Player apex barrier = flat stat (profile / component sources) + condition-filtered
    // crew seats (officer / ship hull / research ApexBarrierBonus, e.g. Athena's Valor
    // gated on Venari Ral defenders), scaled by any reactive ApexBarrierMultiplierBonus
    // (e.g. Mirror Uhura).
    let mut counter_apex_barrier = if attacker_has_apex_barrier_bonus {
        (attacker.apex_barrier
            + crate::combat::abilities::attacker_apex_barrier_bonus_active(
                attacker_crew,
                combat_ctx,
            ))
        .max(0.0)
    } else {
        attacker.apex_barrier.max(0.0)
    };
    if counter_apex_barrier_flat_bonus != 0.0 {
        counter_apex_barrier = (counter_apex_barrier + counter_apex_barrier_flat_bonus).max(0.0);
    }
    if counter_apex_barrier_multiplier_bonus > 0.0 {
        counter_apex_barrier *= 1.0 + counter_apex_barrier_multiplier_bonus;
    }
    let counter_apex_factor =
        compute_apex_damage_factor(defender.apex_shred.max(0.0), counter_apex_barrier);

    let mut counter_simd_damage_batch = [0.0_f64; 4];
    let mut counter_simd_isolytic_batch = [0.0_f64; 4];
    let mut counter_simd_shield_mit_batch = [0.0_f64; 4];
    let mut counter_simd_after_apex_batch = [0.0_f64; 4];
    let mut counter_simd_batch_len = 0;

    let counter_crit_damage_bonus = if st.defender_damage_taken_crit_stacks.is_empty() {
        0.0
    } else {
        damage_taken_crit_total(&st.defender_damage_taken_crit_stacks, false)
    };
    let counter_crit_damage_reduction = if st.attacker_damage_taken_crit_stacks.is_empty() {
        0.0
    } else {
        damage_taken_crit_total(&st.attacker_damage_taken_crit_stacks, true)
    };
    let volley_channels = defender_phase_effects.shot_channels();
    for hit_index in 0..def_effective_shots {
        if hit_index > 0 && st.total_attacker_hull_damage >= attacker.hull_health {
            break;
        }
        trace.record_if(|| {
            let (c_armor, c_shield, c_dodge) = attacker_ship_type.coefficients();
            let dodge_mitigation = attacker_dodge_bonus * c_dodge;
            CombatEvent {
                event_type: "mitigation_calc".to_string(),
                round_index,
                phase: "counter".to_string(),
                source: EventSource {
                    hostile_ability_id: Some(format!("{}_counter_mitigation", defender.id)),
                    ..EventSource::default()
                },
                weapon_index: Some(weapon_index as u32),
                values: {
                    let mut values = Map::from_iter([
                        (
                            "mitigation".to_string(),
                            Value::from(round_f64(eff_player_mitigation)),
                        ),
                        (
                            "multiplier".to_string(),
                            Value::from(round_f64(counter_mitigation_mult)),
                        ),
                        (
                            "base_mitigation".to_string(),
                            Value::from(round_f64(attacker.mitigation)),
                        ),
                        (
                            "armor_component".to_string(),
                            Value::from(round_f64(c_armor * attacker.armor)),
                        ),
                        (
                            "shield_deflection_component".to_string(),
                            Value::from(round_f64(c_shield * attacker.shield_deflection)),
                        ),
                        (
                            "dodge_component".to_string(),
                            Value::from(round_f64(
                                c_dodge * (attacker.dodge + attacker_dodge_bonus),
                            )),
                        ),
                        (
                            "damage_reduction".to_string(),
                            Value::from(round_f64(attacker.damage_reduction)),
                        ),
                        (
                            "mitigation_additive_bonus".to_string(),
                            Value::from(round_f64(attacker_mitigation_additive)),
                        ),
                        (
                            "dodge_bonus".to_string(),
                            Value::from(round_f64(attacker_dodge_bonus)),
                        ),
                        (
                            "dodge_coefficient".to_string(),
                            Value::from(round_f64(c_dodge)),
                        ),
                        (
                            "dodge_mitigation_bonus".to_string(),
                            Value::from(round_f64(dodge_mitigation)),
                        ),
                    ]);
                    values.insert(
                        "base_mitigation_stats_bonus".into(),
                        Value::from(round_f64(attacker_base_mitigation_bonus)),
                    );
                    values.insert(
                        "base_mitigation_stats_applied".into(),
                        Value::Bool(
                            raw_stat_mitigation.is_some() && attacker_base_mitigation_bonus != 0.0,
                        ),
                    );
                    values.insert(
                        "raw_mitigation_stats_applied".into(),
                        Value::Bool(raw_stat_mitigation.is_some()),
                    );
                    values.insert(
                        "raw_piercing_bonus_fraction".into(),
                        Value::from(counter_pierce_bonus_fraction),
                    );
                    values.insert(
                        "raw_piercing_reduction_fraction".into(),
                        Value::from(attacker_base_piercing_reduction),
                    );
                    if let Some((stats, breakdown, mitigation, pierce)) = raw_stat_mitigation {
                        // Replay comparisons can have observational intervals narrower than
                        // the stable six-decimal trace display. Preserve the calculated
                        // value separately without changing legacy fields or combat math.
                        values.insert(
                            "base_stat_mitigation_unrounded".into(),
                            Value::from(mitigation),
                        );
                        for (key, value) in [
                            ("effective_armor", stats.armor),
                            ("effective_shield_deflection", stats.shield_deflection),
                            ("effective_dodge", stats.dodge),
                            ("armor_component", breakdown.weighted_armor),
                            ("shield_deflection_component", breakdown.weighted_shield),
                            ("dodge_component", breakdown.weighted_dodge),
                            ("base_stat_mitigation", mitigation),
                            ("base_stat_pierce", pierce),
                        ] {
                            values.insert(key.into(), Value::from(round_f64(value)));
                        }
                    }
                    values
                },
            }
        });
        if !defender_attack_filtered.is_empty() {
            let defender_attack_phase_assimilated = st.defender_assimilated_rounds_remaining > 0;
            roll_assimilated_extensions_from_effects(
                &mut RoundPhaseCtx {
                    trace: &mut *trace,
                    rng: &mut *rng,
                    round_index,
                },
                defender_attack_filtered.iter(),
                defender_attack_phase_assimilated,
                "attack",
                &defender.id,
                &mut st.assimilated_rounds_remaining,
            );
        }

        defender_phase_effects.restore_shot_channels(&volley_channels);

        // Rising Fire / Critical Breach / Shield Disruptors: sum live stacks before this hit so
        // a stack earned on hit N affects hit N+1 of the same round ("prior events only").
        let (on_hit_crit_chance_sum, on_hit_weapon_damage_sum, on_hit_shield_mitigation_sum) =
            if st.defender_on_hit_stack_entries.is_empty() {
                (0.0, 0.0, 0.0)
            } else {
                sum_defender_on_hit_stacks(&st.defender_on_hit_stack_entries)
            };
        if on_hit_crit_chance_sum > 0.0 {
            defender_phase_effects.add_effect(
                TimingWindow::AttackPhase,
                AbilityEffect::CritChanceBonus(on_hit_crit_chance_sum),
                defender_weapon_attack,
                round_index,
                Some(("defender_on_hit_crit_chance", None)),
            );
        }
        if on_hit_weapon_damage_sum > 0.0 {
            defender_phase_effects.add_effect(
                TimingWindow::CombatBegin,
                AbilityEffect::AttackMultiplier(on_hit_weapon_damage_sum),
                defender_weapon_attack,
                round_index,
                Some(("defender_on_hit_weapon_damage", None)),
            );
        }

        // Per-shot `Proc*` (mirrors outbound per-shot weapon intrinsic proc: fresh rolls).
        if defender_has_filtered_effects {
            let (proc_pre_attack_multiplier, proc_pre_attack_pierce_bonus) =
                accumulate_proc_attack_effects(
                    defender_combat_begin_filtered
                        .iter()
                        .chain(defender_round_start_filtered.iter())
                        .chain(defender_attack_filtered.iter())
                        .chain(defender_defense_filtered.iter()),
                    &mut *rng,
                );

            defender_phase_effects.add_effect(
                TimingWindow::CombatBegin,
                AbilityEffect::AttackMultiplier(proc_pre_attack_multiplier - 1.0),
                defender_weapon_attack,
                round_index,
                None,
            );
            defender_phase_effects.add_effect(
                TimingWindow::CombatBegin,
                AbilityEffect::PierceBonus(proc_pre_attack_pierce_bonus),
                defender_weapon_attack,
                round_index,
                None,
            );
        }

        let mut counter_pierce = crate::combat::abilities::defender_morale_adjusted_pierce(
            raw_stat_mitigation
                .map(|(_, _, _, pierce)| pierce)
                .unwrap_or_else(|| defender.weapon_pierce(weapon_index))
                + defender_phase_effects.pre_attack_pierce_bonus(),
            st.defender_morale_rounds_remaining > 0,
        );
        // Raw contexts apply the ship debuff and hostile bonus in the mitigation curve.
        if raw_stat_mitigation.is_none() {
            counter_pierce *= hostile_counter_piercing_factor;
            if counter_pierce_bonus_fraction > 0.0 {
                counter_pierce *= 1.0 + counter_pierce_bonus_fraction;
            }
        }
        // Polaron Weapons ∃ completely bypass Standard Mitigation, Apex Barrier, Critical
        // Mitigation, and Shields.
        let counter_damage_through = if is_polaron_weapon {
            1.0
        } else {
            compute_damage_through_factor(
                counter_mitigation_mult,
                counter_pierce,
                defender_phase_effects.defense_mitigation_bonus(),
            )
        };
        let attacker_hull_breach_active_for_crit = st.attacker_hull_breach_rounds > 0;
        // Existing multiplicative counter-fire reduction is applied below.
        // Native damage-taken reductions subtract from the crit bonus before the floor.
        let counter_additive_crit_reduction = if is_polaron_weapon {
            0.0
        } else {
            counter_crit_damage_reduction + hostile_crit_reduction.additive_points
        };
        let def_crit = resolve_vehicle_weapon_crit(
            defender.weapon_crit_chance(weapon_index),
            defender_phase_effects.crit_chance_bonus()
                - hostile_crit_chance_reduction
                - counter_reactive_crit_chance_reduction,
            defender.weapon_crit_multiplier(weapon_index)
                + defender_phase_effects.base_crit_damage_bonus()
                + counter_crit_damage_bonus,
            defender_phase_effects.crit_damage_multiplier(),
            0.0,
            counter_additive_crit_reduction,
            0.0,
            defender.crit_damage_floor,
            attacker_hull_breach_active_for_crit,
            &mut *rng,
        );
        let def_is_crit = def_crit.is_crit;
        if def_is_crit {
            *counter_crit_hit_this_subround = true;
        }
        let mut def_crit_mult = def_crit.multiplier;
        // Hostile crit-damage reduction (U.S.S. Crozier "Gunboat Diplomacy", Borg
        // Operating Table tech, profile `player_crit_damage_reduction`, …) applies before
        // hostile crit-damage floor; Polaron Weapons bypass crit reduction & Critical Mitigation.
        if def_is_crit && !is_polaron_weapon && hostile_crit_reduction.multiplicative_fraction > 0.0
        {
            def_crit_mult *= (1.0 - hostile_crit_reduction.multiplicative_fraction).max(0.05);
        }
        if def_is_crit && defender.crit_damage_floor > 0.0 {
            // Hostile critical-damage floors are modeled as protection against player CDR:
            // reduction first, floor second, hull-breach amplification last.
            let hb = if attacker_hull_breach_active_for_crit {
                HULL_BREACH_CRIT_BONUS
            } else {
                1.0
            };
            def_crit_mult = def_crit_mult.max(defender.crit_damage_floor * hb);
        }
        // True Critical Mitigation (Remote Campus, Toryn, ...) applies AFTER crit damage floor
        // and Hull Breach; bypassed by Polaron weapons.
        if def_is_crit && !is_polaron_weapon {
            let cm_red = hostile_crit_reduction.crit_mitigation_reduction();
            if cm_red > 0.0 {
                def_crit_mult *= (1.0 - cm_red).max(0.05);
            }
        }
        trace.record_if(|| CombatEvent {
            event_type: "crit_resolution".to_string(),
            round_index,
            phase: "counter".to_string(),
            source: EventSource {
                hostile_ability_id: Some(format!("{}_counter_crit", defender.id)),
                ..EventSource::default()
            },
            weapon_index: Some(weapon_index as u32),
            values: Map::from_iter([
                ("roll".to_string(), Value::from(round_f64(def_crit.roll))),
                ("is_crit".to_string(), Value::Bool(def_is_crit)),
                ("multiplier".to_string(), Value::from(def_crit_mult)),
                (
                    "effective_crit_chance".to_string(),
                    Value::from(round_f64(def_crit.effective_crit_chance)),
                ),
                (
                    "hull_breach_active".to_string(),
                    Value::Bool(attacker_hull_breach_active_for_crit),
                ),
            ]),
        });
        let def_w_proc = defender.weapon_proc_chance(weapon_index);
        let (def_did_proc, _def_proc_roll) = roll_weapon_intrinsic_proc(def_w_proc, &mut *rng);
        let def_proc_mult = if def_did_proc {
            defender.weapon_proc_multiplier(weapon_index)
        } else {
            1.0
        };
        let def_g_galaxy = defender_phase_effects.galaxy_additive_weapon_frac();
        let def_p_prof = config.defender_profile_weapon_damage_fraction;
        let def_galaxy_dilution =
            if def_g_galaxy > 0.0 && def_g_galaxy.is_finite() && (1.0 + def_p_prof) > 1e-12 {
                1.0 + def_g_galaxy / (1.0 + def_p_prof)
            } else {
                1.0
            };
        let counter_effective_attack = defender_weapon_attack
            * defender_phase_effects.pre_attack_multiplier()
            * def_galaxy_dilution;
        let counter_unmitigated_weapon_damage =
            counter_effective_attack * def_crit_mult * def_proc_mult;
        let counter_base_damage = counter_unmitigated_weapon_damage * counter_damage_through;
        defender_phase_effects.set_pre_attack_damage_base(counter_base_damage);
        let counter_pre_attack_damage = defender_phase_effects.composed_pre_attack_damage();
        let counter_after_attack_phase =
            defender_phase_effects.compose_attack_phase_damage(counter_pre_attack_damage);
        // Attacker CombatBegin / RoundStart / DefensePhase isolytic defense (e.g. Mara Dalen
        // bridge, DTI Temporal Device) reduces isolytic taken on counter-fire. Never add
        // `defender_phase_effects.composed_isolytic_defense_bonus()` here — that is the
        // *defender's* own isolytic defense, not the attacker's.
        let attacker_iso_def_bonus = phase_effects.composed_isolytic_defense_bonus();
        let counter_unmitigated_after_attack_phase = defender_phase_effects
            .compose_unmitigated_weapon_damage(counter_unmitigated_weapon_damage);
        let counter_iso_taken = compute_isolytic_taken(
            counter_unmitigated_after_attack_phase,
            (defender.isolytic_damage + defender_phase_effects.composed_isolytic_damage_bonus()
                - attacker_hostile_isolytic_damage_reduction)
                .max(0.0),
            (attacker.isolytic_defense + attacker_iso_def_bonus).max(0.0),
            defender_phase_effects
                .composed_isolytic_cascade_damage_bonus()
                .max(0.0),
        );
        if use_simd_counter_damage {
            let att_mit_for_batch = effective_counter_incoming_shield_mitigation(
                attacker.shield_mitigation,
                config,
                round_index,
                phase_effects.composed_attacker_shield_mitigation_bonus()
                    + defender_opponent_shield_mitigation_bonus,
                on_hit_shield_mitigation_sum,
                defender_phase_effects.composed_shield_mitigation_bypass(),
                attacker_shield_mitigation_forced_zero,
            );
            counter_simd_damage_batch[counter_simd_batch_len] = counter_after_attack_phase;
            counter_simd_isolytic_batch[counter_simd_batch_len] = counter_iso_taken;
            counter_simd_shield_mit_batch[counter_simd_batch_len] = att_mit_for_batch;
            counter_simd_batch_len += 1;

            let flush_batch = counter_simd_batch_len == 4 || hit_index + 1 == def_effective_shots;
            if flush_batch {
                let _ = compute_damage_after_apex_batch(
                    &counter_simd_damage_batch[..counter_simd_batch_len],
                    &counter_simd_isolytic_batch[..counter_simd_batch_len],
                    counter_apex_factor,
                    false,
                    &mut counter_simd_after_apex_batch[..counter_simd_batch_len],
                );
                for lane in 0..counter_simd_batch_len {
                    if lane > 0 && st.total_attacker_hull_damage >= attacker.hull_health {
                        break;
                    }
                    let lane_mit = if st.attacker_shield_remaining > 0.0 {
                        counter_simd_shield_mit_batch[lane]
                    } else {
                        0.0
                    };
                    let (att_actual_shield_damage, att_hull_damage_this_round) =
                        apply_shield_hull_split(
                            counter_simd_after_apex_batch[lane],
                            lane_mit,
                            st.attacker_shield_remaining,
                        );
                    st.attacker_shield_remaining =
                        (st.attacker_shield_remaining - att_actual_shield_damage).max(0.0);
                    st.total_attacker_hull_damage += att_hull_damage_this_round;
                    st.attacker_hull_gross_damage_this_round += att_hull_damage_this_round;
                    st.attacker_shield_gross_damage_this_round += att_actual_shield_damage;
                    if att_hull_damage_this_round > 0.0 {
                        counter_hull_damage_this_subround = true;
                    }
                }
                counter_simd_batch_len = 0;
            }
            continue;
        }

        // Polaron Weapons ∃ bypass Apex Barrier and Shields, mitigated only by Polaron Mitigation ∃
        // (`1 / (1 + effective_pm / 50_000)` where `effective_pm = flat * (1 + multiplier)`).
        let (shieldable_damage, direct_hull_damage) = if is_polaron_weapon {
            let base_pm = phase_effects.composed_polaron_mitigation().max(0.0);
            let pm_mult = phase_effects
                .composed_polaron_mitigation_multiplier()
                .max(0.0);
            let effective_pm = base_pm * (1.0 + pm_mult);
            (
                counter_iso_taken * counter_apex_factor,
                counter_after_attack_phase * infusion_or_polaron_damage_factor(effective_pm),
            )
        } else {
            let share = defender_phase_effects.infusion_damage_share();
            let infusion = if share > 0.0 {
                counter_unmitigated_after_attack_phase
                    * share
                    * infusion_or_polaron_damage_factor(
                        phase_effects.composed_infusion_mitigation(),
                    )
                    * counter_apex_factor
            } else {
                0.0
            };
            (
                (counter_after_attack_phase + counter_iso_taken) * counter_apex_factor,
                infusion,
            )
        };
        let att_shield_mitigation = if st.attacker_shield_remaining > 0.0 {
            effective_counter_incoming_shield_mitigation(
                attacker.shield_mitigation,
                config,
                round_index,
                phase_effects.composed_attacker_shield_mitigation_bonus()
                    + defender_opponent_shield_mitigation_bonus,
                on_hit_shield_mitigation_sum,
                defender_phase_effects.composed_shield_mitigation_bypass(),
                attacker_shield_mitigation_forced_zero,
            )
        } else {
            0.0
        };
        let att_shield_before_counter = st.attacker_shield_remaining;
        let (att_actual_shield_damage, hull_from_pool) = apply_shield_hull_split(
            shieldable_damage,
            att_shield_mitigation,
            st.attacker_shield_remaining,
        );
        let att_hull_damage_this_round = hull_from_pool + direct_hull_damage;
        st.attacker_shield_remaining =
            (st.attacker_shield_remaining - att_actual_shield_damage).max(0.0);
        st.total_attacker_hull_damage += att_hull_damage_this_round;
        st.attacker_hull_gross_damage_this_round += att_hull_damage_this_round;
        st.attacker_shield_gross_damage_this_round += att_actual_shield_damage;

        if att_hull_damage_this_round > 0.0
            && (!defender_attack_filtered.is_empty() || !defender_defense_filtered.is_empty())
        {
            for effect in defender_attack_filtered
                .iter()
                .chain(defender_defense_filtered.iter())
            {
                let effective_effect = scale_effect(effect.effect, false);
                if let AbilityEffect::HullBreach {
                    chance,
                    duration_rounds,
                    requires_critical,
                } = effective_effect
                {
                    if requires_critical && !def_is_crit {
                        continue;
                    }
                    let hull_breach_roll = (rng.next_u64() as f64) / (u64::MAX as f64);
                    let triggered = hull_breach_roll < chance.clamp(0.0, 1.0);
                    let breach_before = st.attacker_hull_breach_rounds;
                    if triggered {
                        st.attacker_hull_breach_rounds =
                            st.attacker_hull_breach_rounds.max(duration_rounds.max(1));
                    }
                    if breach_before == 0
                        && st.attacker_hull_breach_rounds > 0
                        && !hull_breach_effects.is_empty()
                    {
                        copy_ctx_dynamic(aux_ctx, combat_ctx);
                        aux_ctx.attacker_hull_pct = 1.0
                            - (st.total_attacker_hull_damage / attacker.hull_health.max(0.0))
                                .min(1.0);
                        aux_ctx.attacker_shield_pct = if attacker.shield_health > 0.0 {
                            st.attacker_shield_remaining / attacker.shield_health
                        } else {
                            0.0
                        };
                        apply_hull_breach_timing_window(
                            &mut RoundPhaseCtx {
                                trace: &mut *trace,
                                rng: &mut *rng,
                                round_index,
                            },
                            HullBreachSide::Attacker,
                            attacker,
                            hull_breach_effects,
                            aux_ctx,
                            st.assimilated_rounds_remaining > 0,
                            defender_weapon_attack,
                            &mut *phase_effects_round,
                            &mut st.defender_burning_rounds,
                        );
                    }
                    trace.record_if(|| CombatEvent {
                        event_type: "hull_breach_trigger".to_string(),
                        round_index,
                        phase: "counter".to_string(),
                        source: EventSource {
                            hostile_ability_id: Some(format!(
                                "{}_counter_hull_breach",
                                defender.id
                            )),
                            ..EventSource::default()
                        },
                        weapon_index: Some(weapon_index as u32),
                        values: Map::from_iter([
                            ("roll".to_string(), Value::from(round_f64(hull_breach_roll))),
                            ("triggered".to_string(), Value::Bool(triggered)),
                            ("chance".to_string(), Value::from(round_f64(chance))),
                            ("duration_rounds".to_string(), Value::from(duration_rounds)),
                            (
                                "requires_critical".to_string(),
                                Value::Bool(requires_critical),
                            ),
                            ("target".to_string(), Value::String("attacker".to_string())),
                            (
                                "ability".to_string(),
                                Value::String(effect.ability_name.clone()),
                            ),
                        ]),
                    });
                }
                roll_burning_triggers(
                    &mut RoundPhaseCtx {
                        trace: &mut *trace,
                        rng: &mut *rng,
                        round_index,
                    },
                    std::slice::from_ref(effect),
                    false,
                    "counter",
                    &defender.id,
                    Some(weapon_index as u32),
                    &mut st.attacker_burning_rounds,
                );
            }
        }

        let attacker_own_shields_broke =
            att_shield_before_counter > 0.0 && st.attacker_shield_remaining <= 0.0;
        if attacker_own_shields_broke && !self_shield_break_effects.is_empty() {
            copy_ctx_dynamic(aux_ctx, combat_ctx);
            aux_ctx.attacker_shield_pct = if attacker.shield_health > 0.0 {
                st.attacker_shield_remaining / attacker.shield_health
            } else {
                0.0
            };
            aux_ctx.attacker_hull_pct =
                1.0 - (st.total_attacker_hull_damage / attacker.hull_health.max(0.0)).min(1.0);
            let self_sb_filtered = filter_effects_mask(self_shield_break_effects, aux_ctx);
            record_ability_activations(
                &mut *trace,
                round_index,
                "self_shield_break",
                attacker,
                self_sb_filtered.iter(),
                attack_phase_assimilated,
            );
            for e in self_sb_filtered.iter() {
                match scale_effect(e.effect, attack_phase_assimilated) {
                    AbilityEffect::ShieldRegen(v) => {
                        st.attacker_shield_remaining =
                            (st.attacker_shield_remaining + v).min(attacker.shield_health.max(0.0));
                    }
                    AbilityEffect::ShieldRegenMaxFraction(f) => {
                        let heal = f * attacker.shield_health.max(0.0);
                        st.attacker_shield_remaining = (st.attacker_shield_remaining + heal)
                            .min(attacker.shield_health.max(0.0));
                    }
                    AbilityEffect::ChanceShieldRegenMaxFraction { chance, fraction } => {
                        let c = chance.clamp(0.0, 1.0);
                        let triggered = if c >= 1.0 {
                            true
                        } else if c <= 0.0 {
                            false
                        } else {
                            ((rng.next_u64() as f64) / (u64::MAX as f64)) < c
                        };
                        if triggered {
                            let heal = fraction * attacker.shield_health.max(0.0);
                            st.attacker_shield_remaining = (st.attacker_shield_remaining + heal)
                                .min(attacker.shield_health.max(0.0));
                        }
                    }
                    AbilityEffect::HullRegen(v) => {
                        st.total_attacker_hull_damage =
                            (st.total_attacker_hull_damage - v).max(0.0);
                    }
                    AbilityEffect::HullRegenMaxFraction(f) => {
                        let heal = f * attacker.hull_health.max(0.0);
                        st.total_attacker_hull_damage =
                            (st.total_attacker_hull_damage - heal).max(0.0);
                    }
                    _ => {}
                }
            }
            for (row, effect) in self_sb_filtered.iter_indexed() {
                grant_own_shield_break_effect(
                    st,
                    trace,
                    rng,
                    round_index,
                    &attacker.id,
                    row,
                    effect,
                    attack_phase_assimilated,
                );
            }
            let is_non_regen = |e: &&ActiveAbilityEffect| {
                !matches!(
                    scale_effect(e.effect, attack_phase_assimilated),
                    AbilityEffect::ShieldRegen(_)
                        | AbilityEffect::HullRegen(_)
                        | AbilityEffect::ShieldRegenMaxFraction(_)
                        | AbilityEffect::ChanceShieldRegenMaxFraction { .. }
                        | AbilityEffect::HullRegenMaxFraction(_)
                        | AbilityEffect::HullRegenPrevRoundFraction(_)
                        | AbilityEffect::ShieldRegenPrevRoundFraction(_)
                )
            };
            phase_effects_round.add_effects(
                TimingWindow::SelfShieldBreak,
                self_sb_filtered.iter().filter(is_non_regen),
                weapon_base,
                attack_phase_assimilated,
                round_index,
            );
            roll_burning_triggers(
                &mut RoundPhaseCtx {
                    trace: &mut *trace,
                    rng: &mut *rng,
                    round_index,
                },
                self_sb_filtered.iter().filter(is_non_regen),
                attack_phase_assimilated,
                "self_shield_break",
                &attacker.id,
                None,
                &mut st.defender_burning_rounds,
            );
        }
        if att_hull_damage_this_round > 0.0 {
            counter_hull_damage_this_subround = true;
            if !receive_damage_effects.is_empty() {
                let receive_damage_assimilated = st.assimilated_rounds_remaining > 0;
                copy_ctx_dynamic(aux_ctx, combat_ctx);
                aux_ctx.attacker_hull_pct =
                    1.0 - (st.total_attacker_hull_damage / attacker.hull_health.max(0.0)).min(1.0);
                aux_ctx.attacker_shield_pct = if attacker.shield_health > 0.0 {
                    st.attacker_shield_remaining / attacker.shield_health
                } else {
                    0.0
                };
                let receive_damage_filtered = filter_effects_mask(receive_damage_effects, aux_ctx);
                roll_burning_triggers(
                    &mut RoundPhaseCtx {
                        trace: &mut *trace,
                        rng: &mut *rng,
                        round_index,
                    },
                    receive_damage_filtered.iter(),
                    receive_damage_assimilated,
                    "receive_damage",
                    &attacker.id,
                    None,
                    &mut st.attacker_burning_rounds,
                );
            }
        }

        // Critical Breach / Rising Fire: each weapon hit while the player-state gate holds
        // pushes a stack (hits are guaranteed; Seska convention). Stacks earned here boost
        // subsequent hits this round ("prior events only").
        if defender_has_on_hit_stacks {
            maybe_push_defender_on_hit_stacks(
                st,
                defender_combat_begin_filtered
                    .iter()
                    .chain(defender_round_start_filtered.iter())
                    .chain(defender_attack_filtered.iter())
                    .chain(defender_defense_filtered.iter()),
                round_index,
            );
        }
    }

    if counter_hull_damage_this_subround && !receive_damage_effects.is_empty() {
        copy_ctx_dynamic(aux_ctx, combat_ctx);
        aux_ctx.attacker_hull_pct =
            1.0 - (st.total_attacker_hull_damage / attacker.hull_health.max(0.0)).min(1.0);
        aux_ctx.attacker_shield_pct = if attacker.shield_health > 0.0 {
            st.attacker_shield_remaining / attacker.shield_health
        } else {
            0.0
        };
        let receive_damage_filtered = filter_effects_mask(receive_damage_effects, aux_ctx);
        record_ability_activations(
            &mut *trace,
            round_index,
            "receive_damage",
            attacker,
            receive_damage_filtered.iter(),
            st.assimilated_rounds_remaining > 0,
        );
        phase_effects_round.add_effects(
            TimingWindow::ReceiveDamage,
            receive_damage_filtered.iter(),
            defender_weapon_attack,
            st.assimilated_rounds_remaining > 0,
            round_index,
        );
    }

    // Applied after the hit's own reactive effects so an on-hit hull repair cannot undo it. Same
    // accounting as the scheduled round-end lethal: raise cumulative hull damage to at least max HHP.
    if let Some(officer_id) = lethal_on_weapon_hit_officer.filter(|_| def_effective_shots > 0) {
        let max_hull = attacker.hull_health.max(0.0);
        let lethal_damage = (max_hull - st.total_attacker_hull_damage).max(0.0);
        st.total_attacker_hull_damage =
            (st.total_attacker_hull_damage + lethal_damage).max(max_hull);
        st.attacker_hull_gross_damage_this_round += lethal_damage;
        trace.record_if(|| CombatEvent {
            event_type: "hostile_lethal_weapon_hit".to_string(),
            round_index,
            phase: "counter".to_string(),
            source: EventSource {
                hostile_ability_id: Some(format!("{}_bane_of_the_enemy", defender.id)),
                ..EventSource::default()
            },
            weapon_index: Some(weapon_index as u32),
            values: Map::from_iter([
                (
                    "forbidden_officer_id".to_string(),
                    Value::String(officer_id.to_string()),
                ),
                (
                    "lethal_hull_damage".to_string(),
                    Value::from(round_f64(lethal_damage)),
                ),
            ]),
        });
    }
}

/// Fixed capacity of the per-weapon on-hit stack tracker. Player ships top out at 5 weapons
/// (hostiles similar); indices past the last slot saturate into it.
const MAX_TRACKED_WEAPON_SLOTS: usize = 8;

/// One active `ShotsBonus` grant: additive `bonus` to B_shots while `round_index <= expires_round`,
/// restricted to weapons matching `scope` (`All` for every pre-weapon-typing effect).
#[derive(Clone, Copy)]
struct ShotsBonusEntry {
    bonus: f64,
    expires_round: u32,
    scope: WeaponTypeScope,
    /// `bonus` counts whole shots per weapon ([`AbilityEffect::TimedFlatShotsBonus`]) instead of a
    /// percentage of the weapon's base shots.
    flat: bool,
}

/// One hostile per-hit stack: additive `bonus` while `round_index <= expires_round`.
/// Expiry matches Seska / shots-bonus: active for `duration_rounds` counting the earn round
/// (`expires_round = round_index + duration_rounds - 1`).
#[derive(Clone, Copy)]
struct DefenderOnHitStackEntry {
    bonus: f64,
    expires_round: u32,
    stat: DefenderOnHitStat,
}

fn sum_defender_on_hit_stacks(entries: &[DefenderOnHitStackEntry]) -> (f64, f64, f64) {
    let mut crit = 0.0;
    let mut weapon = 0.0;
    let mut shield_mitigation = 0.0;
    for e in entries {
        match e.stat {
            DefenderOnHitStat::CritChance => crit += e.bonus,
            DefenderOnHitStat::WeaponDamage => weapon += e.bonus,
            DefenderOnHitStat::ShieldMitigationReduction => shield_mitigation += e.bonus,
        }
    }
    (crit, weapon, shield_mitigation)
}

fn maybe_push_defender_on_hit_stacks<'a, I>(st: &mut CombatRunState, effects: I, round_index: u32)
where
    I: IntoIterator<Item = &'a ActiveAbilityEffect>,
{
    for effect in effects {
        let AbilityEffect::DefenderOnHitStack {
            stat,
            per_hit,
            duration_rounds,
            requires,
        } = effect.effect
        else {
            continue;
        };
        if per_hit <= 0.0 || !per_hit.is_finite() {
            continue;
        }
        let gate_ok = match requires {
            DefenderOnHitGate::Always => true,
            DefenderOnHitGate::AttackerBurning => st.attacker_burning_rounds > 0,
            DefenderOnHitGate::AttackerHullBreach => st.attacker_hull_breach_rounds > 0,
        };
        if !gate_ok {
            continue;
        }
        let expires_round = round_index + duration_rounds.max(1) - 1;
        st.defender_on_hit_stack_entries
            .push(DefenderOnHitStackEntry {
                bonus: per_hit,
                expires_round,
                stat,
            });
    }
}

/// Combat-begin HullBreach seats on defender crew apply to the *player* (Hole Puncher).
fn roll_combat_begin_attacker_hull_breach<'a, I>(
    pc: &mut RoundPhaseCtx<'_>,
    effects: I,
    defender_id: &str,
    attacker_hull_breach_rounds: &mut u32,
) where
    I: IntoIterator<Item = &'a ActiveAbilityEffect>,
{
    for effect in effects {
        if let AbilityEffect::HullBreach {
            chance,
            duration_rounds,
            requires_critical: _,
        } = effect.effect
        {
            let hull_breach_roll = (pc.rng.next_u64() as f64) / (u64::MAX as f64);
            let triggered = hull_breach_roll < chance.clamp(0.0, 1.0);
            if triggered {
                *attacker_hull_breach_rounds =
                    (*attacker_hull_breach_rounds).max(duration_rounds.max(1));
            }
            let round_index = pc.round_index;
            pc.trace.record_if(|| CombatEvent {
                event_type: "hull_breach_trigger".to_string(),
                round_index,
                phase: "combat_begin".to_string(),
                source: EventSource {
                    hostile_ability_id: Some(format!("{defender_id}_combat_begin_hull_breach")),
                    ship_ability_id: Some(effect.ability_name.clone()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: Map::from_iter([
                    ("roll".to_string(), Value::from(round_f64(hull_breach_roll))),
                    ("triggered".to_string(), Value::Bool(triggered)),
                    ("chance".to_string(), Value::from(round_f64(chance))),
                    ("duration_rounds".to_string(), Value::from(duration_rounds)),
                    ("target".to_string(), Value::String("attacker".to_string())),
                ]),
            });
        }
    }
}

/// Per-round B_shots sums bucketed by weapon-type scope. Built once per round from the pruned
/// entry list; [`Self::for_weapon`] selects the sum applicable to one weapon's damage type.
/// Untyped ([`WeaponType::Unknown`]) weapons receive every bucket (lenient matching).
#[derive(Clone, Copy, Default)]
struct ShotsBonusSums {
    all: f64,
    kinetic_only: f64,
    energy_only: f64,
}

impl ShotsBonusSums {
    #[inline]
    fn add(&mut self, scope: WeaponTypeScope, val: f64) {
        if !val.is_finite() || val == 0.0 {
            return;
        }
        match scope {
            WeaponTypeScope::All => self.all += val,
            WeaponTypeScope::KineticOnly => self.kinetic_only += val,
            WeaponTypeScope::EnergyOnly => self.energy_only += val,
        }
    }

    /// Sums the percentage grants (`flat == false`) or the whole-shot grants (`flat == true`).
    fn from_entries(entries: &[ShotsBonusEntry], flat: bool) -> Self {
        let mut sums = Self::default();
        for e in entries.iter().filter(|e| e.flat == flat) {
            match e.scope {
                WeaponTypeScope::All => sums.all += e.bonus,
                WeaponTypeScope::KineticOnly => sums.kinetic_only += e.bonus,
                WeaponTypeScope::EnergyOnly => sums.energy_only += e.bonus,
            }
        }
        sums
    }

    #[inline]
    fn for_weapon(self, weapon_type: WeaponType) -> f64 {
        let mut total = self.all;
        if WeaponTypeScope::KineticOnly.matches(weapon_type) {
            total += self.kinetic_only;
        }
        if WeaponTypeScope::EnergyOnly.matches(weapon_type) {
            total += self.energy_only;
        }
        total
    }
}

/// Copyable entry for an independent successful-volley `OnHitTimedBonus` grant.
/// References its source row in `setup.attack_phase_effects[source_idx]` so granting a timed
/// bonus performs zero heap allocations and zero `String` clones.
#[derive(Clone, Copy)]
struct OnHitTimedBonusEntry {
    expires_round: u32,
    weapon_scope: WeaponTypeScope,
    crit_chance: f64,
    cascade_damage: f64,
    source_idx: usize,
}

/// The per-fight **mutable running state** threaded through `simulate_combat_from_setup` and its
/// phase helpers: cumulative damage, remaining shields, and the per-side status-duration counters.
struct DamageTakenCritStack {
    expires_round: u32,
    amount: f64,
    reduce_opponent: bool,
}

struct TimedCritChanceReduction {
    seat_idx: usize,
    expires_round: u32,
    reduction: f64,
}

fn resolve_defender_round_base_defense_and_pierce(
    combat_begin_effects: &[ActiveAbilityEffect],
    round_start_effects: &[ActiveAbilityEffect],
    def_persp_ctx: &CombatContext,
    assimilated: bool,
    cum_pierce: &mut f64,
    cum_accuracy: &mut f64,
    cum_def_red: &mut f64,
) -> (f64, f64, f64, f64, f64, f64) {
    let mut pierce_bonus = 0.0_f64;
    let mut ap_bonus = 0.0_f64;
    let mut sp_bonus = 0.0_f64;
    let mut acc_bonus = 0.0_f64;
    let mut def_red = 0.0_f64;
    let mut ap_red = 0.0_f64;
    for effect in combat_begin_effects
        .iter()
        .chain(round_start_effects.iter())
    {
        if effect
            .condition
            .as_ref()
            .is_some_and(|c| !c.evaluate(def_persp_ctx))
        {
            continue;
        }
        match scale_active_effect(effect, assimilated) {
            AbilityEffect::BasePiercingStatsBonus(v) => pierce_bonus += v,
            AbilityEffect::BaseArmorPiercingBonus(v) => ap_bonus += v,
            AbilityEffect::BaseShieldPiercingBonus(v) => sp_bonus += v,
            AbilityEffect::BaseAccuracyBonus(v) => acc_bonus += v,
            AbilityEffect::CumulativeBasePiercingStatsBonus(v) => *cum_pierce += v,
            AbilityEffect::CumulativeBaseAccuracyBonus(v) => *cum_accuracy += v,
            AbilityEffect::HostileBaseDefenseStatsReduction(v) => def_red += v,
            AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(v) => *cum_def_red += v,
            AbilityEffect::HostileBaseArmorPiercingReduction(v) => ap_red += v,
            _ => {}
        }
    }
    (
        pierce_bonus + *cum_pierce,
        ap_bonus,
        sp_bonus,
        acc_bonus + *cum_accuracy,
        def_red + *cum_def_red,
        ap_red,
    )
}

fn update_round_start_timed_crit_reduction(
    crew: &CrewConfiguration,
    ctx: &CombatContext,
    round_index: u32,
    assimilated: bool,
    timed: &mut Vec<TimedCritChanceReduction>,
    cum: &mut f64,
) {
    timed.retain(|entry| entry.expires_round >= round_index);
    for (seat_idx, seat) in crew.seats.iter().enumerate() {
        if seat.ability.timing != TimingWindow::RoundStart {
            continue;
        }
        let AbilityEffect::TimedHostileCritChanceReduction {
            reduction,
            duration_rounds,
            cumulative,
        } = scale_effect(seat.ability.effect, assimilated)
        else {
            continue;
        };
        if seat
            .ability
            .condition
            .as_ref()
            .is_some_and(|c| !c.evaluate(ctx))
        {
            continue;
        }
        if cumulative {
            *cum += reduction.max(0.0);
        } else {
            let expires_round = round_index.saturating_add(duration_rounds.max(1) - 1);
            if let Some(existing) = timed.iter_mut().find(|e| e.seat_idx == seat_idx) {
                existing.expires_round = existing.expires_round.max(expires_round);
                existing.reduction = reduction.max(0.0);
            } else {
                timed.push(TimedCritChanceReduction {
                    seat_idx,
                    expires_round,
                    reduction: reduction.max(0.0),
                });
            }
        }
    }
}

fn active_combat_begin_hostile_crit_chance_reduction(
    crew: &CrewConfiguration,
    ctx: &CombatContext,
    assimilated: bool,
) -> f64 {
    crew.seats
        .iter()
        .filter(|seat| seat.ability.timing == TimingWindow::CombatBegin)
        .filter(|seat| {
            seat.ability
                .condition
                .as_ref()
                .is_none_or(|c| c.evaluate(ctx))
        })
        .filter_map(
            |seat| match scale_effect(seat.ability.effect, assimilated) {
                AbilityEffect::HostileCritChanceReduction(v) => Some(v.max(0.0)),
                _ => None,
            },
        )
        .sum()
}

struct ReactiveDamageTakenStack {
    expires_round: u32,
    kind: ReactiveDamageTakenKind,
    weapon_scope: WeaponTypeScope,
}

#[derive(Default)]
struct ReactiveStackTotals {
    crit_chance: f64,
    base_crit_damage: f64,
    attacker_shield_mitigation: f64,
    base_weapon_damage: f64,
    opp_weapon_damage_reduction: f64,
    opp_crit_chance_reduction: f64,
    apex_barrier_flat: f64,
    apex_barrier_multiplier: f64,
    pre_all_def_add: f64,
    pre_all_pierce_add: f64,
    bridge_officer_defense: f64,
    base_dodge: f64,
}

struct ReactiveDamageTakenEvents {
    took_hull: bool,
    took_shield: bool,
    took_crit: bool,
    /// True on the final sub-round of a round: STFC resolves reactive damage-taken grants
    /// at the boundary of the next sub-turn, so a hit on the last sub-round applies at the
    /// start of `round_index + 1` (preventing 1-round stacks from expiring before ever taking
    /// effect — verified against the 2026-11-26 Vi'Dar + B'Elanna Torres capture).
    is_last_sub_round: bool,
}

fn sum_reactive_stacks(
    stacks: &[ReactiveDamageTakenStack],
    opp_weapon_type: WeaponType,
) -> ReactiveStackTotals {
    let mut out = ReactiveStackTotals::default();
    for s in stacks {
        match s.kind {
            ReactiveDamageTakenKind::CritChanceBonus(v) => out.crit_chance += v,
            ReactiveDamageTakenKind::BaseCritDamageBonus(v) => out.base_crit_damage += v,
            ReactiveDamageTakenKind::AttackerShieldMitigationBonus(v) => {
                out.attacker_shield_mitigation += v
            }
            ReactiveDamageTakenKind::BaseWeaponDamageBonus(v) => out.base_weapon_damage += v,
            ReactiveDamageTakenKind::OpponentWeaponDamageReduction(v) => {
                if s.weapon_scope.matches(opp_weapon_type) {
                    out.opp_weapon_damage_reduction += v;
                }
            }
            ReactiveDamageTakenKind::HostileCritChanceReduction(v) => {
                out.opp_crit_chance_reduction += v
            }
            ReactiveDamageTakenKind::ApexBarrierFlatBonus(v) => out.apex_barrier_flat += v,
            ReactiveDamageTakenKind::ApexBarrierMultiplierBonus(v) => {
                out.apex_barrier_multiplier += v
            }
            ReactiveDamageTakenKind::PreAllAllDefensesAdd(v) => out.pre_all_def_add += v,
            ReactiveDamageTakenKind::PreAllAllPiercingAdd(v) => out.pre_all_pierce_add += v,
            ReactiveDamageTakenKind::BridgeOfficerDefenseFlat(v) => out.bridge_officer_defense += v,
            ReactiveDamageTakenKind::BaseDodgeBonus(v) => out.base_dodge += v,
            ReactiveDamageTakenKind::DrainOpponentShieldFlat(_)
            | ReactiveDamageTakenKind::ApplyDefenderBurning
            | ReactiveDamageTakenKind::ApplyDefenderHullBreach
            | ReactiveDamageTakenKind::ApplyAttackerMorale => {}
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn grant_reactive_damage_taken_stacks<'a, I>(
    stacks: &mut Vec<ReactiveDamageTakenStack>,
    opp_burning_rounds: &mut u32,
    opp_hull_breach_rounds: &mut u32,
    self_morale_rounds: &mut u32,
    opp_shield_remaining: &mut f64,
    trace: &mut TraceCollector,
    rng: &mut Rng,
    round_index: u32,
    combatant: &Combatant,
    effects: I,
    assimilated: bool,
    events: ReactiveDamageTakenEvents,
) where
    I: IntoIterator<Item = &'a ActiveAbilityEffect>,
{
    for effect in effects {
        let AbilityEffect::ReactiveDamageTaken {
            trigger,
            kind,
            chance,
            duration_rounds,
        } = scale_active_effect(effect, assimilated)
        else {
            continue;
        };
        let matched = match trigger {
            DamageTakenTrigger::AnyDamage => events.took_hull || events.took_shield,
            DamageTakenTrigger::HullDamage => events.took_hull,
            DamageTakenTrigger::ShieldDamage => events.took_shield,
            DamageTakenTrigger::CriticalHit => events.took_crit,
        };
        if !matched {
            continue;
        }
        let c = chance.clamp(0.0, 1.0);
        if c < 1.0 {
            let roll = (rng.next_u64() as f64) / (u64::MAX as f64);
            if roll >= c {
                continue;
            }
        }
        match kind {
            ReactiveDamageTakenKind::ApplyDefenderBurning => {
                *opp_burning_rounds = (*opp_burning_rounds).max(duration_rounds.max(1));
            }
            ReactiveDamageTakenKind::ApplyDefenderHullBreach => {
                *opp_hull_breach_rounds = (*opp_hull_breach_rounds).max(duration_rounds.max(1));
            }
            ReactiveDamageTakenKind::ApplyAttackerMorale => {
                *self_morale_rounds = (*self_morale_rounds).max(duration_rounds.max(1));
            }
            ReactiveDamageTakenKind::DrainOpponentShieldFlat(v) => {
                if v.is_finite() && v > 0.0 {
                    *opp_shield_remaining = (*opp_shield_remaining - v).max(0.0);
                }
            }
            _ => {
                let effective_start_round = if events.is_last_sub_round {
                    round_index.saturating_add(1)
                } else {
                    round_index
                };
                let expires_round = if duration_rounds == 0 {
                    u32::MAX
                } else {
                    effective_start_round.saturating_add(duration_rounds - 1)
                };
                stacks.push(ReactiveDamageTakenStack {
                    expires_round,
                    kind,
                    weapon_scope: effect.weapon_scope,
                });
            }
        }
        record_ability_activations(
            trace,
            round_index,
            "after_damage_taken",
            combatant,
            std::slice::from_ref(effect),
            assimilated,
        );
    }
}

fn damage_taken_crit_total(stacks: &[DamageTakenCritStack], reduce_opponent: bool) -> f64 {
    stacks
        .iter()
        .filter(|stack| stack.reduce_opponent == reduce_opponent)
        .map(|stack| stack.amount)
        .sum()
}

fn grant_damage_taken_crit_stacks<'a, I>(
    stacks: &mut Vec<DamageTakenCritStack>,
    trace: &mut TraceCollector,
    round_index: u32,
    combatant: &Combatant,
    effects: I,
    assimilated: bool,
) where
    I: IntoIterator<Item = &'a ActiveAbilityEffect>,
{
    for effect in effects {
        if let AbilityEffect::DamageTakenCritStack {
            amount,
            duration_rounds,
            reduce_opponent,
        } = scale_active_effect(effect, assimilated)
        {
            stacks.push(DamageTakenCritStack {
                expires_round: round_index.saturating_add(duration_rounds.max(1) - 1),
                amount,
                reduce_opponent,
            });
            record_ability_activations(
                trace,
                round_index,
                "after_damage_taken",
                combatant,
                std::slice::from_ref(effect),
                assimilated,
            );
        }
    }
}

/// Bundled into one struct (task 12) so the weapon-block helpers take `&mut CombatRunState` rather
/// than ~20 separate `&mut` primitives. Immutable per-fight constants (`max_att_hull`, the breach
/// per-event rates) and the trace/RNG stay as their own locals.
struct CombatRunState {
    total_hull_damage: f64,
    total_shield_damage: f64,
    total_isolytic_damage: f64,
    defender_shield_remaining: f64,
    attacker_shield_remaining: f64,
    total_attacker_hull_damage: f64,
    attacker_hull_gross_damage_this_round: f64,
    attacker_hull_gross_damage_last_round: f64,
    attacker_shield_gross_damage_this_round: f64,
    attacker_shield_gross_damage_last_round: f64,
    defender_hull_breach_rounds: u32,
    breach_hits: u64,
    breach_crits: u64,
    defender_burning_rounds: u32,
    attacker_hull_breach_rounds: u32,
    attacker_burning_rounds: u32,
    assimilated_rounds_remaining: u32,
    defender_assimilated_rounds_remaining: u32,
    attacker_morale_rounds_remaining: u32,
    defender_morale_rounds_remaining: u32,
    shots_bonus_entries: Vec<ShotsBonusEntry>,
    defender_shots_bonus_entries: Vec<ShotsBonusEntry>,
    /// Critical Breach / Rising Fire / Shield Disruptors per-hit stacks (active while
    /// `round_index <= expires_round`).
    defender_on_hit_stack_entries: Vec<DefenderOnHitStackEntry>,
    /// Per-weapon expiry round for the attacker's on-hit crit-damage stack
    /// ([`AbilityEffect::OnHitCritDamageStack`]); `0` = no active stack. Index = weapon_index
    /// (saturating at [`MAX_TRACKED_WEAPON_SLOTS`] − 1). A stack is active while
    /// `round_index <= expiry`, and firing the weapon refreshes its slot.
    on_hit_crit_stack_expires: [u32; MAX_TRACKED_WEAPON_SLOTS],
    /// Additive crit-damage fraction per active on-hit stack. Single-source: one Seska-shaped
    /// row per crew (duplicate-officer policy); if several rows exist the last writer wins.
    on_hit_crit_stack_bonus: f64,
    /// Independent successful-volley grants: inclusive expiry round and source index.
    on_hit_timed_bonuses: Vec<OnHitTimedBonusEntry>,
    attacker_damage_taken_crit_stacks: Vec<DamageTakenCritStack>,
    defender_damage_taken_crit_stacks: Vec<DamageTakenCritStack>,
    attacker_reactive_stacks: Vec<ReactiveDamageTakenStack>,
    defender_reactive_stacks: Vec<ReactiveDamageTakenStack>,
    attacker_timed_crit_red: Vec<TimedCritChanceReduction>,
    defender_timed_crit_red: Vec<TimedCritChanceReduction>,
    /// Next combat round on which each defender weapon slot may fire (initialized from
    /// `WeaponFiringSchedule::first_round`, default `1`). Combat-begin `AllLoadSpeed` delays
    /// (Pon, Rom) shift the initial warm-up round; active `AllReloadSpeed` delays (Chang,
    /// Strike Team Ortegas, Uhura, Vixis) add to a weapon's cooldown interval when it fires.
    defender_weapon_next_fire_round: [u32; MAX_TRACKED_WEAPON_SLOTS],
    /// Sum of active `AllReloadSpeed` delay rounds for the current combat round (expires at
    /// round end).
    defender_reload_delay_this_round: u32,
    /// `AllReloadSpeed` delay rounds triggered during the current sub-round (Chang on
    /// `CriticalShotFired` / attacker shield break), applied at the start of the next sub-round.
    defender_reload_delay_pending: u32,
    /// Successful Kemocite Weaponry round-end stacks (Xindi group armadas).
    defender_kemocite_stacks: u32,
    /// Denticle Blade heavy-artillery proc succeeded at combat begin (gates weapon slot 5).
    defender_denticle_blade_active: bool,
    /// Conditional max-hull factor currently carried between rounds; prevents repeated compounding.
    attacker_hull_hp_multiplier_factor: f64,
    /// Conditional max-shield factor currently carried between rounds; prevents repeated compounding.
    attacker_shield_hp_multiplier_factor: f64,
    /// Cumulative round-start opponent weapon damage reductions (e.g. Garak).
    attacker_cum_opp_wd_red: ShotsBonusSums,
    defender_cum_opp_wd_red: ShotsBonusSums,
    /// Cumulative round-start raw base mitigation/piercing bonuses (e.g. Gossa, Borg Queen BD).
    attacker_cum_base_mitigation_bonus: f64,
    attacker_cum_base_piercing_bonus: f64,
    attacker_cum_base_armor_piercing_bonus: f64,
    attacker_cum_base_accuracy_bonus: f64,
    attacker_cum_hostile_base_defense_reduction: f64,
    /// Round-end enemy raw Dodge reductions earned so far (Mara); read from the next round on.
    attacker_cum_hostile_base_dodge_reduction: f64,
    attacker_cum_hostile_all_defenses_flat_sub: f64,
    /// Shield-break rows already granted for the rest of the fight (Kerla, Harry Mudd on own
    /// shields; Yan'Agh on enemy shields). One bit per row, so shields that are restored and
    /// depleted again never grant the same bonus twice.
    own_shield_break_grants: u32,
    enemy_shield_break_grants: u32,
    defender_cum_base_piercing_bonus: f64,
    defender_cum_base_accuracy_bonus: f64,
    defender_cum_hostile_base_defense_reduction: f64,
    /// Cumulative PRE_ALL base defense/piercing points (e.g. Cap. Tilly, Six of Eleven on-hit).
    attacker_cum_pre_all_def: DefenderStats,
    attacker_cum_pre_all_pierce: AttackerStats,
    /// Combat-begin and cumulative round-start POST_ALL pre-crit flat weapon damage (e.g. Mirek, Ro Mudd, Tyler, TOS Kirk).
    attacker_cb_flat_weapon_damage: ShotsBonusSums,
    attacker_cum_flat_weapon_damage: ShotsBonusSums,
    /// Cumulative opponent crit-chance reductions (e.g. Changeling Kira RoundStart, Sela on-hit).
    attacker_cum_hostile_crit_chance_reduction: f64,
    defender_cum_hostile_crit_chance_reduction: f64,
    /// Combat-begin chance-rolled base defense bonus / reduction (e.g. Tiza, Ahvix).
    attacker_cb_chance_base_mitigation_bonus: f64,
    attacker_cb_chance_hostile_base_defense_reduction: f64,
    defender_cb_chance_hostile_base_defense_reduction: f64,
    /// Combat-begin chance-rolled self shield mitigation bonuses with inclusive expiry round
    /// (e.g. Harcourt Fenton Mudd `+0.18` for rounds `1..=2`).
    attacker_cb_chance_shield_mit: Vec<(f64, u32)>,
    defender_cb_chance_shield_mit: Vec<(f64, u32)>,
    /// Effective max hull HP tracked across rounds when Tal/Severus (`DefenderHullMaxDrainPerRound`)
    /// cumulatively reduces max hull; round-end Burning ticks scale off this effective max hull.
    defender_effective_max_hull: f64,
    attacker_effective_max_hull: f64,
}

/// Sync dynamic vitals and status flags onto a pre-initialized `defender_aux_ctx`.
/// When `defender_is_player_ship` is true (PvP), vitals and statuses are swapped so LCARS
/// officer abilities on the defender see the defender as "attacker/self" and the attacker as
/// "defender/enemy". For NPC hostiles (`false`), dynamic fields copy verbatim in the attacker frame.
#[inline]
fn sync_defender_ctx_dynamic(
    dst: &mut CombatContext,
    attacker_ctx: &CombatContext,
    st: &CombatRunState,
    defender_is_player_ship: bool,
) {
    if defender_is_player_ship {
        dst.round_index = attacker_ctx.round_index;
        dst.attacker_hull_pct = attacker_ctx.defender_hull_pct;
        dst.defender_hull_pct = attacker_ctx.attacker_hull_pct;
        dst.attacker_shield_pct = attacker_ctx.defender_shield_pct;
        dst.defender_shield_pct = attacker_ctx.attacker_shield_pct;
        dst.attacker_hull_pct_of_fight_start = None;
        dst.attacker_morale_active = st.defender_morale_rounds_remaining > 0;
        dst.defender_morale_active = attacker_ctx.attacker_morale_active;
        dst.attacker_burning_active = attacker_ctx.defender_burning_active;
        dst.defender_burning_active = attacker_ctx.attacker_burning_active;
        dst.attacker_hull_breach_active = attacker_ctx.defender_hull_breach_active;
        dst.defender_hull_breach_active = attacker_ctx.attacker_hull_breach_active;
        dst.defender_assimilated_active = st.assimilated_rounds_remaining > 0;
    } else {
        copy_ctx_dynamic(dst, attacker_ctx);
    }
}

fn defender_perspective_context(
    defender_begin_ctx: &CombatContext,
    ctx: &CombatContext,
    st: &CombatRunState,
    defender_is_player_ship: bool,
) -> CombatContext {
    let mut swapped = defender_begin_ctx.clone();
    sync_defender_ctx_dynamic(&mut swapped, ctx, st, defender_is_player_ship);
    swapped
}

fn accumulate_round_start_opponent_wd_reduction(
    crew: &CrewConfiguration,
    ctx: &CombatContext,
    assimilated: bool,
    cum_sums: &mut ShotsBonusSums,
) {
    for seat in &crew.seats {
        if seat.ability.timing != TimingWindow::RoundStart {
            continue;
        }
        let AbilityEffect::OpponentWeaponDamageReduction {
            reduction,
            cumulative: true,
        } = scale_effect(seat.ability.effect, assimilated)
        else {
            continue;
        };
        if reduction <= 0.0 || !reduction.is_finite() {
            continue;
        }
        if seat
            .ability
            .condition
            .as_ref()
            .is_none_or(|c| c.evaluate(ctx))
        {
            cum_sums.add(seat.ability.weapon_scope, reduction);
        }
    }
}

fn active_opponent_wd_reduction_sums(
    crew: &CrewConfiguration,
    ctx: &CombatContext,
    assimilated: bool,
    mut sums: ShotsBonusSums,
) -> ShotsBonusSums {
    for seat in &crew.seats {
        if !matches!(
            seat.ability.timing,
            TimingWindow::CombatBegin | TimingWindow::RoundStart
        ) {
            continue;
        }
        let scaled = if seat.ability.class == crate::combat::AbilityClass::ShipAbility {
            seat.ability.effect
        } else {
            scale_effect(seat.ability.effect, assimilated)
        };
        let AbilityEffect::OpponentWeaponDamageReduction {
            reduction,
            cumulative: false,
        } = scaled
        else {
            continue;
        };
        if reduction <= 0.0 || !reduction.is_finite() {
            continue;
        }
        if seat
            .ability
            .condition
            .as_ref()
            .is_none_or(|c| c.evaluate(ctx))
        {
            sums.add(seat.ability.weapon_scope, reduction);
        }
    }
    sums
}

/// The four hull/shield percentages of a [`CombatContext`] snapshot.
pub(crate) struct CtxVitals {
    pub defender_hull_pct: f64,
    pub defender_shield_pct: f64,
    pub attacker_hull_pct: f64,
    pub attacker_shield_pct: f64,
}

/// The seven status flags of a [`CombatContext`] snapshot.
pub(crate) struct CtxStatusFlags {
    pub attacker_morale_active: bool,
    pub defender_morale_active: bool,
    pub defender_burning_active: bool,
    pub defender_hull_breach_active: bool,
    pub attacker_burning_active: bool,
    pub attacker_hull_breach_active: bool,
    pub defender_assimilated_active: bool,
}

/// Updates only the dynamic per-round / per-subround fields of a pre-initialized [`CombatContext`]
/// in place, avoiding `Arc::clone` / `Arc::drop` traffic on immutable fight metadata.
#[inline]
fn set_ctx_dynamic(
    ctx: &mut CombatContext,
    round_index: u32,
    vitals: CtxVitals,
    flags: CtxStatusFlags,
) {
    ctx.round_index = round_index;
    ctx.defender_hull_pct = vitals.defender_hull_pct;
    ctx.defender_shield_pct = vitals.defender_shield_pct;
    ctx.attacker_hull_pct = vitals.attacker_hull_pct;
    ctx.attacker_hull_pct_of_fight_start = None;
    ctx.attacker_shield_pct = vitals.attacker_shield_pct;
    ctx.attacker_morale_active = flags.attacker_morale_active;
    ctx.defender_morale_active = flags.defender_morale_active;
    ctx.defender_burning_active = flags.defender_burning_active;
    ctx.defender_hull_breach_active = flags.defender_hull_breach_active;
    ctx.attacker_burning_active = flags.attacker_burning_active;
    ctx.attacker_hull_breach_active = flags.attacker_hull_breach_active;
    ctx.defender_assimilated_active = flags.defender_assimilated_active;
}

/// Copies dynamic primitive fields between two [`CombatContext`] instances sharing the same
/// static fight metadata, avoiding `Arc::clone` / `Arc::drop`.
#[inline]
fn copy_ctx_dynamic(dst: &mut CombatContext, src: &CombatContext) {
    dst.round_index = src.round_index;
    dst.defender_hull_pct = src.defender_hull_pct;
    dst.defender_shield_pct = src.defender_shield_pct;
    dst.attacker_hull_pct = src.attacker_hull_pct;
    dst.attacker_hull_pct_of_fight_start = src.attacker_hull_pct_of_fight_start;
    dst.attacker_shield_pct = src.attacker_shield_pct;
    dst.attacker_morale_active = src.attacker_morale_active;
    dst.defender_morale_active = src.defender_morale_active;
    dst.defender_burning_active = src.defender_burning_active;
    dst.defender_hull_breach_active = src.defender_hull_breach_active;
    dst.attacker_burning_active = src.attacker_burning_active;
    dst.attacker_hull_breach_active = src.attacker_hull_breach_active;
    dst.defender_assimilated_active = src.defender_assimilated_active;
}

/// Defender round-start results used by the attacker phase. Attacker vitals are sampled before
/// defender regen/drain, defender vitals afterward. Decay applies after attacker regeneration.
pub(crate) struct DefenderRoundStartVitals {
    pub attacker_hull_pct_round: f64,
    pub attacker_shield_pct_round: f64,
    pub defender_hull_pct_round: f64,
    pub defender_shield_pct_round: f64,
    pub hyperthermic_decay_fraction: f64,
}

/// Defender round-start phase: assimilation-extension rolls, defender round-start regen, and
/// crew-driven per-round shield drain.
///
/// Extracted verbatim from `simulate_combat_from_setup` (roadmap task 12); RNG draw order
/// (assimilation rolls only) and float evaluation order are unchanged.
#[allow(clippy::too_many_arguments)]
#[inline]
fn apply_defender_round_start(
    trace: &mut TraceCollector,
    rng: &mut Rng,
    combat_ctx: &mut CombatContext,
    defender_aux_ctx: &mut CombatContext,
    defender_is_player_ship: bool,
    round_index: u32,
    attacker: &Combatant,
    defender: &Combatant,
    attacker_crew: &CrewConfiguration,
    attacker_has_shield_drain: bool,
    defender_shield_restore_on_deplete: bool,
    defender_round_start_effects: &[ActiveAbilityEffect],
    defender_morale_rounds_remaining: u32,
    defender_burning_rounds: u32,
    defender_hull_breach_rounds: u32,
    attacker_burning_rounds: u32,
    attacker_hull_breach_rounds: u32,
    attacker_assimilated_rounds_remaining: &mut u32,
    total_hull_damage: &mut f64,
    total_attacker_hull_damage: f64,
    defender_shield_remaining: &mut f64,
    attacker_shield_remaining: f64,
    defender_assimilated_rounds_remaining: &mut u32,
) -> DefenderRoundStartVitals {
    let defender_hull_pct_for_def_round_start =
        1.0 - (*total_hull_damage / defender.hull_health.max(0.0)).min(1.0);
    let defender_shield_pct_for_def_round_start = if defender.shield_health > 0.0 {
        *defender_shield_remaining / defender.shield_health
    } else {
        1.0
    };
    let attacker_hull_pct_round =
        1.0 - (total_attacker_hull_damage / attacker.hull_health.max(0.0)).min(1.0);
    let attacker_shield_pct_round = if attacker.shield_health > 0.0 {
        attacker_shield_remaining / attacker.shield_health
    } else {
        1.0
    };

    if defender_round_start_effects.is_empty() && !attacker_has_shield_drain {
        return DefenderRoundStartVitals {
            attacker_hull_pct_round,
            attacker_shield_pct_round,
            defender_hull_pct_round: defender_hull_pct_for_def_round_start,
            defender_shield_pct_round: defender_shield_pct_for_def_round_start,
            hyperthermic_decay_fraction: 0.0,
        };
    }

    let hyperthermic_decay_fraction = if defender_round_start_effects.is_empty() {
        0.0
    } else {
        // Defender RoundStart assimilate procs before attacker `combat_ctx` so `TargetHasAssimilated` gates see them.
        if defender_is_player_ship {
            set_ctx_dynamic(
                defender_aux_ctx,
                round_index,
                CtxVitals {
                    defender_hull_pct: attacker_hull_pct_round,
                    defender_shield_pct: attacker_shield_pct_round,
                    attacker_hull_pct: defender_hull_pct_for_def_round_start,
                    attacker_shield_pct: defender_shield_pct_for_def_round_start,
                },
                CtxStatusFlags {
                    attacker_morale_active: defender_morale_rounds_remaining > 0,
                    defender_morale_active: false,
                    defender_burning_active: attacker_burning_rounds > 0,
                    defender_hull_breach_active: attacker_hull_breach_rounds > 0,
                    attacker_burning_active: defender_burning_rounds > 0,
                    attacker_hull_breach_active: defender_hull_breach_rounds > 0,
                    defender_assimilated_active: *attacker_assimilated_rounds_remaining > 0,
                },
            );
        } else {
            set_ctx_dynamic(
                defender_aux_ctx,
                round_index,
                CtxVitals {
                    defender_hull_pct: defender_hull_pct_for_def_round_start,
                    defender_shield_pct: defender_shield_pct_for_def_round_start,
                    attacker_hull_pct: attacker_hull_pct_round,
                    attacker_shield_pct: attacker_shield_pct_round,
                },
                CtxStatusFlags {
                    attacker_morale_active: false,
                    defender_morale_active: defender_morale_rounds_remaining > 0,
                    defender_burning_active: defender_burning_rounds > 0,
                    defender_hull_breach_active: defender_hull_breach_rounds > 0,
                    attacker_burning_active: attacker_burning_rounds > 0,
                    attacker_hull_breach_active: attacker_hull_breach_rounds > 0,
                    defender_assimilated_active: *defender_assimilated_rounds_remaining > 0,
                },
            );
        }
        let defender_rs_for_assim =
            filter_effects_mask(defender_round_start_effects, defender_aux_ctx);
        let hyperthermic_decay_fraction = defender_rs_for_assim
            .iter()
            .filter_map(|entry| match entry.effect {
                AbilityEffect::HostileHyperthermicDecay { fraction } => Some(fraction),
                _ => None,
            })
            .fold(0.0_f64, f64::max);
        let def_rs_assim_active = *defender_assimilated_rounds_remaining > 0;
        roll_assimilated_extensions_from_effects(
            &mut RoundPhaseCtx {
                trace: &mut *trace,
                rng: &mut *rng,
                round_index,
            },
            defender_rs_for_assim.iter(),
            def_rs_assim_active,
            "round_start",
            &defender.id,
            attacker_assimilated_rounds_remaining,
        );

        let def_rs_shield = EffectAccumulator::sum_shield_regen_from_effects(
            defender_rs_for_assim.iter(),
            def_rs_assim_active,
        );
        let def_rs_hull = EffectAccumulator::sum_hull_regen_from_effects(
            defender_rs_for_assim.iter(),
            def_rs_assim_active,
        );
        let def_rs_shield_frac = EffectAccumulator::sum_shield_regen_max_fraction_from_effects(
            defender_rs_for_assim.iter(),
            def_rs_assim_active,
        );
        let def_rs_hull_frac = EffectAccumulator::sum_hull_regen_max_fraction_from_effects(
            defender_rs_for_assim.iter(),
            def_rs_assim_active,
        );
        if def_rs_shield != 0.0
            || def_rs_hull != 0.0
            || def_rs_shield_frac != 0.0
            || def_rs_hull_frac != 0.0
        {
            let shield_heal = def_rs_shield + def_rs_shield_frac * defender.shield_health.max(0.0);
            let hull_heal = def_rs_hull + def_rs_hull_frac * defender.hull_health.max(0.0);
            *defender_shield_remaining =
                (*defender_shield_remaining + shield_heal).min(defender.shield_health.max(0.0));
            *total_hull_damage = (*total_hull_damage - hull_heal).max(0.0);
        }
        hyperthermic_decay_fraction
    };

    if attacker_has_shield_drain {
        set_ctx_dynamic(
            combat_ctx,
            round_index,
            CtxVitals {
                defender_hull_pct: 1.0
                    - (*total_hull_damage / defender.hull_health.max(0.0)).min(1.0),
                defender_shield_pct: if defender.shield_health > 0.0 {
                    *defender_shield_remaining / defender.shield_health
                } else {
                    1.0
                },
                attacker_hull_pct: attacker_hull_pct_round,
                attacker_shield_pct: attacker_shield_pct_round,
            },
            CtxStatusFlags {
                attacker_morale_active: false,
                defender_morale_active: defender_morale_rounds_remaining > 0,
                defender_burning_active: defender_burning_rounds > 0,
                defender_hull_breach_active: defender_hull_breach_rounds > 0,
                attacker_burning_active: attacker_burning_rounds > 0,
                attacker_hull_breach_active: attacker_hull_breach_rounds > 0,
                defender_assimilated_active: *defender_assimilated_rounds_remaining > 0,
            },
        );
        let (shield_drain_frac, shield_drain_rounds) =
            defender_shield_drain_per_round_from_crew(attacker_crew, combat_ctx);
        if shield_drain_frac > 0.0
            && round_in_inclusive_first_n(round_index, shield_drain_rounds)
            && defender.shield_health > 0.0
        {
            let shield_before_drain = *defender_shield_remaining;
            let drain = shield_drain_frac * defender.shield_health;
            *defender_shield_remaining = (*defender_shield_remaining - drain).max(0.0);
            if defender_shield_restore_on_deplete
                && shield_before_drain > 0.0
                && *defender_shield_remaining <= 0.0
            {
                *defender_shield_remaining = defender.shield_health.max(0.0);
            }
        }
    }

    let defender_hull_pct_round =
        1.0 - (*total_hull_damage / defender.hull_health.max(0.0)).min(1.0);
    let defender_shield_pct_round = if defender.shield_health > 0.0 {
        *defender_shield_remaining / defender.shield_health
    } else {
        1.0
    };

    DefenderRoundStartVitals {
        attacker_hull_pct_round,
        attacker_shield_pct_round,
        defender_hull_pct_round,
        defender_shield_pct_round,
        hyperthermic_decay_fraction,
    }
}

/// Combat-begin phase: record attacker ability activations, roll burning triggers, and roll
/// `DefenderFireDelay` / `ShotsBonus` effects from the pre-filtered combat-begin list.
///
/// Extracted verbatim from `simulate_combat_from_setup` (roadmap task 12); the RNG draw order
/// (burning rolls, then per-effect fire-delay/shots-bonus rolls in list order) is load-bearing
/// for same-seed determinism and must not change.
#[allow(clippy::too_many_arguments)]
#[inline]
fn apply_combat_begin_phase(
    trace: &mut TraceCollector,
    rng: &mut Rng,
    attacker: &Combatant,
    combat_begin_filtered: &[ActiveAbilityEffect],
    combat_begin_assimilated: bool,
    defender_burning_rounds: &mut u32,
    defender_weapon_fire_delayed_rounds: &mut u32,
    shots_bonus_entries: &mut Vec<ShotsBonusEntry>,
) {
    record_ability_activations(
        trace,
        0,
        "combat_begin",
        attacker,
        combat_begin_filtered,
        combat_begin_assimilated,
    );
    roll_burning_triggers(
        &mut RoundPhaseCtx {
            trace: &mut *trace,
            rng: &mut *rng,
            round_index: 0,
        },
        combat_begin_filtered,
        combat_begin_assimilated,
        "combat_begin",
        &attacker.id,
        None,
        defender_burning_rounds,
    );

    for effect in combat_begin_filtered {
        let effective_effect = scale_effect(effect.effect, combat_begin_assimilated);
        if let AbilityEffect::DefenderFireDelay {
            chance,
            delay_rounds,
            requires_critical,
        } = effective_effect
        {
            apply_defender_fire_delay(
                trace,
                rng,
                0,
                "combat_begin",
                &attacker.id,
                &effect.ability_name,
                chance,
                delay_rounds,
                requires_critical,
                false,
                defender_weapon_fire_delayed_rounds,
            );
        }
        if let AbilityEffect::ShotsBonus {
            chance,
            bonus_pct,
            duration_rounds,
        } = effective_effect
        {
            let shots_roll = (rng.next_u64() as f64) / (u64::MAX as f64);
            let triggered = shots_roll < chance.clamp(0.0, 1.0);
            if triggered {
                let duration = duration_rounds.max(1);
                shots_bonus_entries.push(ShotsBonusEntry {
                    bonus: bonus_pct,
                    expires_round: duration,
                    scope: effect.weapon_scope,
                    flat: false,
                });
            }
            trace.record_if(|| CombatEvent {
                event_type: "shots_bonus_trigger".to_string(),
                round_index: 0,
                phase: "combat_begin".to_string(),
                source: EventSource {
                    officer_id: Some(attacker.id.clone()),
                    ship_ability_id: Some(effect.ability_name.clone()),
                    ..EventSource::default()
                },
                weapon_index: None,
                values: Map::from_iter([
                    ("roll".to_string(), Value::from(round_f64(shots_roll))),
                    ("triggered".to_string(), Value::Bool(triggered)),
                    ("chance".to_string(), Value::from(round_f64(chance))),
                    ("bonus_pct".to_string(), Value::from(round_f64(bonus_pct))),
                    ("duration_rounds".to_string(), Value::from(duration_rounds)),
                    (
                        "weapon_scope".to_string(),
                        Value::from(effect.weapon_scope.as_str()),
                    ),
                ]),
            });
        }
        roll_timed_flat_shots(
            trace,
            rng,
            0,
            "combat_begin",
            &attacker.id,
            effect,
            combat_begin_assimilated,
            shots_bonus_entries,
        );
    }
}

/// Which side just entered hull breach. Selects the [`CombatContext`] flag and trace phase
/// label for [`apply_hull_breach_timing_window`].
#[derive(Copy, Clone)]
pub(crate) enum HullBreachSide {
    Defender,
    Attacker,
}

impl HullBreachSide {
    fn phase(self) -> &'static str {
        match self {
            HullBreachSide::Defender => "hull_breach",
            HullBreachSide::Attacker => "attacker_hull_breach",
        }
    }
}

/// Rolls `Burning` procs from pre-filtered effects. Order of calls each round must stay stable for deterministic seeds:
/// combat_begin (once); round_start; per shot: attack_phase then defense_phase; shield_break; hull_breach state entry;
/// receive_damage (hull); round_end (before burn tick); kill when defender dies.
fn roll_burning_triggers<'a, I>(
    pc: &mut RoundPhaseCtx<'_>,
    effects: I,
    assimilated_active: bool,
    phase: &'static str,
    attacker_id: &str,
    weapon_index: Option<u32>,
    burning_rounds: &mut u32,
) where
    I: IntoIterator<Item = &'a ActiveAbilityEffect>,
{
    for effect in effects {
        let effective_effect = scale_effect(effect.effect, assimilated_active);
        if let AbilityEffect::Burning {
            chance,
            duration_rounds,
        } = effective_effect
        {
            let burning_roll = (pc.rng.next_u64() as f64) / (u64::MAX as f64);
            let triggered = burning_roll < chance.clamp(0.0, 1.0);
            if triggered {
                let d = duration_rounds.max(1);
                *burning_rounds = (*burning_rounds).max(d);
            }
            let round_index = pc.round_index;
            pc.trace.record_if(|| CombatEvent {
                event_type: "burning_trigger".to_string(),
                round_index,
                phase: phase.to_string(),
                source: EventSource {
                    officer_id: Some(attacker_id.to_string()),
                    ship_ability_id: Some(effect.ability_name.clone()),
                    ..EventSource::default()
                },
                weapon_index,
                values: Map::from_iter([
                    ("roll".to_string(), Value::from(round_f64(burning_roll))),
                    ("triggered".to_string(), Value::Bool(triggered)),
                    ("chance".to_string(), Value::from(round_f64(chance))),
                    ("duration_rounds".to_string(), Value::from(duration_rounds)),
                ]),
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn assimilated_trigger_event(
    round_index: u32,
    phase: &str,
    caster_id: &str,
    ability_name: &str,
    roll: Option<f64>,
    chance: f64,
    duration_rounds: u32,
    target_is_player_ship: bool,
) -> CombatEvent {
    let triggered = roll.is_some_and(|r| r < chance.clamp(0.0, 1.0));
    let mut values = Map::new();
    if let Some(r) = roll {
        values.insert("roll".to_string(), Value::from(round_f64(r)));
    }
    values.insert("triggered".to_string(), Value::Bool(triggered));
    values.insert("chance".to_string(), Value::from(round_f64(chance)));
    values.insert("duration_rounds".to_string(), Value::from(duration_rounds));
    values.insert(
        "target_is_player_ship".to_string(),
        Value::Bool(target_is_player_ship),
    );
    CombatEvent {
        event_type: "assimilated_trigger".to_string(),
        round_index,
        phase: phase.to_string(),
        source: EventSource {
            officer_id: Some(caster_id.to_string()),
            ship_ability_id: Some(ability_name.to_string()),
            ..EventSource::default()
        },
        weapon_index: None,
        values,
    }
}

/// Rolls Assimilate procs cast by one side's crew (pre-filtered effects). Assimilate targets the
/// opponent: `caster_assimilated_for_scale` (the caster's own Assimilated status) only scales the
/// proc chance, while a successful proc extends `opponent_assimilated_rounds`.
fn roll_assimilated_extensions_from_effects<'a, I>(
    pc: &mut RoundPhaseCtx<'_>,
    effects: I,
    caster_assimilated_for_scale: bool,
    phase: &'static str,
    caster_id_for_trace: &str,
    opponent_assimilated_rounds: &mut u32,
) where
    I: IntoIterator<Item = &'a ActiveAbilityEffect>,
{
    for effect in effects {
        let effective_effect = scale_effect(effect.effect, caster_assimilated_for_scale);
        if let AbilityEffect::Assimilated {
            chance,
            duration_rounds,
        } = effective_effect
        {
            let assimilated_roll = (pc.rng.next_u64() as f64) / (u64::MAX as f64);
            if assimilated_roll < chance.clamp(0.0, 1.0) {
                *opponent_assimilated_rounds =
                    (*opponent_assimilated_rounds).max(duration_rounds.max(1));
            }
            let round_index = pc.round_index;
            pc.trace.record_if(|| {
                assimilated_trigger_event(
                    round_index,
                    phase,
                    caster_id_for_trace,
                    &effect.ability_name,
                    Some(assimilated_roll),
                    chance,
                    duration_rounds,
                    true,
                )
            });
        }
    }
}

/// `on_hull_breach` / [`TimingWindow::HullBreach`] effects run when one side **enters** the hull-breached
/// state (first stack of [`AbilityEffect::HullBreach`] duration), not from a hull HP fraction threshold.
/// `side` selects which combatant just entered breach: [`HullBreachSide::Defender`] for the enemy,
/// [`HullBreachSide::Attacker`] for the player. Burning sub-procs from these effects always damage the
/// defender (enemy on fire) regardless of which side breached.
#[allow(clippy::too_many_arguments)] // engine-internal; merged defender/attacker variants
fn apply_hull_breach_timing_window(
    pc: &mut RoundPhaseCtx<'_>,
    side: HullBreachSide,
    attacker: &Combatant,
    hull_breach_effects: &[ActiveAbilityEffect],
    ctx: &mut CombatContext,
    assimilated_active: bool,
    weapon_base: f64,
    accumulator: &mut EffectAccumulator,
    defender_burning_rounds: &mut u32,
) {
    if hull_breach_effects.is_empty() {
        return;
    }
    match side {
        HullBreachSide::Defender => ctx.defender_hull_breach_active = true,
        HullBreachSide::Attacker => ctx.attacker_hull_breach_active = true,
    }
    let phase = side.phase();
    let hull_breach_filtered = filter_effects_mask(hull_breach_effects, ctx);
    record_ability_activations(
        pc.trace,
        pc.round_index,
        phase,
        attacker,
        hull_breach_filtered.iter(),
        assimilated_active,
    );
    accumulator.add_effects(
        TimingWindow::HullBreach,
        hull_breach_filtered.iter(),
        weapon_base,
        assimilated_active,
        pc.round_index,
    );
    roll_burning_triggers(
        pc,
        hull_breach_filtered.iter(),
        assimilated_active,
        phase,
        &attacker.id,
        None,
        defender_burning_rounds,
    );
}

/// Same as [`simulate_combat_with_defender_faction`] with [`OpponentFactionTag::Unknown`]
/// (faction-gated ship abilities never satisfy the faction condition).
pub fn simulate_combat(
    attacker: &Combatant,
    defender: &Combatant,
    config: &SimulationConfig,
    attacker_crew: &CrewConfiguration,
) -> SimulationResult {
    simulate_combat_with_defender_faction(
        attacker,
        defender,
        config,
        attacker_crew,
        OpponentFactionTag::Unknown,
    )
}

pub fn simulate_combat_with_defender_faction(
    attacker: &Combatant,
    defender: &Combatant,
    config: &SimulationConfig,
    attacker_crew: &CrewConfiguration,
    defender_faction: OpponentFactionTag,
) -> SimulationResult {
    simulate_combat_with_defender_faction_and_defender_crew(
        attacker,
        defender,
        config,
        attacker_crew,
        defender_faction,
        ShipType::Battleship,
        ShipType::Battleship,
        true,
        false,
        &CrewConfiguration { seats: Vec::new() },
    )
}

#[allow(clippy::too_many_arguments)]
pub fn simulate_combat_with_defender_faction_and_defender_crew(
    attacker: &Combatant,
    defender: &Combatant,
    config: &SimulationConfig,
    attacker_crew: &CrewConfiguration,
    defender_faction: OpponentFactionTag,
    defender_ship_type: ShipType,
    attacker_ship_type: ShipType,
    defender_is_npc_hostile: bool,
    defender_is_player_ship: bool,
    defender_crew: &CrewConfiguration,
) -> SimulationResult {
    let setup = build_combat_setup(
        attacker,
        defender,
        config,
        attacker_crew,
        defender_faction,
        defender_ship_type,
        attacker_ship_type,
        defender_is_npc_hostile,
        defender_is_player_ship,
        defender_crew,
    );
    simulate_combat_from_setup(&setup, config.seed)
}

#[cfg(test)]
mod reusable_attacker_tests {
    use super::*;
    use crate::combat::abilities::{
        Ability, AbilityClass, AbilityCondition, CrewSeat, CrewSeatContext,
    };

    fn batch_test_ship(id: &str, attack: f64, hull: f64, shots: u32) -> Combatant {
        Combatant {
            id: id.into(),
            attack,
            hull_health: hull,
            crit_chance: 0.0,
            crit_multiplier: 1.0,
            proc_chance: 0.0,
            proc_multiplier: 1.0,
            weapons: vec![WeaponStats {
                attack,
                shots: Some(shots),
                ..WeaponStats::default()
            }],
            ..Combatant::default()
        }
    }

    fn assert_batch_matches_traced_scalar(
        attacker: &Combatant,
        defender: &Combatant,
        seed: u64,
    ) -> SimulationResult {
        let config = SimulationConfig {
            rounds: 3,
            seed,
            trace_mode: TraceMode::Off,
            emit_state_snapshots: true,
            ..SimulationConfig::default()
        };
        // AVX2 hosts take the existing batched path only with tracing disabled.
        // On other hosts this also checks the unchanged scalar fallback.
        let result = simulate_combat(attacker, defender, &config, &CrewConfiguration::default());
        let traced_config = SimulationConfig {
            trace_mode: TraceMode::Events,
            ..config
        };
        let mut traced = simulate_combat(
            attacker,
            defender,
            &traced_config,
            &CrewConfiguration::default(),
        );
        let repeated = simulate_combat(
            attacker,
            defender,
            &traced_config,
            &CrewConfiguration::default(),
        );
        assert_eq!(
            traced, repeated,
            "seeded trace and state provenance changed"
        );
        assert!(traced
            .events
            .iter()
            .any(|e| e.event_type == "state_snapshot"));
        traced.events.clear();
        assert_eq!(
            result, traced,
            "batched/scalar result mismatch, seed {seed}"
        );
        result
    }

    #[test]
    fn fixed_simd_scratch_preserves_partial_batches_and_each_lethal_lane() {
        for shots in [1, 3, 4, 5, 9] {
            for lethal_hit in 1..=shots {
                let lethal_hull = (lethal_hit - 1) as f64 * 128.0 + 1.0;
                let attacker = batch_test_ship("batch-attacker", 128.0, 1_000_000.0, shots);
                let defender = batch_test_ship("batch-defender", 0.0, lethal_hull, shots);
                let outbound = assert_batch_matches_traced_scalar(&attacker, &defender, 71);
                assert!(outbound.attacker_won);
                assert_eq!(outbound.total_damage, lethal_hit as f64 * 128.0);

                let attacker = batch_test_ship("batch-attacker", 0.0, lethal_hull, shots);
                let defender = batch_test_ship("batch-defender", 128.0, 1_000_000.0, shots);
                let counter = assert_batch_matches_traced_scalar(&attacker, &defender, 73);
                assert!(!counter.attacker_won);
                assert_eq!(counter.attacker_hull_remaining, 0.0);
                assert_eq!(counter.total_damage, 0.0);
            }
        }
    }

    #[test]
    fn fixed_simd_scratch_preserves_shield_spill_and_seeded_crit_provenance() {
        for shots in [1, 3, 4, 5, 6, 9] {
            let mut attacker = batch_test_ship("batch-attacker", 128.0, 1_000_000.0, shots);
            let mut defender = batch_test_ship("batch-defender", 64.0, 1_000_000.0, shots);
            attacker.shield_health = 192.0;
            attacker.shield_mitigation = 0.5;
            attacker.crit_chance = 0.375;
            attacker.crit_multiplier = 2.0;
            defender.shield_health = 320.0;
            defender.shield_mitigation = 0.5;
            defender.crit_chance = 0.375;
            defender.crit_multiplier = 2.0;
            if shots == 6 {
                // Four lanes followed by a two-lane tail, with both damage channels
                // and nonzero apex inputs. Each apex factor is exactly one half.
                attacker.isolytic_damage = 0.25;
                attacker.apex_shred = 1.0;
                attacker.apex_barrier = 40_000.0;
                defender.isolytic_damage = 0.125;
                defender.apex_shred = 3.0;
                defender.apex_barrier = 20_000.0;
            }
            for seed in 1..=12 {
                assert_batch_matches_traced_scalar(&attacker, &defender, seed);
            }
        }
    }

    #[test]
    fn hostile_crit_chance_debuff_is_incoming_only_and_expires() {
        let ship = |id: &str, crit: f64| Combatant {
            id: id.into(),
            hull_health: 100_000.0,
            weapons: vec![WeaponStats {
                attack: 1.0,
                shots: Some(1),
                crit_chance: Some(crit),
                crit_multiplier: Some(2.0),
                ..WeaponStats::default()
            }],
            ..Combatant::default()
        };
        let attacker = ship("player", 0.7);
        let defender = ship("target", 1.0);
        let crew = CrewConfiguration {
            seats: vec![CrewSeatContext::legacy(
                CrewSeat::Bridge,
                Ability {
                    weapon_scope: WeaponTypeScope::All,
                    name: "Enemy crit chance reduction".into(),
                    class: AbilityClass::BridgeAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: AbilityEffect::HostileCritChanceReduction(0.6),
                    condition: Some(AbilityCondition::And(vec![
                        AbilityCondition::RoundRange { min: 1, max: 2 },
                        AbilityCondition::AttackerShipTypeIs(ShipType::Battleship),
                    ])),
                },
                false,
            )],
        };
        let config = SimulationConfig {
            rounds: 3,
            trace_mode: TraceMode::Events,
            ..Default::default()
        };
        let fight = |ship_type| {
            simulate_combat_with_defender_faction_and_defender_crew(
                &attacker,
                &defender,
                &config,
                &crew,
                OpponentFactionTag::Unknown,
                ShipType::Explorer,
                ship_type,
                true,
                false,
                &CrewConfiguration::default(),
            )
        };
        let matching = fight(ShipType::Battleship);
        for event in matching
            .events
            .iter()
            .filter(|e| e.event_type == "crit_resolution")
        {
            let chance = event.values["effective_crit_chance"].as_f64().unwrap();
            let expected = if event.phase == "counter" && event.round_index <= 2 {
                0.4
            } else if event.phase == "counter" {
                1.0
            } else {
                0.7
            };
            assert!((chance - expected).abs() < 1e-9, "{event:?}");
        }
        assert_eq!(
            matching
                .events
                .iter()
                .filter(|e| e.event_type == "crit_resolution" && e.phase == "counter")
                .count(),
            3
        );
        let nonmatching = fight(ShipType::Explorer);
        assert!(nonmatching
            .events
            .iter()
            .filter(|e| e.event_type == "crit_resolution" && e.phase == "counter")
            .all(|e| e.values["effective_crit_chance"].as_f64() == Some(1.0)));
    }

    #[test]
    fn active_max_hp_fraction_does_not_compound_each_round() {
        let attacker = Combatant {
            id: "hp-scaling-attacker".into(),
            hull_health: 1_000.0,
            weapons: vec![WeaponStats {
                attack: 0.0,
                shots: Some(1),
                ..WeaponStats::default()
            }],
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "hp-scaling-defender".into(),
            hull_health: 1_000_000.0,
            ..Combatant::default()
        };
        let crew = CrewConfiguration {
            seats: vec![CrewSeatContext::legacy(
                CrewSeat::BelowDeck,
                Ability {
                    weapon_scope: WeaponTypeScope::All,
                    name: "Static conditional hull HP".into(),
                    class: AbilityClass::BelowDeck,
                    timing: TimingWindow::RoundStart,
                    boostable: false,
                    effect: AbilityEffect::HullHpMultiplier(0.10),
                    condition: None,
                },
                false,
            )],
        };
        let config = SimulationConfig {
            rounds: 4,
            trace_mode: TraceMode::Off,
            ..SimulationConfig::default()
        };
        let result = simulate_combat(&attacker, &defender, &config, &crew);
        assert!(
            (result.attacker_hull_remaining - 1_100.0).abs() < 1e-9,
            "a continuously active +10% max-hull row should yield one +10% pool, got {}",
            result.attacker_hull_remaining
        );
    }

    #[test]
    fn combat_begin_conditional_max_hull_preserves_preexisting_damage() {
        let attacker = Combatant {
            id: "attacker".into(),
            hull_health: 1000.0,
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "defender".into(),
            hull_health: 10000.0,
            ..Combatant::default()
        };
        let crew = CrewConfiguration {
            seats: vec![CrewSeatContext::legacy(
                CrewSeat::Bridge,
                Ability {
                    weapon_scope: WeaponTypeScope::All,
                    name: "Conditional max hull".into(),
                    class: AbilityClass::BridgeAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: AbilityEffect::HullHpMultiplier(0.5),
                    condition: Some(AbilityCondition::AttackerShipTypeIs(ShipType::Battleship)),
                },
                false,
            )],
        };
        let config = SimulationConfig {
            rounds: 4,
            initial_attacker_hull_damage: 700.0,
            ..SimulationConfig::default()
        };
        let fight = |config: &SimulationConfig, ship_type| {
            simulate_combat_with_defender_faction_and_defender_crew(
                &attacker,
                &defender,
                config,
                &crew,
                OpponentFactionTag::Unknown,
                ShipType::Explorer,
                ship_type,
                true,
                false,
                &CrewConfiguration::default(),
            )
        };
        assert_eq!(
            fight(&config, ShipType::Battleship).attacker_hull_remaining,
            800.0
        );
        assert_eq!(
            fight(&config, ShipType::Explorer).attacker_hull_remaining,
            300.0
        );
        let high_damage = SimulationConfig {
            initial_attacker_hull_damage: 1100.0,
            ..config
        };
        assert_eq!(
            fight(&high_damage, ShipType::Battleship).attacker_hull_remaining,
            400.0
        );
    }

    #[test]
    fn combat_begin_max_hull_precedes_round_start_hull_thresholds() {
        let attacker = Combatant {
            id: "attacker".into(),
            hull_health: 1000.0,
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "defender".into(),
            hull_health: 10000.0,
            ..Combatant::default()
        };
        let seat = |name: &str, timing, effect, condition| {
            CrewSeatContext::legacy(
                CrewSeat::Bridge,
                Ability {
                    weapon_scope: WeaponTypeScope::All,
                    name: name.into(),
                    class: AbilityClass::BridgeAbility,
                    timing,
                    boostable: false,
                    effect,
                    condition,
                },
                false,
            )
        };
        let crew = CrewConfiguration {
            seats: vec![
                seat(
                    "Launch max hull",
                    TimingWindow::CombatBegin,
                    AbilityEffect::HullHpMultiplier(0.5),
                    Some(AbilityCondition::AttackerShipTypeIs(ShipType::Battleship)),
                ),
                seat(
                    "Low hull repair",
                    TimingWindow::RoundStart,
                    AbilityEffect::HullRegen(100.0),
                    Some(AbilityCondition::StatBelow {
                        stat: "attacker_hull_hp".into(),
                        threshold_pct: 0.5,
                    }),
                ),
            ],
        };
        let fight = |damage, ship_type| {
            simulate_combat_with_defender_faction_and_defender_crew(
                &attacker,
                &defender,
                &SimulationConfig {
                    rounds: 1,
                    initial_attacker_hull_damage: damage,
                    ..SimulationConfig::default()
                },
                &crew,
                OpponentFactionTag::Unknown,
                ShipType::Explorer,
                ship_type,
                true,
                false,
                &CrewConfiguration::default(),
            )
        };
        // 800 / 1500 is above 50%; an unbuffed 300 / 1000 would falsely trigger repair.
        assert_eq!(
            fight(700.0, ShipType::Battleship).attacker_hull_remaining,
            800.0
        );
        // 600 / 1500 is below 50%, so the repair should trigger.
        assert_eq!(
            fight(900.0, ShipType::Battleship).attacker_hull_remaining,
            700.0
        );
        // A nonmatching launch gate must retain the unbuffed threshold behavior.
        assert_eq!(
            fight(700.0, ShipType::Explorer).attacker_hull_remaining,
            400.0
        );
    }

    #[test]
    fn raw_counter_piercing_uses_per_weapon_signed_percentage_pool() {
        use crate::combat::types::{AttackerStats, DefenderStats, HostileMitigationParams};
        let defenses = DefenderStats {
            armor: 240.0,
            shield_deflection: 320.0,
            dodge: 180.0,
        };
        let weapons = vec![
            AttackerStats {
                armor_piercing: 40.0,
                shield_piercing: 60.0,
                accuracy: 100.0,
            },
            AttackerStats {
                armor_piercing: 100.0,
                shield_piercing: 140.0,
                accuracy: 50.0,
            },
        ];
        let mut attacker = Combatant {
            id: "player".into(),
            hull_health: 1e9,
            weapons: vec![
                WeaponStats {
                    attack: 1.0,
                    ..WeaponStats::default()
                };
                2
            ],
            hostile_mitigation_params: Some(HostileMitigationParams {
                round_native_defense_stats: false,
                defender_stats: defenses,
                weapon_pierce_defender_stats: None,
                base_attacker_stats: AttackerStats {
                    armor_piercing: 1000.0,
                    shield_piercing: 1000.0,
                    accuracy: 1000.0,
                },
                profile_piercing_fractions: None,
                base_attacker_weapon_stats: weapons.clone(),
                ship_type: ShipType::Explorer,
                mystery_mitigation_factor: 0.0,
                floor: 0.0,
                ceiling: 1.0,
            }),
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "npc".into(),
            hull_health: 1e9,
            weapons: vec![
                WeaponStats {
                    attack: 1000.0,
                    ..WeaponStats::default()
                };
                2
            ],
            ..Combatant::default()
        };
        let seat = |effect, condition| {
            CrewSeatContext::legacy(
                CrewSeat::Ship,
                Ability {
                    name: "raw piercing".into(),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect,
                    condition,
                    weapon_scope: WeaponTypeScope::All,
                },
                false,
            )
        };
        let reduction = CrewConfiguration {
            seats: vec![seat(
                AbilityEffect::HostileBasePiercingStatsReduction(2.1),
                None,
            )],
        };
        let boost = CrewConfiguration {
            seats: vec![seat(
                AbilityEffect::HostileCounterPierceMultiplier { bonus: 5.0 },
                None,
            )],
        };
        let config = SimulationConfig {
            rounds: 2,
            seed: 71,
            trace_mode: TraceMode::Events,
            ..SimulationConfig::default()
        };
        let run = |a: &Combatant,
                   cfg: &SimulationConfig,
                   crew: &CrewConfiguration,
                   enemy: &CrewConfiguration| {
            simulate_combat_with_defender_faction_and_defender_crew(
                a,
                &defender,
                cfg,
                crew,
                OpponentFactionTag::Unknown,
                ShipType::Battleship,
                ShipType::Explorer,
                true,
                false,
                enemy,
            )
        };
        let got = run(&attacker, &config, &reduction, &boost);
        let mut seen = 0;
        for event in got
            .events
            .iter()
            .filter(|e| e.event_type == "mitigation_calc" && e.phase == "counter")
        {
            let stats = weapons[event.weapon_index.unwrap() as usize];
            let factor = 1.0 + 5.0 - 2.1;
            let expected = mitigation(
                defenses,
                AttackerStats {
                    armor_piercing: stats.armor_piercing * factor,
                    shield_piercing: stats.shield_piercing * factor,
                    accuracy: stats.accuracy * factor,
                },
                ShipType::Explorer,
            );
            assert!(
                (event.values["base_stat_mitigation_unrounded"]
                    .as_f64()
                    .unwrap()
                    - expected)
                    .abs()
                    < 1e-12
            );
            assert_eq!(event.values["base_stat_pierce"], 0.0);
            seen += 1;
        }
        assert_eq!(seen, 4, "both weapon baselines must execute in both rounds");
        for stats in &mut attacker
            .hostile_mitigation_params
            .as_mut()
            .unwrap()
            .base_attacker_weapon_stats
        {
            stats.armor_piercing *= 3.9;
            stats.shield_piercing *= 3.9;
            stats.accuracy *= 3.9;
        }
        let empty = CrewConfiguration::default();
        let manual = run(&attacker, &config, &empty, &empty);
        assert_eq!(got.attacker_hull_remaining, manual.attacker_hull_remaining);
        assert_eq!(got.total_damage, manual.total_damage);
        let off = run(
            &attacker,
            &SimulationConfig {
                trace_mode: TraceMode::Off,
                ..config
            },
            &empty,
            &empty,
        );
        assert_eq!(manual.attacker_hull_remaining, off.attacker_hull_remaining);
        assert_eq!(manual.total_damage, off.total_damage);
    }

    #[test]
    fn raw_counter_piercing_keeps_round_gates_and_zero_lower_bound() {
        use crate::combat::types::{AttackerStats, DefenderStats, HostileMitigationParams};
        let raw = AttackerStats {
            armor_piercing: 100.0,
            shield_piercing: 120.0,
            accuracy: 80.0,
        };
        let defense = DefenderStats {
            armor: 150.0,
            shield_deflection: 200.0,
            dodge: 100.0,
        };
        let attacker = Combatant {
            id: "player".into(),
            hull_health: 1e8,
            hostile_mitigation_params: Some(HostileMitigationParams {
                round_native_defense_stats: false,
                defender_stats: defense,
                weapon_pierce_defender_stats: None,
                base_attacker_stats: raw,
                profile_piercing_fractions: None,
                base_attacker_weapon_stats: vec![],
                ship_type: ShipType::Explorer,
                mystery_mitigation_factor: 0.0,
                floor: 0.0,
                ceiling: 1.0,
            }),
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "npc".into(),
            hull_health: 1e8,
            attack: 1000.0,
            ..Combatant::default()
        };
        let seat = |effect, condition| {
            CrewSeatContext::legacy(
                CrewSeat::Ship,
                Ability {
                    name: "raw scope".into(),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect,
                    condition,
                    weapon_scope: WeaponTypeScope::All,
                },
                false,
            )
        };
        let enemy = CrewConfiguration {
            seats: vec![seat(
                AbilityEffect::HostileCounterPierceMultiplier { bonus: 5.0 },
                Some(AbilityCondition::RoundRange { min: 1, max: 1 }),
            )],
        };
        let crew = CrewConfiguration {
            seats: vec![seat(
                AbilityEffect::HostileBasePiercingStatsReduction(2.1),
                Some(AbilityCondition::RoundRange { min: 2, max: 2 }),
            )],
        };
        let got = simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &defender,
            &SimulationConfig {
                rounds: 3,
                seed: 19,
                trace_mode: TraceMode::Events,
                ..SimulationConfig::default()
            },
            &crew,
            OpponentFactionTag::Unknown,
            ShipType::Battleship,
            ShipType::Explorer,
            true,
            false,
            &enemy,
        );
        let mut seen = 0;
        for e in got
            .events
            .iter()
            .filter(|e| e.event_type == "mitigation_calc" && e.phase == "counter")
        {
            let factor = match e.round_index {
                1 => 6.0,
                2 => 0.0,
                _ => 1.0,
            };
            let expected = mitigation(
                defense,
                AttackerStats {
                    armor_piercing: raw.armor_piercing * factor,
                    shield_piercing: raw.shield_piercing * factor,
                    accuracy: raw.accuracy * factor,
                },
                ShipType::Explorer,
            );
            assert!(
                (e.values["base_stat_mitigation_unrounded"].as_f64().unwrap() - expected).abs()
                    < 1e-12
            );
            seen += 1;
        }
        assert_eq!(seen, 3, "all intended rounds must execute");
    }

    #[test]
    fn compiled_immortal_quantum_and_ksg_keep_opponent_and_own_shield_pools_separate() {
        use crate::data::import::{ForbiddenTechEntry, ResearchEntry};
        use crate::data::research::{ResearchCanonicalFile, ResearchCatalog};
        let canonical: ResearchCanonicalFile =
            serde_json::from_str(include_str!("../../data/research_canonical.json")).unwrap();
        let overrides = canonical
            .overrides
            .into_iter()
            .map(|r| (r.rid, r))
            .collect();
        let research = [
            ResearchEntry {
                rid: 2_392_190_200,
                level: 5,
            },
            ResearchEntry {
                rid: 4_147_903_968,
                level: 5,
            },
        ];
        let catalog: ResearchCatalog = serde_json::from_str("{\"items\":[]}").unwrap();
        let mut crew=CrewConfiguration { seats:crate::data::research_effect_spec_adapter::research_derived_attack_phase_seats_from_spec(
            &research,&catalog,&overrides) };
        assert_eq!(
            crew.seats.len(),
            1,
            "KSG uses incoming config while Immortal targets the opponent"
        );
        let quantum_catalog: crate::data::forbidden_chaos::ForbiddenChaosList =
            serde_json::from_str(include_str!("../../data/forbidden_chaos_tech.json")).unwrap();
        let quantum = crate::data::profile::quantum_slipstream_forbidden_tech_round_start_seats(
            &[ForbiddenTechEntry {
                fid: 2_439_729_135,
                tier: 10,
                level: 49,
                shard_count: 0,
            }],
            &[2_439_729_135],
            &quantum_catalog,
            false,
        );
        assert_eq!(quantum.len(), 1);
        assert!(
            matches!(quantum[0].ability.effect,AbilityEffect::CumulativeOpponentShieldMitigationDebuff{per_round,..} if (per_round-0.17).abs()<1e-12)
        );
        crew.seats.extend(quantum);
        let (bonus, rounds) =
            crate::data::research_effect_spec_adapter::incoming_shield_mitigation_for_combat(
                &research, &overrides,
            );
        assert_eq!((bonus, rounds), (0.025, 2));
        let attacker = Combatant {
            id: "player".into(),
            attack: 1000.0,
            hull_health: 1e7,
            shield_health: 1e7,
            shield_mitigation: 0.8,
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "opponent".into(),
            attack: 2000.0,
            hull_health: 1e7,
            shield_health: 1e7,
            shield_mitigation: 0.8,
            ..Combatant::default()
        };
        let mut prior_hull = attacker.hull_health;
        let mut prior_shield = attacker.shield_health;
        for (n, expected_outgoing, expected_incoming) in
            [(1, 0.605, 0.825), (2, 0.435, 0.825), (3, 0.29, 0.8)]
        {
            let result = simulate_combat(
                &attacker,
                &defender,
                &SimulationConfig {
                    rounds: n,
                    seed: 517,
                    trace_mode: TraceMode::Events,
                    incoming_shield_mitigation_bonus: bonus,
                    incoming_shield_mitigation_bonus_rounds: rounds,
                    ..SimulationConfig::default()
                },
                &crew,
            );
            let hit = result
                .events
                .iter()
                .find(|e| e.round_index == n && e.event_type == "damage_application")
                .unwrap();
            assert!(
                (hit.values["shield_mitigation"].as_f64().unwrap() - expected_outgoing).abs()
                    < 1e-12,
                "round{n}: Immortal expires after2, Quantum keeps accumulating"
            );
            let hull_removed = prior_hull - result.attacker_hull_remaining;
            let shield_removed = prior_shield - result.attacker_shield_remaining;
            assert!(
                (shield_removed / (hull_removed + shield_removed) - expected_incoming).abs() < 1e-9,
                "round{n}: opponent debuffs never increase own incoming shield share"
            );
            prior_hull = result.attacker_hull_remaining;
            prior_shield = result.attacker_shield_remaining;
        }
    }

    #[test]
    fn raw_armor_piercing_uses_each_weapon_baseline_and_exposes_missing_context() {
        use crate::combat::types::{AttackerStats, DefenderStats, HostileMitigationParams};
        let defense = DefenderStats {
            armor: 200.0,
            shield_deflection: 200.0,
            dodge: 200.0,
        };
        let aggregate = AttackerStats {
            armor_piercing: 100.0,
            shield_piercing: 100.0,
            accuracy: 100.0,
        };
        let weapons = [
            AttackerStats {
                armor_piercing: 10.0,
                ..aggregate
            },
            AttackerStats {
                armor_piercing: 1000.0,
                ..aggregate
            },
        ];
        let attacker = Combatant {
            id: "attacker".into(),
            hull_health: 1000.0,
            weapons: weapons
                .iter()
                .map(|stats| WeaponStats {
                    attack: 10.0,
                    shots: Some(1),
                    pierce: Some(pierce_damage_through_bonus(
                        defense,
                        *stats,
                        ShipType::Battleship,
                    )),
                    ..WeaponStats::default()
                })
                .collect(),
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "defender".into(),
            hull_health: 1e8,
            hostile_mitigation_params: Some(HostileMitigationParams {
                round_native_defense_stats: false,
                defender_stats: defense,
                weapon_pierce_defender_stats: None,
                base_attacker_stats: aggregate,
                profile_piercing_fractions: None,
                base_attacker_weapon_stats: weapons.to_vec(),
                ship_type: ShipType::Battleship,
                mystery_mitigation_factor: 0.0,
                floor: 0.0,
                ceiling: 1.0,
            }),
            ..Combatant::default()
        };
        let mut crew = CrewConfiguration {
            seats: vec![CrewSeatContext::legacy(
                CrewSeat::Bridge,
                Ability {
                    name: "raw armor pierce".into(),
                    class: AbilityClass::BridgeAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: AbilityEffect::BaseArmorPiercingAdd(80.0),
                    condition: None,
                    weapon_scope: WeaponTypeScope::All,
                },
                false,
            )],
        };
        let config = SimulationConfig {
            rounds: 1,
            trace_mode: TraceMode::Events,
            ..SimulationConfig::default()
        };
        for morale in [false, true] {
            if morale {
                crew.seats.push(CrewSeatContext::legacy(
                    CrewSeat::Bridge,
                    Ability {
                        name: "morale".into(),
                        class: AbilityClass::BridgeAbility,
                        timing: TimingWindow::RoundStart,
                        boostable: false,
                        effect: AbilityEffect::Morale(1.0),
                        condition: None,
                        weapon_scope: WeaponTypeScope::All,
                    },
                    false,
                ));
            }
            let result = simulate_combat(&attacker, &defender, &config, &crew);
            let events: Vec<_> = result
                .events
                .iter()
                .filter(|e| e.event_type == "pierce_calc")
                .collect();
            assert_eq!(events.len(), 2);
            for (index, event) in events.iter().enumerate() {
                let with = AttackerStats {
                    armor_piercing: weapons[index].armor_piercing + 80.0,
                    ..weapons[index]
                };
                let expected = pierce_damage_through_bonus(defense, with, ShipType::Battleship)
                    * if morale {
                        1.0 + MORALE_PIERCING_BONUS
                    } else {
                        1.0
                    };
                let actual = event.values["pierce"].as_f64().unwrap();
                assert!(
                    (actual - expected).abs() < 1e-12,
                    "weapon {index}, morale {morale}: {actual} != {expected}"
                );
                assert_eq!(event.values["armor_piercing_raw_context_available"], true);
            }
        }
        // Missing per-weapon rows use the aggregate baseline that was used
        // when that weapon's precomputed pierce value was built.
        let mut fallback_attacker = attacker.clone();
        fallback_attacker.weapons[1].pierce = Some(pierce_damage_through_bonus(
            defense,
            aggregate,
            ShipType::Battleship,
        ));
        let mut fallback_defender = defender.clone();
        fallback_defender
            .hostile_mitigation_params
            .as_mut()
            .unwrap()
            .base_attacker_weapon_stats
            .truncate(1);
        let fallback = simulate_combat(&fallback_attacker, &fallback_defender, &config, &crew);
        let events: Vec<_> = fallback
            .events
            .iter()
            .filter(|e| e.event_type == "pierce_calc")
            .collect();
        assert_eq!(events.len(), 2);
        let fallback_boosted = AttackerStats {
            armor_piercing: aggregate.armor_piercing + 80.0,
            ..aggregate
        };
        let expected = pierce_damage_through_bonus(defense, fallback_boosted, ShipType::Battleship)
            * (1.0 + MORALE_PIERCING_BONUS);
        assert!((events[1].values["pierce"].as_f64().unwrap() - expected).abs() < 1e-12);

        // Aggregation-style defense scaling affects mitigation, but the
        // existing per-weapon pierce baseline was built with unscaled defense.
        // The raw additive delta must use that same baseline.
        let mut scaled_defender = defender.clone();
        let params = scaled_defender.hostile_mitigation_params.as_mut().unwrap();
        params.defender_stats = DefenderStats {
            armor: 800.0,
            shield_deflection: 800.0,
            dodge: 800.0,
        };
        params.weapon_pierce_defender_stats = Some(defense);
        let scaled = simulate_combat(&attacker, &scaled_defender, &config, &crew);
        let events: Vec<_> = scaled
            .events
            .iter()
            .filter(|e| e.event_type == "pierce_calc")
            .collect();
        assert_eq!(events.len(), 2);
        for (index, event) in events.iter().enumerate() {
            let with = AttackerStats {
                armor_piercing: weapons[index].armor_piercing + 80.0,
                ..weapons[index]
            };
            let expected = pierce_damage_through_bonus(defense, with, ShipType::Battleship)
                * (1.0 + MORALE_PIERCING_BONUS);
            assert!((event.values["pierce"].as_f64().unwrap() - expected).abs() < 1e-12);
        }
        // The mitigation path must continue to use the scaled defense and each weapon's
        // per-weapon piercing baseline (not the ship aggregate).
        let mitigations: Vec<_> = scaled
            .events
            .iter()
            .filter(|e| e.event_type == "mitigation_calc" && e.phase == "defense")
            .collect();
        assert_eq!(mitigations.len(), 2);
        for (index, mitigation) in mitigations.iter().enumerate() {
            let boosted = AttackerStats {
                armor_piercing: weapons[index].armor_piercing + 80.0,
                ..weapons[index]
            };
            let expected_mitigation = mitigation_breakdown(
                DefenderStats {
                    armor: 800.0,
                    shield_deflection: 800.0,
                    dodge: 800.0,
                },
                apply_morale_piercing(boosted),
                ShipType::Battleship,
                0.0,
            )
            .raw_mitigation;
            assert!(
                (mitigation.values["mitigation"].as_f64().unwrap() - expected_mitigation).abs()
                    < 1e-6,
                "weapon {index}: expected per-weapon mitigation {expected_mitigation}, got {}",
                mitigation.values["mitigation"]
            );
        }

        let no_context = Combatant {
            hostile_mitigation_params: None,
            ..defender
        };
        let result = simulate_combat(&attacker, &no_context, &config, &crew);
        let events: Vec<_> = result
            .events
            .iter()
            .filter(|e| e.event_type == "pierce_calc")
            .collect();
        assert_eq!(events.len(), 2);
        for (index, event) in events.iter().enumerate() {
            assert_eq!(event.values["armor_piercing_raw_context_available"], false);
            assert_eq!(event.values["armor_piercing_raw_add"], 80.0);
            let expected = attacker.weapons[index].pierce.unwrap() * (1.0 + MORALE_PIERCING_BONUS);
            assert!((event.values["pierce"].as_f64().unwrap() - expected).abs() < 1e-12);
        }
    }

    #[test]
    fn reused_attacker_batch_matches_fresh_clone_for_every_seed() {
        let attacker = Combatant {
            id: "scratch-attacker".into(),
            attack: 500.0,
            hull_health: 5_000.0,
            shield_health: 2_000.0,
            shield_mitigation: 0.8,
            crit_chance: 0.35,
            crit_multiplier: 1.8,
            weapons: vec![
                WeaponStats {
                    attack: 300.0,
                    shots: Some(2),
                    ..WeaponStats::default()
                },
                WeaponStats {
                    attack: 225.0,
                    shots: Some(1),
                    ..WeaponStats::default()
                },
            ],
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "scratch-defender".into(),
            attack: 175.0,
            hull_health: 8_000.0,
            shield_health: 1_500.0,
            shield_mitigation: 0.5,
            crit_chance: 0.2,
            crit_multiplier: 1.5,
            ..Combatant::default()
        };
        // Exercises the two Combatant fields intentionally reset by the scratch path.
        let crew = CrewConfiguration {
            seats: vec![CrewSeatContext::legacy(
                CrewSeat::BelowDeck,
                Ability {
                    weapon_scope: WeaponTypeScope::All,
                    name: "Scratch HP scaling".into(),
                    class: AbilityClass::BelowDeck,
                    timing: TimingWindow::RoundStart,
                    boostable: false,
                    effect: AbilityEffect::HullHpMultiplier(0.15),
                    condition: None,
                },
                false,
            )],
        };
        let config = SimulationConfig {
            rounds: 12,
            seed: 0,
            trace_mode: TraceMode::Off,
            ..SimulationConfig::default()
        };
        let setup = build_combat_setup(
            &attacker,
            &defender,
            &config,
            &crew,
            OpponentFactionTag::Unknown,
            ShipType::Battleship,
            ShipType::Explorer,
            true,
            false,
            &CrewConfiguration::default(),
        );
        let seeds: Vec<u64> = (0..96).map(|i| 7001 + i * 17).collect();
        let fresh: Vec<SimulationResult> = seeds
            .iter()
            .map(|&seed| simulate_combat_from_setup(&setup, seed))
            .collect();
        let reused = simulate_combat_batch(&setup, &seeds);
        assert_eq!(reused, fresh);
    }

    #[test]
    fn attacker_isolytic_defense_protects_inbound_and_never_reduces_outbound_isolytic() {
        let attacker = Combatant {
            id: "att".into(),
            attack: 1_000.0,
            hull_health: 100_000.0,
            shield_health: 0.0,
            shield_mitigation: 0.0,
            isolytic_damage: 1.0,
            isolytic_defense: 0.0,
            weapons: vec![WeaponStats {
                attack: 1_000.0,
                shots: Some(1),
                ..WeaponStats::default()
            }],
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "def".into(),
            attack: 500.0,
            hull_health: 100_000.0,
            shield_health: 0.0,
            shield_mitigation: 0.0,
            isolytic_damage: 0.5,
            isolytic_defense: 0.0,
            weapons: vec![WeaponStats {
                attack: 500.0,
                shots: Some(1),
                ..WeaponStats::default()
            }],
            ..Combatant::default()
        };
        let config = SimulationConfig {
            rounds: 1,
            seed: 19,
            trace_mode: TraceMode::Off,
            ..SimulationConfig::default()
        };
        let empty = CrewConfiguration::default();
        let attacker_iso_def_crew = CrewConfiguration {
            seats: vec![CrewSeatContext::legacy(
                CrewSeat::Ship,
                Ability {
                    weapon_scope: WeaponTypeScope::All,
                    name: "dti_temporal_device_style".into(),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::RoundStart,
                    boostable: false,
                    effect: AbilityEffect::IsolyticDefenseBonus(1.0),
                    condition: None,
                },
                false,
            )],
        };
        let defender_iso_def_crew = CrewConfiguration {
            seats: vec![CrewSeatContext::legacy(
                CrewSeat::Ship,
                Ability {
                    weapon_scope: WeaponTypeScope::All,
                    name: "hostile_iso_def".into(),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: AbilityEffect::IsolyticDefenseBonus(1.0),
                    condition: None,
                },
                false,
            )],
        };

        let base = simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &defender,
            &config,
            &empty,
            OpponentFactionTag::Unknown,
            ShipType::Survey,
            ShipType::Interceptor,
            true,
            false,
            &empty,
        );
        let with_att_def = simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &defender,
            &config,
            &attacker_iso_def_crew,
            OpponentFactionTag::Unknown,
            ShipType::Survey,
            ShipType::Interceptor,
            true,
            false,
            &empty,
        );
        let with_def_def = simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &defender,
            &config,
            &empty,
            OpponentFactionTag::Unknown,
            ShipType::Survey,
            ShipType::Interceptor,
            true,
            false,
            &defender_iso_def_crew,
        );

        // Attacker's own IsolyticDefenseBonus must NOT reduce attacker's outbound isolytic damage,
        // and MUST reduce inbound counter isolytic damage taken by the attacker.
        assert!(
            (with_att_def.total_isolytic_damage - base.total_isolytic_damage).abs() < 1e-6,
            "attacker IsolyticDefenseBonus must not shrink outbound isolytic: base={} with={}",
            base.total_isolytic_damage,
            with_att_def.total_isolytic_damage
        );
        assert!(
            with_att_def.attacker_hull_remaining > base.attacker_hull_remaining,
            "attacker IsolyticDefenseBonus must protect attacker from counter isolytic"
        );

        // Defender's own IsolyticDefenseBonus MUST reduce attacker's outbound isolytic damage,
        // and must NOT reduce defender's own counter isolytic damage against the attacker.
        assert!(
            (with_def_def.total_isolytic_damage - base.total_isolytic_damage * 0.5).abs() < 1e-6,
            "defender IsolyticDefenseBonus(1.0) must halve outbound isolytic: base={} with={}",
            base.total_isolytic_damage,
            with_def_def.total_isolytic_damage
        );
        assert!(
            (with_def_def.attacker_hull_remaining - base.attacker_hull_remaining).abs() < 1e-6,
            "defender IsolyticDefenseBonus must not shield the attacker from counter isolytic"
        );
    }

    #[test]
    fn counter_fire_hostile_cdr_sees_live_round_start_defender_hull_breach() {
        let attacker = Combatant {
            id: "dauntless".into(),
            attack: 10.0,
            hull_health: 100_000.0,
            shield_health: 0.0,
            shield_mitigation: 0.0,
            weapons: vec![WeaponStats {
                attack: 10.0,
                shots: Some(1),
                ..WeaponStats::default()
            }],
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "harvester".into(),
            attack: 1_000.0,
            crit_chance: 1.0,
            crit_multiplier: 1.5,
            hull_health: 100_000.0,
            shield_health: 0.0,
            shield_mitigation: 0.0,
            weapons: vec![WeaponStats {
                attack: 1_000.0,
                crit_chance: Some(1.0),
                crit_multiplier: Some(1.5),
                shots: Some(1),
                ..WeaponStats::default()
            }],
            ..Combatant::default()
        };
        let config = SimulationConfig {
            rounds: 1,
            seed: 31,
            trace_mode: TraceMode::Off,
            ..SimulationConfig::default()
        };

        let ns_hb_cdr = CrewSeatContext::legacy(
            CrewSeat::Ship,
            Ability {
                weapon_scope: WeaponTypeScope::All,
                name: "native_66_981948123".into(),
                class: AbilityClass::ShipAbility,
                timing: TimingWindow::RoundStart,
                boostable: false,
                effect: AbilityEffect::HostileCritDamageReduction {
                    reduction: 2.0,
                    duration_rounds: 1,
                    additive_percentage_points: true,
                    stacks: false,
                },
                condition: Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderHullBreach,
                    AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                ])),
            },
            false,
        );
        let apply_hb = CrewSeatContext::legacy(
            CrewSeat::BelowDeck,
            Ability {
                weapon_scope: WeaponTypeScope::All,
                name: "belanna_hb".into(),
                class: AbilityClass::BelowDeck,
                timing: TimingWindow::RoundStart,
                boostable: false,
                effect: AbilityEffect::HullBreach {
                    chance: 1.0,
                    duration_rounds: 1,
                    requires_critical: false,
                },
                condition: None,
            },
            false,
        );

        let without_hb = simulate_combat(
            &attacker,
            &defender,
            &config,
            &CrewConfiguration {
                seats: vec![ns_hb_cdr.clone()],
            },
        );
        let with_hb = simulate_combat(
            &attacker,
            &defender,
            &config,
            &CrewConfiguration {
                seats: vec![apply_hb, ns_hb_cdr],
            },
        );

        // Without Hull Breach: hostile crits for 1_000 * 1.5 = 1_500 damage.
        assert!(
            ((attacker.hull_health - without_hb.attacker_hull_remaining) - 1_500.0).abs() < 1e-6,
            "without Hull Breach, NS HB CDR must stay inert (took {})",
            attacker.hull_health - without_hb.attacker_hull_remaining
        );
        // With RoundStart Hull Breach: NS HB CDR (-2.00) drives hostile crit 1.50 - 2.00 -> 0.00.
        assert!(
            (attacker.hull_health - with_hb.attacker_hull_remaining).abs() < 1e-6,
            "with RoundStart Hull Breach, NS HB CDR must zero hostile crit damage (took {})",
            attacker.hull_health - with_hb.attacker_hull_remaining
        );
    }

    #[test]
    fn shield_sweep_enforces_full_shield_floor_and_restores_on_drain() {
        let attacker = Combatant {
            id: "att".into(),
            attack: 100_000.0,
            crit_chance: 0.0,
            crit_multiplier: 1.0,
            hull_health: 100_000.0,
            shield_health: 100_000.0,
            shield_mitigation: 0.8,
            isolytic_damage: 1.0,
            ..Combatant::default()
        };
        let defender = Combatant {
            id: "def".into(),
            attack: 0.0,
            hull_health: 50_000.0,
            shield_health: 5_000.0,
            shield_mitigation: 1.0,
            ..Combatant::default()
        };
        let config = SimulationConfig {
            rounds: 2,
            seed: 42,
            ..SimulationConfig::default()
        };
        let defender_crew = CrewConfiguration {
            seats: vec![
                CrewSeatContext::legacy(
                    CrewSeat::Ship,
                    Ability {
                        weapon_scope: WeaponTypeScope::All,
                        name: "inertial_diverters".into(),
                        class: AbilityClass::ShipAbility,
                        timing: TimingWindow::CombatBegin,
                        boostable: false,
                        effect: AbilityEffect::HostileNegatesStandardDamage,
                        condition: None,
                    },
                    false,
                ),
                CrewSeatContext::legacy(
                    CrewSeat::Ship,
                    Ability {
                        weapon_scope: WeaponTypeScope::All,
                        name: "shield_sweep".into(),
                        class: AbilityClass::ShipAbility,
                        timing: TimingWindow::CombatBegin,
                        boostable: false,
                        effect: AbilityEffect::HostileShieldRestoreOnDeplete,
                        condition: None,
                    },
                    false,
                ),
            ],
        };
        let debuff_and_drain_seats = vec![
            CrewSeatContext::legacy(
                CrewSeat::Ship,
                Ability {
                    weapon_scope: WeaponTypeScope::All,
                    name: "slipstream_sm".into(),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::RoundStart,
                    boostable: false,
                    effect: AbilityEffect::ShieldMitigationBonus(-0.25),
                    condition: None,
                },
                false,
            ),
            CrewSeatContext::legacy(
                CrewSeat::Bridge,
                Ability {
                    weapon_scope: WeaponTypeScope::All,
                    name: "harrison_bypass".into(),
                    class: AbilityClass::BridgeAbility,
                    timing: TimingWindow::AttackPhase,
                    boostable: false,
                    effect: AbilityEffect::ShieldMitigationBypassFraction(0.5),
                    condition: None,
                },
                false,
            ),
            CrewSeatContext::legacy(
                CrewSeat::Bridge,
                Ability {
                    weapon_scope: WeaponTypeScope::All,
                    name: "shield_drain".into(),
                    class: AbilityClass::BridgeAbility,
                    timing: TimingWindow::RoundStart,
                    boostable: false,
                    effect: AbilityEffect::DefenderShieldDrainFlat(10_000.0),
                    condition: None,
                },
                false,
            ),
        ];

        // With 0 Infusion Capacitors, Shield Sweep's 100% floor + restore prevents any Isolytic
        // hull leakage even under -ShieldMitigation, ShieldMitigationBypassFraction, and flat drain.
        let no_infusion = simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &defender,
            &config,
            &CrewConfiguration {
                seats: debuff_and_drain_seats.clone(),
            },
            OpponentFactionTag::Klingon,
            ShipType::Interceptor,
            ShipType::Explorer,
            true,
            false,
            &defender_crew,
        );
        assert!(
            (no_infusion.defender_hull_remaining - defender.hull_health).abs() < 1e-6,
            "zero Infusion must deal 0 hull damage under Shield Sweep (remaining={})",
            no_infusion.defender_hull_remaining
        );
        assert!(
            (no_infusion.defender_shield_remaining - defender.shield_health).abs() < 1e-6,
            "Shield Sweep must restore defender shields to 100% after depletion (remaining={})",
            no_infusion.defender_shield_remaining
        );
        // Single-hit Isolytic (100,000/round > 5,000 base SHP) must absorb fully in shields without
        // capping total shield damage at catalog base SHP or spilling to hull.
        assert!(
            (no_infusion.total_damage - 200_000.0).abs() < 1e-6,
            "expected full 200,000 Isolytic shield absorption under Shield Sweep, got total_damage={}",
            no_infusion.total_damage
        );

        // Adding 250 Infusion Capacitors bypasses Shield Sweep directly to hull (0.25% per round).
        let mut with_infusion_seats = debuff_and_drain_seats;
        with_infusion_seats.push(CrewSeatContext::legacy(
            CrewSeat::Ship,
            Ability {
                weapon_scope: WeaponTypeScope::All,
                name: "infusion_250".into(),
                class: AbilityClass::ShipAbility,
                timing: TimingWindow::CombatBegin,
                boostable: false,
                effect: AbilityEffect::InfusionCapacitors(250.0),
                condition: None,
            },
            false,
        ));
        let with_infusion = simulate_combat_with_defender_faction_and_defender_crew(
            &attacker,
            &defender,
            &config,
            &CrewConfiguration {
                seats: with_infusion_seats,
            },
            OpponentFactionTag::Klingon,
            ShipType::Interceptor,
            ShipType::Explorer,
            true,
            false,
            &defender_crew,
        );
        let expected_hull_damage = 2.0 * 100_000.0 * 0.0025;
        assert!(
            ((defender.hull_health - with_infusion.defender_hull_remaining) - expected_hull_damage)
                .abs()
                < 1e-6,
            "expected exact Infusion hull damage {expected_hull_damage}, got {}",
            defender.hull_health - with_infusion.defender_hull_remaining
        );
    }
}
