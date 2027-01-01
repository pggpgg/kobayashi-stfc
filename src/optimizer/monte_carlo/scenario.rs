//! Scenario and candidate → combat input: SharedScenarioData, CrewInputs, build_crew_and_buffs.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use crate::combat::{
    attacker_crew_tal_assigned_captain_or_bridge, hostile_apex_barrier_bonus_from_defender_crew,
    hostile_apex_shred_bonus_from_defender_crew,
    hostile_crit_damage_floor_bonus_from_defender_crew,
    hostile_defender_mitigation_additive_factor_from_defender_crew, mitigation,
    mitigation_for_hostile, pierce_damage_through_bonus, Ability, AbilityClass, AbilityEffect,
    AttackerStats, Combatant, CrewConfiguration, CrewSeat, CrewSeatContext, DefenderStats,
    EnemyTypes, HostileMitigationParams, OpponentFactionTag, ShipType, TimingWindow,
    MITIGATION_CEILING, MITIGATION_FLOOR, NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use crate::data::building::{
    self, BuildingAttackerFaction, BuildingBonusContext, BuildingDefenderOpponent, BuildingMode,
    DEFAULT_BUILDINGS_INDEX_PATH,
};
use crate::data::building_bid_resolver::{
    load_bid_to_building_id, DEFAULT_STARBASE_MODULES_TRANSLATIONS_PATH,
};
use crate::data::data_registry::LcarsOfficerData;
use crate::data::forbidden_chaos;
use crate::data::hostile::{ship_class_to_type, HostileRecord};
use crate::data::hostile_ability_resolve::{
    hostile_abilities_to_defender_crew, hostile_ability_catalog_for_default_path,
};
use crate::data::import;
use crate::data::loader::{resolve_hostile, resolve_ship};
use crate::data::officer::{load_canonical_officers, Officer, DEFAULT_CANONICAL_OFFICERS_PATH};
use crate::data::profile::{
    apply_profile_piercing_to_attacker_stats,
    apply_profile_to_attacker_with_health_pool_and_target_weapon_bonus,
    apply_static_buffs_to_combatant, borg_alcove_hull_hp_bonus_fraction,
    borg_nanoplating_forbidden_tech_seats, borg_operating_table_forbidden_tech_seats,
    enaran_execution_post_chaos_tech_seats, forbidden_tech_derived_attack_phase_seats,
    forbidden_tech_level_tier_scaling_enabled_from_env, infusion_modulator_forbidden_tech_seats,
    load_profile, merge_building_bonuses_from_sources, merge_research_bonuses_into_profile,
    merge_ship_setup_research_bonuses_into_profile, merge_tech_fids_into_profile_with_level_tier,
    owned_ship_for_loadout, quantum_slipstream_forbidden_tech_round_start_seats,
    replace_research_setup_bonuses_with_native_snapshot, research_derived_attack_phase_seats,
    research_levels_by_rid_from_import, resolve_effective_tech_fids,
    ship_class_gated_torpedo_family_derived_seats,
    ship_class_gated_torpedo_family_hostile_accuracy_sum_for_resolved_ship,
    ship_class_gated_torpedo_family_hostile_shield_mitigation_sum_for_resolved_ship,
    ship_class_gated_torpedo_family_hull_hp_bonus_sum_for_resolved_ship,
    silicon_based_parasites_chaos_tech_seats, squadron_forbidden_tech_seats,
    take_static_health_pool_bonus, take_static_weapon_damage_pool_bonus,
    temporal_conduit_chaos_tech_seats, PlayerProfile, SupportBuffResearchGateState,
    USS_VOYAGER_SHIP_ID,
};
use crate::data::profile_index::{
    self, profile_path, BUFFS_IMPORTED, BUILDINGS_IMPORTED, FORBIDDEN_TECH_IMPORTED, PROFILE_JSON,
    RESEARCH_IMPORTED, ROSTER_IMPORTED, SHIPS_IMPORTED,
};
use crate::data::research::{
    cumulative_dual_gate_hull_shield_research_fractions, load_research_canonical_overrides,
    load_research_catalog, ResearchRecord, DEFAULT_RESEARCH_CANONICAL_PATH,
    DEFAULT_RESEARCH_CATALOG_PATH,
};
use crate::data::research_effect_spec_adapter::incoming_shield_mitigation_for_combat;
use crate::data::ship::ShipRecord;
use crate::data::ship_ability_resolve::ship_abilities_to_crew_seat_contexts;
use crate::data::support_buffs::{self, AppliedSupportBuffTrace, SupportBuffCatalog};
use crate::lcars::resolver::CrewResolver;
use crate::lcars::{resolve_crew_to_buff_set, BuffSet, ResolveOptions};
use crate::optimizer::crew_generator::{
    CrewCandidate, BRIDGE_SLOTS, MAX_BELOW_DECKS_SLOTS, MIN_BELOW_DECKS_SLOTS,
};
use std::path::Path;

use super::crew_resolution::{
    catalog_officer, hash_identifier, index_officers_by_name, normalize_lookup_key,
    roster_officer_ids_from_candidate, split_name_and_tier,
};

/// Optional user-provided engagement overrides layered on top of target inference.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScenarioEngagementOverride {
    /// Explicit [`crate::combat::EnemyType`] override (`None` = infer from target).
    pub enemy_type: Option<crate::combat::EnemyType>,
    /// Additive Wave Defense toggle (composes `[base_pve_type, EnemyType::Waves]`).
    pub wave_defense: bool,
    /// Tactical overworld context (open space, station, capture node, mining node, takeover).
    pub game_context: crate::combat::CombatGameContext,
    /// True when the attacker combatant is in the defending role (`SelfDefending` true,
    /// `SelfAttacking` false).
    pub attacker_is_defending: bool,
    /// True when the attacker combatant is docked at / defending its station (`SelfAtStation`).
    pub attacker_at_station: bool,
}

/// Who the defending combatant represents for canonical opponent-category conditions (`EnemyHostile` / `EnemyPlayer`).
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    serde::Serialize,
    serde::Deserialize,
    schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum DefenderOpponent {
    /// NPC hostile (default ship-vs-hostile optimizer); `EnemyHostile` gates pass.
    #[default]
    Hostile,
    /// Player ship (“PvP-shaped” toggle); `EnemyPlayer` gates pass. Stats may still come from a hostile id until real PvP symmetry exists.
    Player,
}

impl DefenderOpponent {
    pub fn defender_is_npc_hostile(self) -> bool {
        matches!(self, Self::Hostile)
    }

    pub fn defender_is_player_ship(self) -> bool {
        matches!(self, Self::Player)
    }
}

/// Ship-class torpedo family: add summed catalog accuracy fractions to [`PlayerProfile::bonuses`] when the
/// scenario defender is a hostile (per-fid values are resolved in profile helpers using `ship_rec`).
fn apply_class_gated_torpedo_family_hostile_accuracy_to_profile(
    profile: &mut PlayerProfile,
    defender_opponent: DefenderOpponent,
    acc_frac_sum: Option<f64>,
) {
    let Some(a) = acc_frac_sum else {
        return;
    };
    if defender_opponent != DefenderOpponent::Hostile {
        return;
    }
    if !a.is_finite() || a <= 0.0 {
        return;
    }
    let cur = profile.bonuses.get("accuracy").copied().unwrap_or(0.0);
    profile.bonuses.insert("accuracy".to_string(), cur + a);
}

/// Append the ship [`ShipRecord`]'s optional `abilities` as [`CrewSeatContext`] rows
/// (supported timing/`effect_type` only; see [`crate::data::ship_ability_resolve`]).
/// Called after officer seats so hull abilities use the same engine phases as DESIGN.md §3.6.
fn extend_crew_with_ship_abilities(
    seats: &mut Vec<CrewSeatContext>,
    ship_rec: Option<&ShipRecord>,
) {
    let Some(rec) = ship_rec else {
        return;
    };
    seats.extend(ship_abilities_to_crew_seat_contexts(
        rec.abilities.as_deref().unwrap_or(&[]),
    ));
}

/// Pull isolytic cascade fractions from merged LCARS/support static buffs so they are not dropped by
/// [`apply_static_buffs_to_combatant`] (which has no [`Combatant`] field for cascade).
fn take_isolytic_cascade_static_bonus(static_buffs: &mut HashMap<String, f64>) -> f64 {
    let a = static_buffs
        .remove("isolytic_cascade_damage")
        .unwrap_or(0.0);
    let b = static_buffs.remove("isolytic_cascade").unwrap_or(0.0);
    let s = a + b;
    if s.is_finite() {
        s.max(0.0)
    } else {
        0.0
    }
}

/// Profile + static isolytic cascade bonuses as one always-on attack-phase seat (additive with officer cascade).
fn extend_crew_with_isolytic_cascade_profile_and_static(
    seats: &mut Vec<CrewSeatContext>,
    profile: &PlayerProfile,
    static_cascade: f64,
) {
    let p = profile
        .bonuses
        .get("isolytic_cascade_damage")
        .copied()
        .unwrap_or(0.0);
    let v = p + static_cascade;
    if !v.is_finite() || v <= 0.0 {
        return;
    }
    seats.push(CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "profile_isolytic_cascade_damage".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::AttackPhase,
            boostable: false,
            effect: AbilityEffect::IsolyticCascadeDamageBonus(v),
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    });
}

/// Conditional account/building scalar: Apex Barrier only against player ships
/// when Tal is absent from the owning ship's Captain/Bridge seats.
fn apply_profile_player_apex_barrier_tal_gate(
    attacker: &mut Combatant,
    profile: &PlayerProfile,
    defender_opponent: DefenderOpponent,
    attacker_tal_assigned_captain_or_bridge: bool,
) {
    if defender_opponent != DefenderOpponent::Player || attacker_tal_assigned_captain_or_bridge {
        return;
    }
    let v = profile
        .bonuses
        .get("apex_barrier_vs_player_tal_not_on_bridge")
        .copied()
        .unwrap_or(0.0);
    if v.is_finite() && v != 0.0 {
        attacker.apex_barrier += v;
    }
}

/// Academy Remote Campus: Apex Barrier vs non-Armada NPC hostiles when Tal is not on bridge.
fn apply_profile_npc_hostile_apex_barrier_tal_gate(
    attacker: &mut Combatant,
    profile: &PlayerProfile,
    defender_opponent: DefenderOpponent,
    defender_ship_type: ShipType,
    attacker_tal_assigned_captain_or_bridge: bool,
) {
    if defender_opponent != DefenderOpponent::Hostile
        || attacker_tal_assigned_captain_or_bridge
        || defender_ship_type == ShipType::Armada
    {
        return;
    }
    let v = profile
        .bonuses
        .get("apex_barrier_vs_npc_hostile_tal_not_on_bridge")
        .copied()
        .unwrap_or(0.0);
    if v.is_finite() && v != 0.0 {
        attacker.apex_barrier += v;
    }
}

fn apply_profile_conditional_apex_barrier_gates(
    attacker: &mut Combatant,
    profile: &PlayerProfile,
    defender_opponent: DefenderOpponent,
    defender_ship_type: ShipType,
    attacker_tal_assigned_captain_or_bridge: bool,
) {
    apply_profile_player_apex_barrier_tal_gate(
        attacker,
        profile,
        defender_opponent,
        attacker_tal_assigned_captain_or_bridge,
    );
    apply_profile_npc_hostile_apex_barrier_tal_gate(
        attacker,
        profile,
        defender_opponent,
        defender_ship_type,
        attacker_tal_assigned_captain_or_bridge,
    );
}

/// Building/profile conditional effect: reduce incoming crit damage from opponent player ships.
/// Implemented as an always-on combat-begin seat in PvP scenarios.
fn extend_crew_with_player_crit_damage_reduction_profile_bonus(
    seats: &mut Vec<CrewSeatContext>,
    profile: &PlayerProfile,
    defender_opponent: DefenderOpponent,
) {
    if defender_opponent != DefenderOpponent::Player {
        return;
    }
    let v = profile
        .bonuses
        .get("player_crit_damage_reduction")
        .copied()
        .unwrap_or(0.0);
    if !v.is_finite() || v <= 0.0 {
        return;
    }
    seats.push(CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "profile_player_crit_damage_reduction".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::CombatBegin,
            boostable: false,
            effect: AbilityEffect::HostileCritDamageReduction {
                reduction: v.clamp(0.0, 0.95),
                duration_rounds: crate::combat::types::MAX_COMBAT_ROUNDS,
                additive_percentage_points: false,
                stacks: false,
            },
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    });
}

/// Building/profile conditional effect: Starfleet Academy Remote Campus Critical Mitigation
/// rating against Academy `[ACAD]` hostiles (Academy Space and Duo Wave Defense).
fn extend_crew_with_academy_crit_mitigation_profile_bonus(
    seats: &mut Vec<CrewSeatContext>,
    profile: &PlayerProfile,
    defender_opponent: DefenderOpponent,
) {
    if defender_opponent != DefenderOpponent::Hostile {
        return;
    }
    let v = profile
        .bonuses
        .get("academy_crit_mitigation_rating")
        .copied()
        .unwrap_or(0.0);
    if !v.is_finite() || v <= 0.0 {
        return;
    }
    seats.push(CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "profile_academy_crit_mitigation_rating".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::CombatBegin,
            boostable: false,
            effect: AbilityEffect::CritMitigationRating(v),
            condition: Some(crate::combat::AbilityCondition::And(vec![
                crate::combat::AbilityCondition::DefenderIsNpcHostile,
                crate::combat::AbilityCondition::DefenderHostileTagsAllPresent {
                    required_mask: crate::combat::hostile_tags::HOSTILE_TAG_MASK_ACADEMY,
                },
            ])),
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    });
}
/// the opponent player's `player_crit_damage_reduction` profile bonus reduces the attacker's
/// **outbound** crit. Implemented by pushing a `HostileCritDamageReduction` ability onto the
/// **defender's** crew; the engine reads from `defender_crew` at the attacker's per-shot crit
/// resolution site and clamps the reduced multiplier against `attacker.crit_damage_floor`.
fn extend_defender_crew_with_opponent_crit_damage_reduction_profile_bonus(
    defender_seats: &mut Vec<CrewSeatContext>,
    opponent_profile: &PlayerProfile,
    defender_opponent: DefenderOpponent,
) {
    if defender_opponent != DefenderOpponent::Player {
        return;
    }
    let v = opponent_profile
        .bonuses
        .get("player_crit_damage_reduction")
        .copied()
        .unwrap_or(0.0);
    if !v.is_finite() || v <= 0.0 {
        return;
    }
    defender_seats.push(CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "opponent_profile_player_crit_damage_reduction".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::CombatBegin,
            boostable: false,
            effect: AbilityEffect::HostileCritDamageReduction {
                reduction: v.clamp(0.0, 0.95),
                duration_rounds: crate::combat::types::MAX_COMBAT_ROUNDS,
                additive_percentage_points: false,
                stacks: false,
            },
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    });
}

/// [`AttackerStats`] for mitigation against an explicit opponent category: ship components,
/// profile piercing-stat multipliers, LCARS static keys (`accuracy`, `accuracy_cb_mult` from
/// passive or combat-begin `stat_modify`), and combat-begin hull [`ShipAbility`] accuracy.
fn effective_attacker_stats_for_mitigation_against(
    ship_rec: &ShipRecord,
    profile: &PlayerProfile,
    static_buffs: &HashMap<String, f64>,
    defender_ship_type: ShipType,
    defender_is_npc_hostile: bool,
    defender_is_player_ship: bool,
) -> AttackerStats {
    let mut s = ship_rec.to_attacker_stats();
    apply_profile_piercing_to_attacker_stats(&mut s, profile, ship_rec.faction.as_deref());
    s.accuracy *= 1.0
        + crate::data::ship_ability_resolve::sum_combat_begin_accuracy_from_ship_abilities_for_opponent(
            ship_rec.abilities.as_deref().unwrap_or(&[]),
            defender_ship_type,
            defender_is_npc_hostile,
            defender_is_player_ship,
        );
    s.accuracy += static_buffs.get("accuracy").copied().unwrap_or(0.0);
    let cbm = static_buffs.get("accuracy_cb_mult").copied().unwrap_or(1.0);
    if cbm.is_finite() && cbm > 0.0 {
        s.accuracy *= cbm;
    }
    s
}

/// [`AttackerStats`] for hostile mitigation: ship components, profile
/// piercing-stat multipliers, LCARS static keys (`accuracy`, `accuracy_cb_mult` from passive or combat-begin
/// `stat_modify`), and combat-begin hull [`ShipAbility`] accuracy.
pub(crate) fn effective_attacker_stats_for_mitigation(
    ship_rec: &ShipRecord,
    profile: &PlayerProfile,
    static_buffs: &HashMap<String, f64>,
    defender_ship_type: ShipType,
) -> AttackerStats {
    effective_attacker_stats_for_mitigation_against(
        ship_rec,
        profile,
        static_buffs,
        defender_ship_type,
        true,
        false,
    )
}

/// Merge optional per-weapon piercing/accuracy from [`crate::data::ship::WeaponRecord`] with tier
/// aggregates, then apply the same piercing bonuses as [`effective_attacker_stats_for_mitigation_against`].
fn effective_attacker_stats_for_ship_weapon_row_against(
    ship_rec: &ShipRecord,
    row: Option<&crate::data::ship::WeaponRecord>,
    profile: &PlayerProfile,
    static_buffs: &HashMap<String, f64>,
    defender_ship_type: ShipType,
    defender_is_npc_hostile: bool,
    defender_is_player_ship: bool,
) -> AttackerStats {
    let base = ship_rec.to_attacker_stats();
    let mut s = if let Some(w) = row {
        AttackerStats {
            armor_piercing: w.armor_piercing.unwrap_or(base.armor_piercing),
            shield_piercing: w.shield_piercing.unwrap_or(base.shield_piercing),
            accuracy: w.accuracy.unwrap_or(base.accuracy),
        }
    } else {
        base
    };
    apply_profile_piercing_to_attacker_stats(&mut s, profile, ship_rec.faction.as_deref());
    s.accuracy *= 1.0
        + crate::data::ship_ability_resolve::sum_combat_begin_accuracy_from_ship_abilities_for_opponent(
            ship_rec.abilities.as_deref().unwrap_or(&[]),
            defender_ship_type,
            defender_is_npc_hostile,
            defender_is_player_ship,
        );
    s.accuracy += static_buffs.get("accuracy").copied().unwrap_or(0.0);
    let cbm = static_buffs.get("accuracy_cb_mult").copied().unwrap_or(1.0);
    if cbm.is_finite() && cbm > 0.0 {
        s.accuracy *= cbm;
    }
    s
}

/// Merge optional per-weapon piercing/accuracy from [`crate::data::ship::WeaponRecord`] with tier
/// aggregates for NPC hostile targets.
fn effective_attacker_stats_for_ship_weapon_row(
    ship_rec: &ShipRecord,
    row: Option<&crate::data::ship::WeaponRecord>,
    profile: &PlayerProfile,
    static_buffs: &HashMap<String, f64>,
    defender_ship_type: ShipType,
) -> AttackerStats {
    effective_attacker_stats_for_ship_weapon_row_against(
        ship_rec,
        row,
        profile,
        static_buffs,
        defender_ship_type,
        true,
        false,
    )
}

/// When normalized weapon rows include per-component piercing or accuracy, set each
/// [`WeaponStats::pierce`] to the toolbox damage-through term for that row vs this hostile.
/// Mitigation for the fight still uses tier-averaged [`ShipRecord::to_attacker_stats`] (unchanged).
pub(crate) fn ship_weapons_with_resolved_pierce_through(
    ship_rec: &ShipRecord,
    hostile_rec: &HostileRecord,
    profile: &PlayerProfile,
    static_buffs: &HashMap<String, f64>,
) -> Vec<crate::combat::WeaponStats> {
    let mut weapons = ship_rec.to_weapons();
    let Some(rows) = ship_rec.weapons.as_ref() else {
        return weapons;
    };
    if rows.is_empty() || weapons.is_empty() {
        return weapons;
    }
    let any = rows
        .iter()
        .any(|w| w.armor_piercing.is_some() || w.shield_piercing.is_some() || w.accuracy.is_some());
    if !any {
        return weapons;
    }
    let ship_type = hostile_rec.ship_type_for_combat();
    let defender = hostile_rec.to_defender_stats();
    for (i, w) in weapons.iter_mut().enumerate() {
        let row = rows.get(i);
        let has_row = row.is_some_and(|r| {
            r.armor_piercing.is_some() || r.shield_piercing.is_some() || r.accuracy.is_some()
        });
        if !has_row {
            continue;
        }
        let stats = effective_attacker_stats_for_ship_weapon_row(
            ship_rec,
            row,
            profile,
            static_buffs,
            ship_type,
        );
        w.pierce = Some(pierce_damage_through_bonus(defender, stats, ship_type));
    }
    weapons
}

/// Attacker outbound weapons with per-row pierce vs a player defender ship.
pub(crate) fn ship_weapons_with_pierce_vs_defender_ship(
    ship_rec: &ShipRecord,
    defender_ship: &ShipRecord,
    profile: &PlayerProfile,
    static_buffs: &HashMap<String, f64>,
) -> Vec<crate::combat::WeaponStats> {
    let mut weapons = ship_rec.to_weapons();
    let defender_stats = defender_ship.to_defender_stats();
    let ship_type = defender_ship.ship_type();
    let Some(rows) = ship_rec.weapons.as_ref() else {
        return weapons;
    };
    if rows.is_empty() || weapons.is_empty() {
        return weapons;
    }
    let any = rows
        .iter()
        .any(|w| w.armor_piercing.is_some() || w.shield_piercing.is_some() || w.accuracy.is_some());
    if !any {
        return weapons;
    }
    for (i, w) in weapons.iter_mut().enumerate() {
        let row = rows.get(i);
        let has_row = row.is_some_and(|r| {
            r.armor_piercing.is_some() || r.shield_piercing.is_some() || r.accuracy.is_some()
        });
        if !has_row {
            continue;
        }
        let stats = effective_attacker_stats_for_ship_weapon_row_against(
            ship_rec,
            row,
            profile,
            static_buffs,
            ship_type,
            false,
            true,
        );
        w.pierce = Some(pierce_damage_through_bonus(
            defender_stats,
            stats,
            ship_type,
        ));
    }
    weapons
}

pub(crate) fn mitigation_and_pierce_for_player_vs_hostile(
    ship_rec: &ShipRecord,
    hostile_rec: &HostileRecord,
    profile: &PlayerProfile,
    static_buffs: &HashMap<String, f64>,
) -> (f64, f64) {
    let ship_type = hostile_rec.ship_type_for_combat();
    let attacker_stats =
        effective_attacker_stats_for_mitigation(ship_rec, profile, static_buffs, ship_type);
    let defender_stats = hostile_rec.to_defender_stats();
    let defender_mitigation = mitigation_for_hostile(
        defender_stats,
        attacker_stats,
        ship_type,
        hostile_rec.mystery_mitigation_factor.unwrap_or(0.0),
        hostile_rec.mitigation_floor.unwrap_or(MITIGATION_FLOOR),
        hostile_rec.mitigation_ceiling.unwrap_or(MITIGATION_CEILING),
    );
    let pierce = pierce_damage_through_bonus(defender_stats, attacker_stats, ship_type);
    (defender_mitigation, pierce)
}

fn player_inbound_mitigation_params(
    ship_rec: &ShipRecord,
    hostile_rec: &HostileRecord,
) -> HostileMitigationParams {
    HostileMitigationParams {
        round_native_defense_stats: false,
        defender_stats: ship_rec.to_defender_stats(),
        weapon_pierce_defender_stats: None,
        base_attacker_stats: hostile_rec.to_attacker_stats(),
        profile_piercing_fractions: None,
        base_attacker_weapon_stats: hostile_rec.counter_weapon_attacker_stats(),
        ship_type: ship_rec.ship_type(),
        mystery_mitigation_factor: 0.0,
        floor: MITIGATION_FLOOR,
        ceiling: MITIGATION_CEILING,
    }
}

fn player_inbound_mitigation_params_from_shared(
    ship_rec: &ShipRecord,
    shared: &SharedScenarioData,
) -> Option<HostileMitigationParams> {
    if let Some(hostile_rec) = shared.hostile_rec.as_ref() {
        return Some(player_inbound_mitigation_params(ship_rec, hostile_rec));
    }
    let opponent = shared.defender_ship_rec.as_ref()?;
    let profile = shared.defender_profile.as_ref()?;
    let stats = effective_attacker_stats_for_mitigation_against(
        opponent,
        profile,
        &shared.player_defender_static_buffs,
        ship_rec.ship_type(),
        false,
        true,
    );
    let weapons = opponent
        .weapons
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|row| {
            effective_attacker_stats_for_ship_weapon_row_against(
                opponent,
                Some(row),
                profile,
                &shared.player_defender_static_buffs,
                ship_rec.ship_type(),
                false,
                true,
            )
        })
        .collect();
    Some(HostileMitigationParams {
        round_native_defense_stats: false,
        defender_stats: ship_rec.to_defender_stats(),
        weapon_pierce_defender_stats: None,
        base_attacker_stats: stats,
        profile_piercing_fractions: Some(crate::data::profile::profile_piercing_fractions(
            profile,
            opponent.faction.as_deref(),
        )),
        base_attacker_weapon_stats: weapons,
        ship_type: ship_rec.ship_type(),
        mystery_mitigation_factor: 0.0,
        floor: MITIGATION_FLOOR,
        ceiling: MITIGATION_CEILING,
    })
}

/// Outbound mitigation and pierce for player attacker vs player defender ship (no hostile mystery factor).
pub fn mitigation_and_pierce_for_player_vs_player(
    attacker_ship: &ShipRecord,
    defender_ship: &ShipRecord,
    attacker_profile: &PlayerProfile,
    static_buffs: &HashMap<String, f64>,
) -> (f64, f64) {
    let ship_type = defender_ship.ship_type();
    let attacker_stats = effective_attacker_stats_for_mitigation_against(
        attacker_ship,
        attacker_profile,
        static_buffs,
        ship_type,
        false,
        true,
    );
    let defender_stats = defender_ship.to_defender_stats();
    let defender_mitigation = mitigation_for_hostile(
        defender_stats,
        attacker_stats,
        ship_type,
        0.0,
        MITIGATION_FLOOR,
        MITIGATION_CEILING,
    );
    let pierce = pierce_damage_through_bonus(defender_stats, attacker_stats, ship_type);
    (defender_mitigation, pierce)
}

/// Per-weapon pierce for defender ship counter-fire vs attacker hull class.
pub(crate) fn ship_weapons_with_pierce_vs_player_defender(
    defender_ship: &ShipRecord,
    defender_profile: &PlayerProfile,
    defender_static_buffs: &HashMap<String, f64>,
    attacker_ship_type: ShipType,
    attacker_defender_stats: DefenderStats,
) -> Vec<crate::combat::WeaponStats> {
    let mut weapons = defender_ship.to_weapons();
    let Some(rows) = defender_ship.weapons.as_ref() else {
        let stats = effective_attacker_stats_for_mitigation_against(
            defender_ship,
            defender_profile,
            defender_static_buffs,
            attacker_ship_type,
            false,
            true,
        );
        let pierce =
            pierce_damage_through_bonus(attacker_defender_stats, stats, attacker_ship_type);
        for w in &mut weapons {
            if w.pierce.is_none() {
                w.pierce = Some(pierce);
            }
        }
        return weapons;
    };
    if rows.is_empty() || weapons.is_empty() {
        return weapons;
    }
    for (i, w) in weapons.iter_mut().enumerate() {
        let row = rows.get(i);
        let stats = effective_attacker_stats_for_ship_weapon_row_against(
            defender_ship,
            row,
            defender_profile,
            defender_static_buffs,
            attacker_ship_type,
            false,
            true,
        );
        w.pierce = Some(pierce_damage_through_bonus(
            attacker_defender_stats,
            stats,
            attacker_ship_type,
        ));
    }
    weapons
}

/// Ship-vs-ship defender [`Combatant`] (counter-fire uses defender weapons vs attacker `to_defender_stats`).
fn defender_combatant_from_ship_record(
    defender_lookup_id: &str,
    defender_ship: &ShipRecord,
    defender_mitigation: f64,
    attacker_ship_type: ShipType,
    attacker_defender_stats: DefenderStats,
    defender_profile: &PlayerProfile,
    defender_static_buffs: &HashMap<String, f64>,
) -> Combatant {
    let weapons = ship_weapons_with_pierce_vs_player_defender(
        defender_ship,
        defender_profile,
        defender_static_buffs,
        attacker_ship_type,
        attacker_defender_stats,
    );
    let attack = if weapons.is_empty() {
        defender_ship.attack
    } else {
        0.0
    };
    let counter_stats = effective_attacker_stats_for_mitigation(
        defender_ship,
        defender_profile,
        defender_static_buffs,
        attacker_ship_type,
    );
    let pierce =
        pierce_damage_through_bonus(attacker_defender_stats, counter_stats, attacker_ship_type);
    Combatant {
        id: defender_lookup_id.to_string(),
        attack,
        mitigation: defender_mitigation,
        armor: 0.0,
        shield_deflection: 0.0,
        dodge: 0.0,
        damage_reduction: 0.0,
        pierce,
        crit_chance: defender_ship.crit_chance,
        crit_multiplier: defender_ship.combat_crit_multiplier(),
        crit_damage_floor: 0.0,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: defender_ship.health_with_launch_bonuses().0,
        shield_health: defender_ship.health_with_launch_bonuses().1,
        shield_mitigation: defender_ship.shield_mitigation.unwrap_or(0.8),
        apex_barrier: 0.0,
        apex_shred: defender_ship.apex_shred,
        isolytic_damage: defender_ship.isolytic_damage,
        isolytic_defense: 0.0,
        weapons,
        hostile_mitigation_params: None,
    }
}

/// PvP scenario: fixed defender player ship + opponent profile (optimize searches attacker crews only).
#[derive(Debug, Clone)]
pub struct PvpScenarioParams {
    pub defender_ship: String,
    pub defender_ship_tier: Option<u32>,
    pub defender_ship_level: Option<u32>,
    pub defender_profile_id: String,
}

/// Build PvP params when API validation has already ensured `defender_profile_id` is present.
pub fn pvp_scenario_params_from_api_fields(
    defender_ship: Option<&str>,
    defender_ship_tier: Option<u32>,
    defender_ship_level: Option<u32>,
    defender_profile_id: Option<&str>,
) -> Option<PvpScenarioParams> {
    let ds = defender_ship?.trim();
    if ds.is_empty() {
        return None;
    }
    let pid = defender_profile_id?.trim();
    if pid.is_empty() {
        return None;
    }
    Some(PvpScenarioParams {
        defender_ship: ds.to_string(),
        defender_ship_tier,
        defender_ship_level,
        defender_profile_id: pid.to_string(),
    })
}

/// Defender [`Combatant`] from [`HostileRecord`], including weapons and pierce/crit used on the
/// engine’s counter-attack path (see `engine.rs` — hostile fire vs player).
///
/// Raw player defenses and hostile piercing enter the counter-fire mitigation
/// context. Setup grants no additional scalar or per-weapon pierce bonus.
fn defender_combatant_from_hostile_record(
    hostile_lookup_id: &str,
    hostile_rec: &HostileRecord,
    defender_mitigation: f64,
    player_ship_type: ShipType,
    player_defender: DefenderStats,
    hostile_mitigation_params: Option<HostileMitigationParams>,
) -> Combatant {
    let weapons = hostile_rec.weapons_for_counter_attack(player_ship_type, player_defender);
    let attack = if weapons.is_empty() {
        hostile_rec.scalar_attack_fallback()
    } else {
        0.0
    };
    let pierce = hostile_rec.counter_pierce_damage_through_bonus(player_ship_type, player_defender);
    let crit_chance = hostile_rec.crit_chance.clamp(0.0, 1.0);
    let native_crit_multiplier = hostile_rec.combat_crit_multiplier();
    let crit_multiplier = if native_crit_multiplier.is_finite() && native_crit_multiplier > 0.0 {
        native_crit_multiplier
    } else {
        1.0
    };
    Combatant {
        id: hostile_lookup_id.to_string(),
        attack,
        mitigation: defender_mitigation,
        armor: 0.0,
        shield_deflection: 0.0,
        dodge: 0.0,
        damage_reduction: 0.0,
        pierce,
        crit_chance,
        crit_multiplier,
        crit_damage_floor: 0.0,
        proc_chance: 0.0,
        proc_multiplier: 1.0,
        end_of_round_damage: 0.0,
        hull_health: hostile_rec.hull_health,
        shield_health: hostile_rec.shield_health,
        shield_mitigation: hostile_rec.shield_mitigation.unwrap_or(0.8),
        apex_barrier: hostile_rec.apex_barrier,
        apex_shred: 0.0,
        isolytic_damage: 0.0,
        isolytic_defense: hostile_rec.isolytic_defense,
        weapons,
        hostile_mitigation_params,
    }
}

/// Resolve an officer name or id (with optional `(TN)` tier suffix) to its LCARS id via a
/// `name_to_id` map. The single source of truth for the name→id step, shared by
/// [`build_crew_and_buffs`] and [`unresolved_officer_names`] so the diagnostic can't drift from
/// what the combat path actually resolves.
pub(crate) fn resolve_officer_name(
    name_to_id: &HashMap<String, String>,
    name: &str,
) -> Option<String> {
    name_to_id
        .get(&normalize_lookup_key(&split_name_and_tier(name).0))
        .cloned()
}

/// Officer names on `candidate` (captain + bridge + below decks) that don't resolve to an LCARS
/// officer id — skipping empty / placeholder ("--") slots and de-duplicating. Because it uses the
/// same resolution as the combat path, it faithfully reports officers that would contribute no
/// combat effects. Expected to be **empty** for any roster-legal crew (the canonical roster and the
/// LCARS model derive from the same source); a non-empty result flags a canonical↔LCARS drift or a
/// name-alias gap rather than normal operation.
pub(crate) fn unresolved_officer_names(
    candidate: &CrewCandidate,
    name_to_id: &HashMap<String, String>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut check = |raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "--" {
            return;
        }
        if resolve_officer_name(name_to_id, trimmed).is_none() {
            let display = split_name_and_tier(trimmed).0;
            if !out.iter().any(|n| n == &display) {
                out.push(display);
            }
        }
    };
    check(&candidate.captain);
    candidate.bridge.iter().for_each(|n| check(n));
    candidate.below_decks.iter().for_each(|n| check(n));
    out
}

/// [`unresolved_officer_names`] for a candidate, resolved against the registry's LCARS officers.
/// Returns empty when officer data failed to load (nothing to classify against).
pub fn unresolved_officers_for_candidate(
    registry: &crate::data::data_registry::DataRegistry,
    candidate: &CrewCandidate,
) -> Vec<String> {
    let Some(index) = registry.lcars_index() else {
        return Vec::new();
    };
    unresolved_officer_names(candidate, &index.name_to_id)
}

/// Pre-resolved data for (ship, hostile) shared across all candidates in one Monte Carlo run.
#[derive(Clone)]
pub(crate) struct SharedScenarioData {
    pub ship: String,
    pub hostile: String,
    pub officer_index: Arc<HashMap<String, Officer>>,
    pub profile: PlayerProfile,
    pub lcars_data: Option<Arc<LcarsOfficerData>>,
    pub resolve_options: ResolveOptions,
    pub ship_rec: Option<ShipRecord>,
    pub hostile_rec: Option<HostileRecord>,
    pub cached_defender: Option<Combatant>,
    pub cached_rounds: Option<u32>,
    pub cached_defender_hull: Option<f64>,
    pub cached_pierce: Option<f64>,
    pub cached_defender_mitigation: Option<f64>,
    /// True when ship or hostile did not resolve from data and [`scenario_to_combat_input_from_shared`]
    /// uses hashed placeholder combatants instead of registry-backed stats.
    pub using_placeholder_combatants: bool,
    /// Resolved support buff ids (after exclusive-group rules).
    pub resolved_support_buffs: Vec<String>,
    /// Display/debug metadata for resolved support buffs, included in trace replay output.
    pub applied_support_buffs: Vec<AppliedSupportBuffTrace>,
    /// Static combat keys from support buff definitions; merged with crew LCARS static buffs on the attacker.
    pub support_static_buffs: HashMap<String, f64>,
    /// Support buff `static_bonuses` that apply to the defender only when [`Self::defender_opponent`] is [`DefenderOpponent::Player`].
    pub support_defender_static_buffs: HashMap<String, f64>,
    /// Alliance debuffs on the attacker in PvP (`defender_alliance_debuffs` request field).
    pub support_attacker_debuff_static_buffs: HashMap<String, f64>,
    /// Request ids not present in the support buff catalog (for API warnings).
    pub unknown_support_buff_ids: Vec<String>,
    pub resolved_defender_support_buffs: Vec<String>,
    pub resolved_defender_alliance_debuffs: Vec<String>,
    pub unknown_defender_support_buff_ids: Vec<String>,
    pub unknown_defender_alliance_debuffs_ids: Vec<String>,
    pub applied_defender_support_buffs: Vec<AppliedSupportBuffTrace>,
    pub applied_defender_alliance_debuffs: Vec<AppliedSupportBuffTrace>,
    /// Conditional research (`crit_chance` / `crit_damage` with hull/faction/morale/etc. gates).
    pub research_derived_seats: Vec<CrewSeatContext>,
    /// Native CombatStart defense and offensive account buffs, distinct from launch pools.
    pub native_defense_derived_seats: Vec<CrewSeatContext>,
    /// Selects native integer defense rounding only when active native source
    /// rows contribute to the launch or CombatStart defense pools.
    pub native_defense_rounding: bool,
    /// Borg Alcove attack-phase crit seats, Quantum Slipstream round-start debuff, ship-class torpedo family
    /// (S31 / Control Seeker / Dual Photon) combat-begin / attack-phase seats; hull extras via
    /// [`Self::borg_alcove_hull_hp_bonus`] and [`Self::class_gated_torpedo_family_hull_hp_bonus`].
    pub forbidden_tech_derived_seats: Vec<CrewSeatContext>,
    /// Borg Alcove hull catalog bonus (fraction) when tech is equipped; multiply Voyager hull only in scenario build.
    pub borg_alcove_hull_hp_bonus: Option<f64>,
    /// Sum of hull catalog bonuses for equipped torpedo-family techs matching the resolved ship hull class.
    pub class_gated_torpedo_family_hull_hp_bonus: Option<f64>,
    /// Sum of shield deflection adds for matching-hull family techs; applied vs **hostile** (`defender_opponent`).
    pub class_gated_torpedo_family_hostile_shield_mitigation_sum: Option<f64>,
    /// Canonical `EnemyHostile` / `EnemyPlayer` condition context for the defending side.
    pub defender_opponent: DefenderOpponent,
    /// Resolved player hull owner faction for research / analytical gates (`ShipRecord::faction`).
    pub attacker_owner_faction: OpponentFactionTag,
    /// Extra `hull_hp` fraction from research gated on **both** owner faction and `defender_faction` (scenario-only).
    pub dual_gate_research_hull_hp: f64,
    /// Extra `shield_hp` fraction from dual-gated research (same semantics as [`Self::dual_gate_research_hull_hp`]).
    pub dual_gate_research_shield_hp: f64,
    /// STFC engagement tags for [`crate::combat::SimulationConfig::engagement_enemy_types`] (armada solo/group, …).
    pub engagement_enemy_types: EnemyTypes,
    /// Unified resolved combat context (opponent kind, engagement tags, reconciled combat
    /// defender ship_type, outpost/armada target flags).
    pub combat_context: crate::data::officer_eligibility::ResolvedCombatContext,
    /// Optional hostile level for canonical `TargetMaxLevel`.
    pub defender_level: Option<u32>,
    /// Incoming (counter-fire) shield mitigation from canonical research (e.g. KSG early-round SM).
    pub incoming_shield_mitigation_bonus: f64,
    pub incoming_shield_mitigation_bonus_rounds: u32,
    /// Optional defender-side officer seats (LCARS); merged after hostile ship abilities in combat input.
    pub player_defender_officer_seats: Vec<CrewSeatContext>,
    /// Static buff map from optional defender officer LCARS; merged onto defender [`Combatant`] at scenario build.
    pub player_defender_static_buffs: HashMap<String, f64>,
    /// Summed A/D/H from optional defender officer crew (PvP defender-side officer-stat pipeline).
    pub defender_officer_stat_totals: crate::combat::CrewOfficerStatTotals,
    /// Captain + bridge subset of [`Self::defender_officer_stat_totals`].
    pub defender_bridge_officer_stat_totals: crate::combat::CrewOfficerStatTotals,
    pub defender_officer_stat_rows: Vec<crate::lcars::resolver::CrewedOfficerStats>,
    /// Conditional / `target: enemy` officer-stat rows from defender crew (Phase 4b/4c).
    pub defender_pending_officer_stat_contributions:
        Vec<crate::lcars::PendingOfficerStatContribution>,
    /// When set, defender stats come from [`Self::defender_ship_rec`] + [`Self::defender_profile`] (ship-vs-ship PvP).
    pub pvp: Option<PvpScenarioParams>,
    pub defender_ship_rec: Option<ShipRecord>,
    pub defender_profile: Option<PlayerProfile>,
    /// Incoming shield mitigation on the **attacker** from counter-fire (defender profile research).
    pub defender_incoming_shield_mitigation_bonus: f64,
    pub defender_incoming_shield_mitigation_bonus_rounds: u32,
    /// Installed bay, flat tier additions and applicable profile cargo bonuses.
    pub cargo_hold: Option<crate::data::cargo::CargoHold>,
    pub splicer_bonuses: crate::optimizer::loot::SplicerBonuses,
    pub revenant_loot_bonuses: crate::optimizer::loot::RevenantLootBonuses,
    pub armada_pillager_bonus: f64,
    pub black_flag_bonus: f64,
    /// Upstream resource id → English display name for farming loot summaries.
    pub resource_names: std::sync::Arc<HashMap<u64, String>>,
    /// Single-fight search objective determines which loot profile and summary to compute.
    pub single_fight_objective: crate::optimizer::OptimizationObjective,
}

fn attacker_owner_faction_from_ship(ship_rec: Option<&ShipRecord>) -> OpponentFactionTag {
    ship_rec
        .and_then(|s| s.faction.as_deref())
        .and_then(OpponentFactionTag::from_data_slug)
        .unwrap_or(OpponentFactionTag::Unknown)
}

fn dual_gate_hull_shield_for_scenario(
    catalog: Option<&crate::data::research::ResearchCatalog>,
    imported_research: &[import::ResearchEntry],
    exclude_canonical_rids: &HashSet<i64>,
    ship_rec: Option<&ShipRecord>,
    defender_faction: OpponentFactionTag,
) -> (f64, f64) {
    let Some(cat) = catalog else {
        return (0.0, 0.0);
    };
    let mut levels = research_levels_by_rid_from_import(imported_research);
    levels.retain(|rid, _| !exclude_canonical_rids.contains(rid));
    let records: Vec<&ResearchRecord> = cat
        .items
        .iter()
        .filter(|r| levels.contains_key(&r.rid))
        .collect();
    cumulative_dual_gate_hull_shield_research_fractions(
        &records,
        &levels,
        ship_rec.and_then(|s| s.faction.as_deref()),
        defender_faction,
    )
}

fn defender_faction_tag_for_scenario(
    hostile_rec: Option<&HostileRecord>,
    defender_ship_rec: Option<&ShipRecord>,
) -> OpponentFactionTag {
    if let Some(h) = hostile_rec {
        return h.opponent_faction_tag();
    }
    defender_ship_rec
        .and_then(|s| s.faction.as_deref())
        .and_then(OpponentFactionTag::from_data_slug)
        .unwrap_or(OpponentFactionTag::Unknown)
}

fn apply_dual_gate_hull_shield_research(attacker: &mut Combatant, shared: &SharedScenarioData) {
    if shared.dual_gate_research_hull_hp != 0.0 {
        attacker.hull_health *= 1.0 + shared.dual_gate_research_hull_hp;
    }
    if shared.dual_gate_research_shield_hp != 0.0 {
        attacker.shield_health *= 1.0 + shared.dual_gate_research_shield_hp;
    }
}

impl SharedScenarioData {
    /// Reconciled defender hull class for ability conditions and mitigation (Armada when the
    /// resolved engagement is Group/Solo/Outpost Armada; triangle/survey hull class otherwise).
    pub(crate) fn defender_ship_type_for_combat(&self) -> ShipType {
        if let Some(st) = self.combat_context.combat_defender_ship_type {
            return st;
        }
        if let Some(ref ds) = self.defender_ship_rec {
            return ds.ship_type();
        }
        self.hostile_rec
            .as_ref()
            .map(|h| h.ship_type_for_combat())
            .unwrap_or(ShipType::Battleship)
    }

    /// Resolved defender faction for combat conditions (hostile faction, falling back to defending
    /// player ship faction in PvP).
    pub(crate) fn defender_faction_for_combat(&self) -> OpponentFactionTag {
        defender_faction_tag_for_scenario(
            self.hostile_rec.as_ref(),
            self.defender_ship_rec.as_ref(),
        )
    }

    pub(crate) fn is_pvp(&self) -> bool {
        self.pvp.is_some()
    }

    /// Whether ship and defender come from data. Otherwise fights use hashed placeholder combatants.
    fn has_resolved_combatants(&self) -> bool {
        self.ship_rec.is_some()
            && self.cached_defender.is_some()
            && self.cached_rounds.is_some()
            && self.cached_defender_hull.is_some()
    }

    /// Hostile tag bitmask for [`crate::combat::SimulationConfig::defender_hostile_tag_mask`] (0 when no hostile record or no tags).
    pub(crate) fn defender_hostile_tag_mask_for_combat(&self) -> u32 {
        self.hostile_rec
            .as_ref()
            .map(|h| h.hostile_tag_mask())
            .unwrap_or(0)
    }

    /// Player hull class for hostile-side ability conditions (defaults when no ship record).
    pub(crate) fn attacker_ship_type_for_combat(&self) -> ShipType {
        self.ship_rec
            .as_ref()
            .map(|s| ship_class_to_type(&s.ship_class))
            .unwrap_or(ShipType::Battleship)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct CombatSimulationInput {
    pub attacker: Combatant,
    pub defender: Combatant,
    /// Defender-side effects (hostile upstream abilities) applied to return fire.
    /// Empty by default; populated only when a hostile ability id is mapped in the hostile ability catalog.
    pub defender_crew: CrewConfiguration,
    pub crew: CrewConfiguration,
    pub rounds: u32,
    pub defender_hull: f64,
    pub base_seed: u64,
    /// Copied into [`crate::combat::SimulationConfig::weapon_damage_profile_additive_pool`] when set
    /// (e.g. from `KOBAYASHI_WEAPON_DAMAGE_ADDITIVE_POOL=1` at scenario build).
    pub weapon_damage_profile_additive_pool: Option<f64>,
    /// Profile `weapon_damage` fraction `p` for [`crate::combat::SimulationConfig::profile_weapon_damage_fraction`].
    pub profile_weapon_damage_fraction: f64,
    /// Symmetric PvP defender `weapon_damage` fraction `p_def` for [`crate::combat::SimulationConfig::defender_profile_weapon_damage_fraction`].
    pub defender_profile_weapon_damage_fraction: f64,
    /// Copied into [`crate::combat::SimulationConfig::engagement_enemy_types`].
    pub engagement_enemy_types: EnemyTypes,
    /// Copied into [`crate::combat::SimulationConfig::defender_level`].
    pub defender_level: Option<u32>,
    /// Copied into [`crate::combat::SimulationConfig::attacker_roster_officer_ids`] (Evolutionary Assimilation).
    pub attacker_roster_officer_ids: Vec<String>,
    pub incoming_shield_mitigation_bonus: f64,
    pub incoming_shield_mitigation_bonus_rounds: u32,
    /// Copied into [`crate::combat::SimulationConfig::attacker_owner_faction`].
    pub attacker_owner_faction: OpponentFactionTag,
    /// Phase 4d: per-round officer-stat breakpoint context for the attacker crew.
    pub officer_stat_round: Option<crate::data::officer_stat_round::OfficerStatRoundContext>,
    /// Verified STFC `CombatBattleType` id derived for this scenario (`None` when unverified).
    pub combat_battle_type_id: Option<u32>,
    /// Tactical overworld context (open space, station, capture node, mining node, takeover).
    pub combat_game_context: crate::combat::CombatGameContext,
    /// True when the attacker combatant is in the defending role (`SelfDefending`).
    pub attacker_is_defending: bool,
    /// True when the attacker combatant is docked at / defending its station (`SelfAtStation`).
    pub attacker_at_station: bool,
}

/// PvP defender [`Combatant`] with opponent profile + defender crew officer-stat runtime,
/// including Phase 4c debuffs from the attacker's `target: enemy` pending rows.
/// Returns `(defender, defender_profile_weapon_damage_fraction)`.
fn build_pvp_defender_combatant(
    shared: &SharedScenarioData,
    attacker_ship_rec: &ShipRecord,
    defender_mitigation: f64,
    attacker_enemy_target_pending: &[crate::lcars::PendingOfficerStatContribution],
    defender_crew: &CrewConfiguration,
) -> (Combatant, f64) {
    let def_ship = shared
        .defender_ship_rec
        .as_ref()
        .expect("pvp defender ship");
    let def_profile = shared
        .defender_profile
        .as_ref()
        .expect("pvp defender profile");
    let defender_id = shared
        .pvp
        .as_ref()
        .map(|p| p.defender_ship.as_str())
        .unwrap_or(shared.hostile.as_str());
    let mut defender = defender_combatant_from_ship_record(
        defender_id,
        def_ship,
        defender_mitigation,
        attacker_ship_rec.ship_type(),
        attacker_ship_rec.to_defender_stats(),
        def_profile,
        &shared.player_defender_static_buffs,
    );
    let cond_ctx =
        build_defender_officer_stat_condition_context(shared, attacker_ship_rec, def_ship);
    let defender_osr = crate::data::profile::compute_officer_stat_runtime_bonus_with_officers(
        shared.defender_officer_stat_totals,
        shared.defender_bridge_officer_stat_totals,
        &shared.defender_officer_stat_rows,
        def_ship,
        def_profile,
        def_ship.faction.as_deref(),
        &shared.player_defender_static_buffs,
        &shared.defender_pending_officer_stat_contributions,
        &cond_ctx,
        attacker_enemy_target_pending,
    );
    let mut dstatic = shared.player_defender_static_buffs.clone();
    let static_health = take_static_health_pool_bonus(&mut dstatic);
    let static_weapon_damage_pool = take_static_weapon_damage_pool_bonus(&mut dstatic);
    defender = apply_profile_to_attacker_with_health_pool_and_target_weapon_bonus(
        defender,
        def_profile,
        def_ship.faction.as_deref(),
        defender_osr,
        static_health,
        static_weapon_damage_pool,
    );
    let defender_profile_weapon_damage_fraction = profile_weapon_damage_fraction_for_combat(
        def_profile,
        def_ship.faction.as_deref(),
        defender_osr.attack_bonus,
        static_weapon_damage_pool,
        false,
        false,
    );
    apply_profile_player_apex_barrier_tal_gate(
        &mut defender,
        def_profile,
        DefenderOpponent::Player,
        attacker_crew_tal_assigned_captain_or_bridge(defender_crew),
    );
    apply_support_defender_static_if_pvp(shared, &mut defender);
    if !dstatic.is_empty() {
        let _ = take_isolytic_cascade_static_bonus(&mut dstatic);
        defender = apply_static_buffs_to_combatant(defender, &dstatic);
    }
    (defender, defender_profile_weapon_damage_fraction)
}

fn apply_support_defender_static_if_pvp(shared: &SharedScenarioData, defender: &mut Combatant) {
    if shared.defender_opponent != DefenderOpponent::Player {
        return;
    }
    if shared.support_defender_static_buffs.is_empty() {
        return;
    }
    *defender =
        apply_static_buffs_to_combatant(defender.clone(), &shared.support_defender_static_buffs);
}

/// What a name in a crew slot stands for.
struct SlotOfficer<'a> {
    /// Officer whose abilities and stats the fight uses.
    lcars_id: Option<&'a str>,
    /// Id in the officer catalog, for rules that look for a named officer on board.
    catalog_id: Option<&'a str>,
    /// See [`candidate_officer_stats_complete`].
    stats_known: bool,
}

/// The officers of one crew, resolved for a fight.
struct CrewOfficers {
    buffs: BuffSet,
    catalog_ids: Vec<String>,
    /// See [`candidate_officer_stats_complete`].
    stats_complete: bool,
}

/// Every officer of a scenario, ready to join a crew.
struct KnownOfficers<'a> {
    resolver: CrewResolver<'a>,
    by_name: HashMap<&'a str, SlotOfficer<'a>>,
}

impl<'a> KnownOfficers<'a> {
    fn new(shared: &'a SharedScenarioData, lcars: &'a LcarsOfficerData) -> Self {
        let options = &shared.resolve_options;
        let slot = |name: &'a str| SlotOfficer {
            lcars_id: resolve_officer_name(&lcars.name_to_id, name)
                .and_then(|id| lcars.by_id.get_key_value(&id))
                .map(|(id, _)| id.as_str()),
            catalog_id: catalog_officer(name, &shared.officer_index).map(|o| o.id.as_str()),
            stats_known: officer_stats_known(name, lcars, options),
        };
        Self {
            resolver: CrewResolver::new(&lcars.by_id, options),
            by_name: shared
                .officer_index
                .values()
                .map(|officer| officer.name.as_str())
                .chain(std::iter::once(""))
                .filter(|name| split_name_and_tier(name).1.is_none())
                .map(|name| (name, slot(name)))
                .collect(),
        }
    }

    /// `None` when a slot holds anything but an officer's plain name, such as `Name (T4)`.
    fn crew(&self, candidate: &CrewCandidate) -> Option<CrewOfficers> {
        let slot = |name: &String| self.by_name.get(name.as_str());
        let captain = slot(&candidate.captain)?;
        let bridge: Vec<&SlotOfficer> = candidate.bridge.iter().map(slot).collect::<Option<_>>()?;
        let below_decks: Vec<&SlotOfficer> = candidate
            .below_decks
            .iter()
            .map(slot)
            .collect::<Option<_>>()?;

        let ids = |slots: &[&SlotOfficer<'a>]| -> Vec<&'a str> {
            slots.iter().filter_map(|slot| slot.lcars_id).collect()
        };
        let buffs = self.resolver.crew(
            captain.lcars_id.unwrap_or(""),
            &ids(&bridge),
            &ids(&below_decks),
        );
        let mut catalog_ids: Vec<String> = Vec::with_capacity(1 + bridge.len() + below_decks.len());
        let mut stats_complete = true;
        for slot in std::iter::once(&captain).chain(&bridge).chain(&below_decks) {
            stats_complete &= slot.stats_known;
            if let Some(id) = slot.catalog_id {
                if !catalog_ids.iter().any(|known| known == id) {
                    catalog_ids.push(id.to_string());
                }
            }
        }
        Some(CrewOfficers {
            buffs,
            catalog_ids,
            stats_complete,
        })
    }
}

/// The parts of a combat input that are the same for every crew.
struct FixedInputs {
    /// Hostile abilities, or the opponent's ship, officers and profile in PvP.
    defender_crew: CrewConfiguration,
    officer_stat_conditions: crate::data::profile::OfficerStatConditionContext,
    /// Profile weapon-damage fraction against this kind of target.
    target_weapon_damage: f64,
    inbound_mitigation: Option<HostileMitigationParams>,
    /// Ship, support, research and tech effects, in engine order. The isolytic cascade seat between
    /// the two lists also holds crew bonuses.
    seats_before_cascade: Vec<CrewSeatContext>,
    seats_after_cascade: Vec<CrewSeatContext>,
    weapon_damage_profile_additive_pool: Option<f64>,
}

impl FixedInputs {
    fn new(shared: &SharedScenarioData) -> Self {
        let profile = &shared.profile;
        let ship_rec = shared.ship_rec.as_ref();
        let mut before = Vec::new();
        extend_crew_with_ship_abilities(&mut before, ship_rec);
        if shared.has_resolved_combatants() {
            before.extend(crate::optimizer::transogen::combat_seats(
                ship_rec,
                shared.hostile_rec.as_ref(),
                &shared.combat_context,
                &shared.resolved_support_buffs,
            ));
        }
        before.extend(
            crate::data::profile::galactic_anomaly_squadron_support_seats(
                &shared.resolved_support_buffs,
            ),
        );
        before.extend_from_slice(&shared.research_derived_seats);
        before.extend_from_slice(&shared.native_defense_derived_seats);
        before.extend_from_slice(&shared.forbidden_tech_derived_seats);
        let mut after = Vec::new();
        extend_crew_with_player_crit_damage_reduction_profile_bonus(
            &mut after,
            profile,
            shared.defender_opponent,
        );
        extend_crew_with_academy_crit_mitigation_profile_bonus(
            &mut after,
            profile,
            shared.defender_opponent,
        );
        Self {
            defender_crew: defender_crew_for_scenario(shared),
            officer_stat_conditions: ship_rec
                .map(|ship| build_officer_stat_condition_context(shared, ship))
                .unwrap_or_default(),
            target_weapon_damage: profile_target_weapon_damage_bonus_fraction(
                profile,
                defender_is_outpost_for_scenario(shared),
                defender_is_armada_hostile_for_scenario(shared),
            ),
            inbound_mitigation: ship_rec
                .and_then(|ship| player_inbound_mitigation_params_from_shared(ship, shared)),
            seats_before_cascade: before,
            seats_after_cascade: after,
            weapon_damage_profile_additive_pool: weapon_damage_profile_additive_pool_from_env(
                profile,
            ),
        }
    }
}

fn defender_crew_for_scenario(shared: &SharedScenarioData) -> CrewConfiguration {
    let mut crew = if shared.is_pvp() {
        let mut seats = Vec::new();
        extend_crew_with_ship_abilities(&mut seats, shared.defender_ship_rec.as_ref());
        CrewConfiguration { seats }
    } else {
        shared
            .hostile_rec
            .as_ref()
            .map(|h| hostile_defender_crew_for_scenario(h, &shared.profile))
            .unwrap_or_default()
    };
    crew.seats
        .extend_from_slice(&shared.player_defender_officer_seats);
    // Symmetric PvP CDR: opponent's `player_crit_damage_reduction` reduces the attacker's
    // outbound crit. Engine reads from defender_crew at the per-shot crit resolution site;
    // attacker.crit_damage_floor clamps the reduced multiplier.
    if let Some(def_profile) = shared.defender_profile.as_ref() {
        extend_defender_crew_with_opponent_crit_damage_reduction_profile_bonus(
            &mut crew.seats,
            def_profile,
            shared.defender_opponent,
        );
    }
    crew
}

/// Below this many crews, resolving each crew on its own costs less than preparing every officer.
const MIN_CREWS_FOR_KNOWN_OFFICERS: usize = 8;

/// Builds the combat input of each crew in one scenario. The work that is the same for every crew
/// happens once, and an officer's abilities are resolved on first use.
pub(crate) struct CrewInputs<'a> {
    pub(crate) shared: &'a SharedScenarioData,
    known_officers: Option<KnownOfficers<'a>>,
    fixed: FixedInputs,
    /// Copy of the profile for crews whose officer stats change during the fight.
    profile: OnceLock<Arc<PlayerProfile>>,
}

impl<'a> CrewInputs<'a> {
    /// `crews` is how many crews to expect: preparing every officer only pays off for several.
    pub(crate) fn new(shared: &'a SharedScenarioData, crews: usize) -> Self {
        let known_officers = shared
            .lcars_data
            .as_deref()
            .filter(|_| crews >= MIN_CREWS_FOR_KNOWN_OFFICERS)
            .map(|lcars| KnownOfficers::new(shared, lcars));
        Self {
            shared,
            known_officers,
            fixed: FixedInputs::new(shared),
            profile: OnceLock::new(),
        }
    }

    fn shared_profile(&self) -> Arc<PlayerProfile> {
        self.profile
            .get_or_init(|| Arc::new(self.shared.profile.clone()))
            .clone()
    }

    fn officers(&self, candidate: &CrewCandidate) -> CrewOfficers {
        if let Some(crew) = self
            .known_officers
            .as_ref()
            .and_then(|known| known.crew(candidate))
        {
            return crew;
        }
        let lcars = self.shared.lcars_data.as_deref();
        let options =
            resolve_options_with_candidate_tiers(&self.shared.resolve_options, candidate, lcars);
        CrewOfficers {
            buffs: build_crew_and_buffs(candidate, lcars, &options),
            catalog_ids: roster_officer_ids_from_candidate(candidate, &self.shared.officer_index),
            stats_complete: candidate_officer_stats_complete(candidate, lcars, &options),
        }
    }

    /// Combat input of one crew.
    pub(crate) fn combat_input(
        &self,
        candidate: &CrewCandidate,
        seed: u64,
    ) -> CombatSimulationInput {
        let shared = self.shared;
        let fixed = &self.fixed;
        let base_seed = stable_seed(
            &shared.ship,
            &shared.hostile,
            &candidate.captain,
            &candidate.bridge,
            &candidate.below_decks,
            seed,
        );
        let CrewOfficers {
            buffs,
            catalog_ids: attacker_roster_officer_ids,
            stats_complete: officer_stats_complete,
        } = self.officers(candidate);
        let BuffSet {
            static_buffs,
            crew: CrewConfiguration { seats: crew_seats },
            proc_chance,
            proc_multiplier,
            officer_stat_totals,
            bridge_officer_stat_totals,
            officer_stat_rows,
            pending_officer_stat_contributions,
            dynamic_officer_stat_contributions,
        } = buffs;
        let mut merged_static =
            support_buffs::merge_static_buff_maps(&static_buffs, &shared.support_static_buffs);
        if !shared.support_attacker_debuff_static_buffs.is_empty() {
            merged_static = support_buffs::merge_static_buff_maps(
                &merged_static,
                &shared.support_attacker_debuff_static_buffs,
            );
        }
        let static_cascade_bonus = take_isolytic_cascade_static_bonus(&mut merged_static);
        let static_health = take_static_health_pool_bonus(&mut merged_static);
        let static_weapon_damage_pool = take_static_weapon_damage_pool_bonus(&mut merged_static);
        let crew = CrewConfiguration { seats: crew_seats };
        let attacker_tal_assigned_captain_or_bridge =
            attacker_crew_tal_assigned_captain_or_bridge(&crew);
        let crew_seats = crew.seats;

        let defender_crew = fixed.defender_crew.clone();

        if let (Some(ref ship_rec), Some(ref cached_defender), Some(rounds), Some(defender_hull)) = (
            &shared.ship_rec,
            &shared.cached_defender,
            shared.cached_rounds,
            shared.cached_defender_hull,
        ) {
            let (defender_mitigation, pierce) = if shared.is_pvp() {
                shared.defender_ship_rec.as_ref().map(|def_ship| {
                    mitigation_and_pierce_for_player_vs_player(
                        ship_rec,
                        def_ship,
                        &shared.profile,
                        &merged_static,
                    )
                })
            } else {
                shared.hostile_rec.as_ref().map(|h| {
                    mitigation_and_pierce_for_player_vs_hostile(
                        ship_rec,
                        h,
                        &shared.profile,
                        &merged_static,
                    )
                })
            }
            .unwrap_or_else(|| {
                (
                    shared
                        .cached_defender_mitigation
                        .unwrap_or(cached_defender.mitigation),
                    shared.cached_pierce.unwrap_or(0.0),
                )
            });
            let (defender, defender_profile_weapon_damage_fraction) = if shared.is_pvp() {
                build_pvp_defender_combatant(
                    shared,
                    ship_rec,
                    defender_mitigation,
                    &pending_officer_stat_contributions,
                    &defender_crew,
                )
            } else {
                let mut d = cached_defender.clone();
                d.mitigation = defender_mitigation;
                if let Some(ref hostile_rec) = shared.hostile_rec {
                    d = enrich_hostile_defender_for_scenario(
                        d,
                        hostile_rec,
                        ship_rec,
                        &shared.profile,
                        &merged_static,
                        &defender_crew,
                    );
                }
                apply_support_defender_static_if_pvp(shared, &mut d);
                if !shared.player_defender_static_buffs.is_empty() {
                    let mut dstatic = shared.player_defender_static_buffs.clone();
                    let _ = take_isolytic_cascade_static_bonus(&mut dstatic);
                    d = apply_static_buffs_to_combatant(d, &dstatic);
                }
                (d, 0.0)
            };

            let cond_ctx = &fixed.officer_stat_conditions;
            let attacker_osr =
                crate::data::profile::compute_officer_stat_runtime_bonus_with_officers(
                    officer_stat_totals,
                    bridge_officer_stat_totals,
                    &officer_stat_rows,
                    ship_rec,
                    &shared.profile,
                    ship_rec.faction.as_deref(),
                    &merged_static,
                    &pending_officer_stat_contributions,
                    cond_ctx,
                    if shared.is_pvp() {
                        &shared.defender_pending_officer_stat_contributions
                    } else {
                        &[]
                    },
                );
            let mut attacker = apply_profile_to_attacker_with_health_pool_and_target_weapon_bonus(
                Combatant {
                    id: shared.ship.clone(),
                    attack: ship_rec.attack,
                    mitigation: 0.0,
                    armor: 0.0,
                    shield_deflection: 0.0,
                    dodge: 0.0,
                    damage_reduction: 0.0,
                    pierce,
                    crit_chance: ship_rec.crit_chance,
                    crit_multiplier: ship_rec.combat_crit_multiplier(),
                    crit_damage_floor: 0.0,
                    proc_chance,
                    proc_multiplier,
                    end_of_round_damage: 0.0,
                    hull_health: ship_rec.health_with_launch_bonuses().0,
                    shield_health: ship_rec.health_with_launch_bonuses().1,
                    shield_mitigation: ship_rec.shield_mitigation.unwrap_or(0.8),
                    apex_barrier: 0.0,
                    apex_shred: ship_rec.apex_shred,
                    isolytic_damage: ship_rec.isolytic_damage,
                    isolytic_defense: 0.0,
                    weapons: if shared.is_pvp() {
                        shared
                            .defender_ship_rec
                            .as_ref()
                            .map(|def_ship| {
                                ship_weapons_with_pierce_vs_defender_ship(
                                    ship_rec,
                                    def_ship,
                                    &shared.profile,
                                    &merged_static,
                                )
                            })
                            .unwrap_or_else(|| ship_rec.to_weapons())
                    } else {
                        shared
                            .hostile_rec
                            .as_ref()
                            .map(|h| {
                                ship_weapons_with_resolved_pierce_through(
                                    ship_rec,
                                    h,
                                    &shared.profile,
                                    &merged_static,
                                )
                            })
                            .unwrap_or_else(|| ship_rec.to_weapons())
                    },
                    hostile_mitigation_params: fixed.inbound_mitigation.clone(),
                },
                &shared.profile,
                ship_rec.faction.as_deref(),
                attacker_osr,
                static_health,
                fixed.target_weapon_damage + static_weapon_damage_pool,
            );
            if let Some(params) = attacker.hostile_mitigation_params.as_mut() {
                params.round_native_defense_stats = shared.native_defense_rounding;
            }
            if shared.ship == USS_VOYAGER_SHIP_ID {
                if let Some(h) = shared.borg_alcove_hull_hp_bonus {
                    if h.is_finite() && h != 0.0 {
                        attacker.hull_health *= 1.0 + h;
                    }
                }
            }
            if let Some(h) = shared.class_gated_torpedo_family_hull_hp_bonus {
                if h.is_finite() && h != 0.0 {
                    attacker.hull_health *= 1.0 + h;
                }
            }
            apply_dual_gate_hull_shield_research(&mut attacker, shared);
            apply_profile_conditional_apex_barrier_gates(
                &mut attacker,
                &shared.profile,
                shared.defender_opponent,
                shared.defender_ship_type_for_combat(),
                attacker_tal_assigned_captain_or_bridge,
            );
            if shared.defender_opponent == DefenderOpponent::Hostile {
                if let Some(d) = shared.class_gated_torpedo_family_hostile_shield_mitigation_sum {
                    if d.is_finite() && d != 0.0 {
                        attacker.shield_mitigation =
                            (attacker.shield_mitigation + d).clamp(0.0, 1.0);
                    }
                }
            }
            if !merged_static.is_empty() {
                attacker = apply_static_buffs_to_combatant(attacker, &merged_static);
            }
            let mut seats = crew_seats;
            let opponent_enemy_pending_for_crew_stats = if shared.is_pvp() {
                shared
                    .defender_pending_officer_stat_contributions
                    .as_slice()
            } else {
                &[]
            };
            let crew_stats = if officer_stats_complete {
                crate::data::profile::effective_crew_stats_at_combat_start(
                    officer_stat_totals,
                    bridge_officer_stat_totals,
                    &officer_stat_rows,
                    &shared.profile,
                    ship_rec.faction.as_deref(),
                    &merged_static,
                    &pending_officer_stat_contributions,
                    cond_ctx,
                    opponent_enemy_pending_for_crew_stats,
                )
            } else {
                (None, None, None)
            };
            let raw_bridge_defense = if officer_stats_complete
                && bridge_officer_stat_totals.defense.is_finite()
                && bridge_officer_stat_totals.defense > 0.0
            {
                Some(bridge_officer_stat_totals.defense)
            } else {
                None
            };
            resolve_crew_stat_effects(&mut seats, crew_stats, raw_bridge_defense);
            seats.extend_from_slice(&fixed.seats_before_cascade);
            extend_crew_with_isolytic_cascade_profile_and_static(
                &mut seats,
                &shared.profile,
                static_cascade_bonus,
            );
            seats.extend_from_slice(&fixed.seats_after_cascade);
            let profile_weapon_damage_fraction = profile_weapon_damage_fraction_for_combat(
                &shared.profile,
                ship_rec.faction.as_deref(),
                attacker_osr.attack_bonus,
                static_weapon_damage_pool,
                defender_is_outpost_for_scenario(shared),
                defender_is_armada_hostile_for_scenario(shared),
            );
            let opponent_enemy_pending = if shared.is_pvp() {
                shared
                    .defender_pending_officer_stat_contributions
                    .as_slice()
            } else {
                &[]
            };
            let officer_stat_round =
                crate::data::officer_stat_round::OfficerStatRoundContext::with_shared_profile(
                    ship_rec,
                    || self.shared_profile(),
                    &merged_static,
                    officer_stat_totals,
                    bridge_officer_stat_totals,
                    &officer_stat_rows,
                    &pending_officer_stat_contributions,
                    opponent_enemy_pending,
                    &dynamic_officer_stat_contributions,
                    cond_ctx,
                    static_health,
                );
            return CombatSimulationInput {
                attacker,
                defender,
                defender_crew,
                crew: CrewConfiguration { seats },
                rounds,
                defender_hull,
                base_seed,
                weapon_damage_profile_additive_pool: fixed.weapon_damage_profile_additive_pool,
                profile_weapon_damage_fraction,
                defender_profile_weapon_damage_fraction,
                engagement_enemy_types: shared.engagement_enemy_types.clone(),
                defender_level: shared.defender_level,
                attacker_roster_officer_ids,
                incoming_shield_mitigation_bonus: if shared.is_pvp() {
                    shared.defender_incoming_shield_mitigation_bonus
                } else {
                    shared.incoming_shield_mitigation_bonus
                },
                incoming_shield_mitigation_bonus_rounds: if shared.is_pvp() {
                    shared.defender_incoming_shield_mitigation_bonus_rounds
                } else {
                    shared.incoming_shield_mitigation_bonus_rounds
                },
                attacker_owner_faction: shared.attacker_owner_faction,
                officer_stat_round,
                combat_battle_type_id: shared.combat_context.combat_battle_type_id,
                combat_game_context: shared.combat_context.combat_game_context,
                attacker_is_defending: shared.combat_context.attacker_is_defending,
                attacker_at_station: shared.combat_context.attacker_at_station,
            };
        }

        let ship_hash = hash_identifier(&shared.ship);
        let hostile_hash = hash_identifier(&shared.hostile);
        let defender_hull = 260.0 + ((hostile_hash >> 16) % 280) as f64;
        let defender_mitigation = computed_defender_mitigation(&shared.ship, &shared.hostile);

        let mut attacker = apply_profile_to_attacker_with_health_pool_and_target_weapon_bonus(
            Combatant {
                id: shared.ship.clone(),
                attack: 95.0 + (ship_hash % 70) as f64,
                mitigation: 0.0,
                armor: 0.0,
                shield_deflection: 0.0,
                dodge: 0.0,
                damage_reduction: 0.0,
                pierce: 0.08 + ((ship_hash >> 8) % 14) as f64 / 100.0,
                crit_chance: 0.0,
                crit_multiplier: 1.0,
                crit_damage_floor: 0.0,
                proc_chance,
                proc_multiplier,
                end_of_round_damage: 0.0,
                hull_health: 1000.0,
                shield_health: 0.0,
                shield_mitigation: 0.8,
                apex_barrier: 0.0,
                apex_shred: 0.0,
                isolytic_damage: 0.0,
                isolytic_defense: 0.0,
                weapons: vec![],
                hostile_mitigation_params: None,
            },
            &shared.profile,
            None,
            // Placeholder combatant path: no real ship_rec, so no officer-stat runtime.
            crate::data::profile::OfficerStatRuntimeBonus::default(),
            static_health,
            fixed.target_weapon_damage + static_weapon_damage_pool,
        );
        if let Some(params) = attacker.hostile_mitigation_params.as_mut() {
            params.round_native_defense_stats = shared.native_defense_rounding;
        }
        if shared.ship == USS_VOYAGER_SHIP_ID {
            if let Some(h) = shared.borg_alcove_hull_hp_bonus {
                if h.is_finite() && h != 0.0 {
                    attacker.hull_health *= 1.0 + h;
                }
            }
        }
        if let Some(h) = shared.class_gated_torpedo_family_hull_hp_bonus {
            if h.is_finite() && h != 0.0 {
                attacker.hull_health *= 1.0 + h;
            }
        }
        apply_dual_gate_hull_shield_research(&mut attacker, shared);
        apply_profile_conditional_apex_barrier_gates(
            &mut attacker,
            &shared.profile,
            shared.defender_opponent,
            shared.defender_ship_type_for_combat(),
            attacker_tal_assigned_captain_or_bridge,
        );
        if shared.defender_opponent == DefenderOpponent::Hostile {
            if let Some(d) = shared.class_gated_torpedo_family_hostile_shield_mitigation_sum {
                if d.is_finite() && d != 0.0 {
                    attacker.shield_mitigation = (attacker.shield_mitigation + d).clamp(0.0, 1.0);
                }
            }
        }
        if !merged_static.is_empty() {
            attacker = apply_static_buffs_to_combatant(attacker, &merged_static);
        }

        let mut seats = crew_seats;
        seats.extend_from_slice(&fixed.seats_before_cascade);
        extend_crew_with_isolytic_cascade_profile_and_static(
            &mut seats,
            &shared.profile,
            static_cascade_bonus,
        );
        seats.extend_from_slice(&fixed.seats_after_cascade);

        let profile_weapon_damage_fraction = profile_weapon_damage_fraction_for_combat(
            &shared.profile,
            None,
            0.0,
            static_weapon_damage_pool,
            defender_is_outpost_for_scenario(shared),
            defender_is_armada_hostile_for_scenario(shared),
        );
        let mut defender = Combatant {
            id: shared.hostile.clone(),
            attack: 0.0,
            mitigation: defender_mitigation,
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
            weapons: vec![],
            end_of_round_damage: 0.0,
            hull_health: defender_hull,
            shield_health: 400.0,
            shield_mitigation: 0.8,
            apex_barrier: 0.0,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            isolytic_defense: 0.0,
            hostile_mitigation_params: None,
        };
        apply_support_defender_static_if_pvp(shared, &mut defender);
        if !shared.player_defender_static_buffs.is_empty() {
            let mut dstatic = shared.player_defender_static_buffs.clone();
            let _ = take_isolytic_cascade_static_bonus(&mut dstatic);
            defender = apply_static_buffs_to_combatant(defender, &dstatic);
        }
        CombatSimulationInput {
            attacker,
            defender,
            defender_crew,
            crew: CrewConfiguration { seats },
            rounds: 3 + (hostile_hash % 4) as u32,
            defender_hull,
            base_seed,
            weapon_damage_profile_additive_pool: fixed.weapon_damage_profile_additive_pool,
            profile_weapon_damage_fraction,
            defender_profile_weapon_damage_fraction: 0.0,
            engagement_enemy_types: shared.engagement_enemy_types.clone(),
            defender_level: shared.defender_level,
            attacker_roster_officer_ids,
            incoming_shield_mitigation_bonus: shared.incoming_shield_mitigation_bonus,
            incoming_shield_mitigation_bonus_rounds: shared.incoming_shield_mitigation_bonus_rounds,
            attacker_owner_faction: shared.attacker_owner_faction,
            officer_stat_round: None,
            combat_battle_type_id: shared.combat_context.combat_battle_type_id,
            combat_game_context: shared.combat_context.combat_game_context,
            attacker_is_defending: shared.combat_context.attacker_is_defending,
            attacker_at_station: shared.combat_context.attacker_at_station,
        }
    }
}

/// Combat input of a single crew. Use [`CrewInputs`] for more than one.
pub(crate) fn scenario_to_combat_input_from_shared(
    shared: &SharedScenarioData,
    candidate: &CrewCandidate,
    seed: u64,
) -> CombatSimulationInput {
    CrewInputs::new(shared, 1).combat_input(candidate, seed)
}

/// When `KOBAYASHI_WEAPON_DAMAGE_ADDITIVE_POOL` is `1` or `true`, scenario build exposes profile
/// `weapon_damage` bonus to the combat engine as [`SimulationConfig::weapon_damage_profile_additive_pool`]
/// so outgoing damage can use a single additive pool vs layered `(1+p)×(1+sum)` (see findings doc).
fn weapon_damage_profile_additive_pool_from_env(profile: &PlayerProfile) -> Option<f64> {
    let on = std::env::var("KOBAYASHI_WEAPON_DAMAGE_ADDITIVE_POOL")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if !on {
        return None;
    }
    let p = profile.bonuses.get("weapon_damage").copied().unwrap_or(0.0);
    Some(if p.is_finite() { p.max(0.0) } else { 0.0 })
}

/// Additional scenario-gated weapon-damage fraction from building keys
/// (`weapon_damage_vs_outpost`, `weapon_damage_vs_armada_hostile`) that are kept separate from
/// unconditional `weapon_damage` in [`PlayerProfile::bonuses`].
fn profile_target_weapon_damage_bonus_fraction(
    profile: &PlayerProfile,
    defender_is_outpost: bool,
    defender_is_armada_hostile: bool,
) -> f64 {
    let mut extra = 0.0;
    if defender_is_outpost {
        let outpost = profile
            .bonuses
            .get("weapon_damage_vs_outpost")
            .copied()
            .unwrap_or(0.0);
        if outpost.is_finite() && outpost > 0.0 {
            extra += outpost;
        }
    }
    if defender_is_armada_hostile {
        let armada = profile
            .bonuses
            .get("weapon_damage_vs_armada_hostile")
            .copied()
            .unwrap_or(0.0);
        if armada.is_finite() && armada > 0.0 {
            extra += armada;
        }
    }
    extra
}

fn profile_weapon_damage_fraction_for_combat(
    profile: &PlayerProfile,
    owner_faction_slug: Option<&str>,
    officer_attack_bonus: f64,
    static_weapon_damage_pool: f64,
    defender_is_outpost: bool,
    defender_is_armada_hostile: bool,
) -> f64 {
    let mut p = profile.bonuses.get("weapon_damage").copied().unwrap_or(0.0);
    if !p.is_finite() {
        p = 0.0;
    } else {
        p = p.max(0.0);
    }
    if let Some(fac) = owner_faction_slug.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(v) = profile
            .research_owner_faction_bonuses
            .get(&fac.to_ascii_lowercase())
            .and_then(|m| m.get("weapon_damage"))
            .copied()
        {
            if v.is_finite() && v > 0.0 {
                p += v;
            }
        }
    }
    if officer_attack_bonus.is_finite() && officer_attack_bonus > 0.0 {
        p += officer_attack_bonus;
    }
    if static_weapon_damage_pool.is_finite() && static_weapon_damage_pool > 0.0 {
        p += static_weapon_damage_pool;
    }
    p + profile_target_weapon_damage_bonus_fraction(
        profile,
        defender_is_outpost,
        defender_is_armada_hostile,
    )
}

fn defender_is_outpost_for_scenario(shared: &SharedScenarioData) -> bool {
    shared.combat_context.defender_is_outpost
}

fn defender_is_armada_hostile_for_scenario(shared: &SharedScenarioData) -> bool {
    shared.combat_context.defender_is_armada_hostile
}

fn scale_defender_stats_for_hostile_abilities(
    stats: DefenderStats,
    defender_crew: &CrewConfiguration,
) -> DefenderStats {
    let factor = hostile_defender_mitigation_additive_factor_from_defender_crew(defender_crew);
    if factor <= 0.0 {
        return stats;
    }
    let mult = 1.0 + factor;
    DefenderStats {
        armor: stats.armor * mult,
        shield_deflection: stats.shield_deflection * mult,
        dodge: stats.dodge * mult,
    }
}

fn apply_hostile_ability_combatant_bonuses(
    mut defender: Combatant,
    defender_crew: &CrewConfiguration,
) -> Combatant {
    let apex = hostile_apex_barrier_bonus_from_defender_crew(defender_crew);
    if apex > 0.0 {
        defender.apex_barrier += apex;
    }
    let apex_shred = hostile_apex_shred_bonus_from_defender_crew(defender_crew);
    if apex_shred > 0.0 {
        defender.apex_shred += apex_shred;
    }
    let cdf = hostile_crit_damage_floor_bonus_from_defender_crew(defender_crew);
    if cdf > 0.0 {
        defender.crit_damage_floor += cdf;
    }
    defender
}

/// Compile hostile effects and subtract the Recon Locus stabilizer from Aggregation decay.
fn hostile_defender_crew_for_scenario(
    hostile: &HostileRecord,
    profile: &PlayerProfile,
) -> CrewConfiguration {
    let mut crew = hostile_abilities_to_defender_crew(
        &hostile.ability,
        hostile_ability_catalog_for_default_path(),
        hostile.level,
    );
    if hostile.is_aggregation_hostile() {
        let stabilizer = profile
            .bonuses
            .get("hyperthermic_stabilizer_vs_aggregation_hostile")
            .copied()
            .unwrap_or(0.0);
        if stabilizer.is_finite() && stabilizer > 0.0 {
            for seat in &mut crew.seats {
                if let AbilityEffect::HostileHyperthermicDecay { fraction } =
                    &mut seat.ability.effect
                {
                    *fraction = (*fraction - stabilizer).max(0.0);
                }
            }
        }
    }
    crew
}

fn enrich_hostile_defender_for_scenario(
    mut defender: Combatant,
    hostile_rec: &HostileRecord,
    ship_rec: &crate::data::ship::ShipRecord,
    profile: &PlayerProfile,
    static_buffs: &HashMap<String, f64>,
    defender_crew: &CrewConfiguration,
) -> Combatant {
    defender = apply_hostile_ability_combatant_bonuses(defender, defender_crew);
    let scaled_stats =
        scale_defender_stats_for_hostile_abilities(hostile_rec.to_defender_stats(), defender_crew);
    let base_attacker_stats = effective_attacker_stats_for_mitigation(
        ship_rec,
        profile,
        static_buffs,
        hostile_rec.ship_type_for_combat(),
    );
    // Preserve the same per-weapon profile-adjusted piercing inputs used when
    // the weapon's damage-through bonus was built. Runtime raw piercing changes
    // must compare against that weapon's baseline, not the aggregate ship row.
    let base_attacker_weapon_stats = ship_rec
        .to_weapons()
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let row = ship_rec.weapons.as_ref().and_then(|rows| rows.get(i));
            if row.is_some_and(|r| {
                r.armor_piercing.is_some() || r.shield_piercing.is_some() || r.accuracy.is_some()
            }) {
                effective_attacker_stats_for_ship_weapon_row(
                    ship_rec,
                    row,
                    profile,
                    static_buffs,
                    hostile_rec.ship_type_for_combat(),
                )
            } else {
                base_attacker_stats
            }
        })
        .collect();
    let defender_mitigation = mitigation_for_hostile(
        scaled_stats,
        base_attacker_stats,
        hostile_rec.ship_type_for_combat(),
        hostile_rec.mystery_mitigation_factor.unwrap_or(0.0),
        hostile_rec.mitigation_floor.unwrap_or(MITIGATION_FLOOR),
        hostile_rec.mitigation_ceiling.unwrap_or(MITIGATION_CEILING),
    );
    defender.mitigation = defender_mitigation;
    defender.hostile_mitigation_params = Some(HostileMitigationParams {
        round_native_defense_stats: false,
        defender_stats: scaled_stats,
        weapon_pierce_defender_stats: Some(hostile_rec.to_defender_stats()),
        base_attacker_stats,
        profile_piercing_fractions: Some(crate::data::profile::profile_piercing_fractions(
            profile,
            ship_rec.faction.as_deref(),
        )),
        base_attacker_weapon_stats,
        ship_type: hostile_rec.ship_type_for_combat(),
        mystery_mitigation_factor: hostile_rec.mystery_mitigation_factor.unwrap_or(0.0),
        floor: hostile_rec.mitigation_floor.unwrap_or(MITIGATION_FLOOR),
        ceiling: hostile_rec.mitigation_ceiling.unwrap_or(MITIGATION_CEILING),
    });
    defender
}

/// Merge `Name (TN)` tier suffixes from the candidate into [`ResolveOptions::officer_tiers`].
///
/// Imported roster tiers remain as defaults; explicit `(T#)` on captain / bridge / below decks
/// overrides per canonical officer id (same ids LCARS uses in [`resolve_crew_to_buff_set`]).
fn resolve_options_with_candidate_tiers<'a>(
    base: &'a ResolveOptions,
    candidate: &CrewCandidate,
    lcars: Option<&LcarsOfficerData>,
) -> Cow<'a, ResolveOptions> {
    let Some(lcars) = lcars else {
        return Cow::Borrowed(base);
    };

    // Preserve imported levels. An explicit hypothetical tier that differs
    // from the imported tier invalidates only that officer's saved level.
    let mut resolved = if base.officer_tiers.as_ref().is_some_and(HashMap::is_empty) {
        Cow::Owned(ResolveOptions {
            tier: base.tier,
            officer_tiers: base.officer_tiers.clone().filter(|tiers| !tiers.is_empty()),
            officer_levels: base.officer_levels.clone(),
        })
    } else {
        Cow::Borrowed(base)
    };

    let mut overrides = HashMap::new();
    let mut apply_slot = |slot: &str| {
        let (name, tier_opt) = split_name_and_tier(slot);
        let Some(tier) = tier_opt else {
            return;
        };
        let Some(id) = lcars.name_to_id.get(&normalize_lookup_key(&name)) else {
            return;
        };
        overrides.insert(id.clone(), tier);
    };

    apply_slot(&candidate.captain);
    for s in &candidate.bridge {
        apply_slot(s);
    }
    for s in &candidate.below_decks {
        apply_slot(s);
    }

    for (id, tier) in overrides {
        if base.tier_for(&id) != Some(tier) {
            if let Some(levels) = resolved.to_mut().officer_levels.as_mut() {
                levels.remove(&id);
            }
        }
        resolved
            .to_mut()
            .officer_tiers
            .get_or_insert_with(HashMap::new)
            .insert(id, tier);
    }

    resolved
}

fn resolve_options_from_roster(entries: &[crate::data::import::RosterEntry]) -> ResolveOptions {
    let officer_tiers: HashMap<String, u8> = entries
        .iter()
        .filter_map(|e| e.tier.map(|t| (e.canonical_officer_id.clone(), t)))
        .collect();
    let officer_levels: HashMap<String, u32> = entries
        .iter()
        .filter_map(|e| {
            e.level
                .filter(|level| *level > 0)
                .map(|level| (e.canonical_officer_id.clone(), u32::from(level)))
        })
        .collect();
    ResolveOptions {
        tier: None,
        officer_tiers: (!officer_tiers.is_empty()).then_some(officer_tiers),
        officer_levels: (!officer_levels.is_empty()).then_some(officer_levels),
    }
}

/// Resolve a candidate's officers. Without LCARS data (officer data failed to load) the crew stays
/// empty, which is visibly broken, rather than getting made-up effects.
fn build_crew_and_buffs(
    candidate: &CrewCandidate,
    lcars_data: Option<&LcarsOfficerData>,
    resolve_options: &ResolveOptions,
) -> BuffSet {
    let Some(lcars) = lcars_data else {
        return BuffSet {
            proc_multiplier: 1.0,
            ..BuffSet::default()
        };
    };
    let resolve_id = |name: &String| resolve_officer_name(&lcars.name_to_id, name);
    let captain_id = resolve_id(&candidate.captain);
    let bridge_ids: Vec<String> = candidate.bridge.iter().filter_map(resolve_id).collect();
    let below_ids: Vec<String> = candidate
        .below_decks
        .iter()
        .filter_map(resolve_id)
        .collect();

    // Any officer that doesn't map to an LCARS id simply contributes nothing:
    // `resolve_crew_to_buff_set` skips ids absent from `by_id`, including an empty captain id.
    resolve_crew_to_buff_set(
        captain_id.as_deref().unwrap_or(""),
        &bridge_ids,
        &below_ids,
        &lcars.by_id,
        resolve_options,
    )
}

/// A crew-stat-scaled coefficient cannot be resolved from a partial crew.
fn candidate_officer_stats_complete(
    candidate: &CrewCandidate,
    lcars_data: Option<&LcarsOfficerData>,
    options: &ResolveOptions,
) -> bool {
    let Some(lcars) = lcars_data else {
        return false;
    };
    std::iter::once(&candidate.captain)
        .chain(candidate.bridge.iter())
        .chain(candidate.below_decks.iter())
        .all(|name| officer_stats_known(name, lcars, options))
}

/// Whether a crew slot is empty or holds an officer with a known level and valid raw stats.
fn officer_stats_known(name: &str, lcars: &LcarsOfficerData, options: &ResolveOptions) -> bool {
    if name.trim().is_empty() {
        return true;
    }
    let Some(id) = resolve_officer_name(&lcars.name_to_id, name) else {
        return false;
    };
    let Some(officer) = lcars.by_id.get(&id) else {
        return false;
    };
    // A rank ceiling is not evidence of the selected officer's actual
    // level. Without a saved/explicit level the crew total is unknown.
    let Some(level) = options.level_for(&id) else {
        return false;
    };
    officer.stats_at_level(level).is_some_and(|s| {
        s.attack.is_finite()
            && s.attack >= 0.0
            && s.defense.is_finite()
            && s.defense >= 0.0
            && s.health.is_finite()
            && s.health >= 0.0
    })
}

/// Resolve deferred `op 5` (`MultiplyBaseAdd`) crew-stat-scaled effects once effective crew
/// Attack, Defense, and Health are known at combat start, preserving each ability's condition,
/// timing, duration, chance, and weapon scope. Unsupported or missing crew-stat contexts stay
/// deferred/inert with diagnostics.
///
/// When the crew also includes a reactive bridge-Defense generator (e.g. Bones OA `1520108895`),
/// each Defense-scaled `RoundStart`/`AttackPhase` ability receives an adjacent companion
/// [`AbilityEffect::ReactiveDefenseDelta`] seat so in-combat bridge Defense stacks dynamically
/// scale its output (verified against live N5 capture `#43` with Bones + Six of Eleven).
fn resolve_crew_stat_effects(
    seats: &mut Vec<CrewSeatContext>,
    crew_stats: (Option<f64>, Option<f64>, Option<f64>),
    raw_bridge_defense: Option<f64>,
) {
    use crate::combat::{
        AbilityEffect, CrewStatAxis, CrewStatScaledTarget, ReactiveDamageTakenKind, TimingWindow,
    };
    let (attack, defense, health) = crew_stats;
    let valid_bridge_defense = raw_bridge_defense.filter(|v| v.is_finite() && *v > 0.0);
    let has_reactive_bridge_defense = valid_bridge_defense.is_some()
        && seats.iter().any(|s| {
            matches!(
                s.ability.effect,
                AbilityEffect::CrewStatScaledDeferred {
                    target: CrewStatScaledTarget::BridgeOfficerDefense,
                    ..
                }
            )
        });
    let mut missing = false;
    let mut out: Vec<CrewSeatContext> = Vec::with_capacity(seats.len() + 2);
    for mut seat in std::mem::take(seats) {
        let mut companion: Option<CrewSeatContext> = None;
        let resolved = match seat.ability.effect {
            AbilityEffect::BaseArmorPiercingPerCrewHealth(coefficient) => {
                health.map(|h| AbilityEffect::BaseArmorPiercingAdd(coefficient * h))
            }
            AbilityEffect::BaseMitigationStatsPerCrewHealth(coefficient) => {
                health.map(|h| AbilityEffect::BaseMitigationStatsAdd(coefficient * h))
            }
            AbilityEffect::CrewStatScaledDeferred {
                target: CrewStatScaledTarget::BridgeOfficerDefense,
                coefficient,
                chance,
                duration_rounds,
                reactive_trigger: Some(trigger),
                ..
            } => valid_bridge_defense.map(|bd| AbilityEffect::ReactiveDamageTaken {
                trigger,
                kind: ReactiveDamageTakenKind::BridgeOfficerDefenseFlat(coefficient * bd),
                chance,
                duration_rounds,
            }),
            AbilityEffect::CrewStatScaledDeferred {
                target: CrewStatScaledTarget::BridgeOfficerDefense,
                ..
            } => None,
            AbilityEffect::CrewStatScaledDeferred {
                target,
                axis,
                coefficient,
                chance,
                cumulative,
                duration_rounds,
                reactive_trigger,
                on_hit,
            } => {
                let axis_val = match axis {
                    CrewStatAxis::Attack => attack,
                    CrewStatAxis::Defense => defense,
                    CrewStatAxis::Health => health,
                };
                if has_reactive_bridge_defense
                    && axis == CrewStatAxis::Defense
                    && axis_val.is_some()
                    && reactive_trigger.is_none()
                    && matches!(
                        seat.ability.timing,
                        TimingWindow::RoundStart | TimingWindow::AttackPhase
                    )
                {
                    let mut delta_seat = seat.clone();
                    delta_seat.ability.name =
                        format!("{}_reactive_defense_delta", seat.ability.name);
                    delta_seat.ability.effect = AbilityEffect::ReactiveDefenseDelta {
                        target,
                        coefficient,
                        cumulative,
                        on_hit,
                    };
                    companion = Some(delta_seat);
                }
                axis_val.map(|stat_total| {
                    let amount = coefficient * stat_total;
                    if let Some(trigger) = reactive_trigger {
                        let kind = match target {
                            CrewStatScaledTarget::AllDefensesPreAll => {
                                ReactiveDamageTakenKind::PreAllAllDefensesAdd(amount)
                            }
                            CrewStatScaledTarget::AllPiercingPreAll => {
                                ReactiveDamageTakenKind::PreAllAllPiercingAdd(amount)
                            }
                            CrewStatScaledTarget::DefenderShieldDrainFlat => {
                                ReactiveDamageTakenKind::DrainOpponentShieldFlat(amount)
                            }
                            _ => unreachable!(
                                "reactive CrewStatScaledDeferred only supports AllDefenses/AllPiercing/DefenderShieldDrainFlat/BridgeOfficerDefense"
                            ),
                        };
                        return AbilityEffect::ReactiveDamageTaken {
                            trigger,
                            kind,
                            chance,
                            duration_rounds,
                        };
                    }
                    if on_hit {
                        return match target {
                            CrewStatScaledTarget::DefenderShieldDrainFlat => {
                                AbilityEffect::OnHitDefenderShieldDrainFlat(amount)
                            }
                            CrewStatScaledTarget::DefenderAllDefensesFlatSub => {
                                AbilityEffect::OnHitHostileAllDefensesFlatSub(amount)
                            }
                            _ => AbilityEffect::OnHitPreAllPiercingAdd {
                                armor_piercing: amount,
                                shield_piercing: amount,
                                accuracy: amount,
                            },
                        };
                    }
                    match target {
                        CrewStatScaledTarget::AllDefensesPreAll => AbilityEffect::PreAllDefenseAdd {
                            armor: amount,
                            shield_deflection: amount,
                            dodge: amount,
                            cumulative,
                        },
                        CrewStatScaledTarget::BaseArmorPreAll => AbilityEffect::PreAllDefenseAdd {
                            armor: amount,
                            shield_deflection: 0.0,
                            dodge: 0.0,
                            cumulative,
                        },
                        CrewStatScaledTarget::BaseShieldDeflectionPreAll => {
                            AbilityEffect::PreAllDefenseAdd {
                                armor: 0.0,
                                shield_deflection: amount,
                                dodge: 0.0,
                                cumulative,
                            }
                        }
                        CrewStatScaledTarget::BaseDodgePreAll => AbilityEffect::PreAllDefenseAdd {
                            armor: 0.0,
                            shield_deflection: 0.0,
                            dodge: amount,
                            cumulative,
                        },
                        CrewStatScaledTarget::AllPiercingPreAll => {
                            AbilityEffect::PreAllPiercingAdd {
                                armor_piercing: amount,
                                shield_piercing: amount,
                                accuracy: amount,
                                cumulative,
                            }
                        }
                        CrewStatScaledTarget::BaseArmorPiercingPreAll => {
                            AbilityEffect::PreAllPiercingAdd {
                                armor_piercing: amount,
                                shield_piercing: 0.0,
                                accuracy: 0.0,
                                cumulative,
                            }
                        }
                        CrewStatScaledTarget::BaseShieldPiercingPreAll => {
                            AbilityEffect::PreAllPiercingAdd {
                                armor_piercing: 0.0,
                                shield_piercing: amount,
                                accuracy: 0.0,
                                cumulative,
                            }
                        }
                        CrewStatScaledTarget::BaseAccuracyPreAll => {
                            AbilityEffect::PreAllPiercingAdd {
                                armor_piercing: 0.0,
                                shield_piercing: 0.0,
                                accuracy: amount,
                                cumulative,
                            }
                        }
                        CrewStatScaledTarget::ShieldRepairFlat => {
                            AbilityEffect::ShieldRegen(amount)
                        }
                        CrewStatScaledTarget::WeaponDamageFlatPreCrit => {
                            AbilityEffect::FlatWeaponDamagePreCrit {
                                amount,
                                chance,
                                cumulative,
                            }
                        }
                        CrewStatScaledTarget::DefenderShieldDrainFlat => {
                            AbilityEffect::DefenderShieldDrainFlat(amount)
                        }
                        CrewStatScaledTarget::DefenderAllDefensesFlatSub => {
                            AbilityEffect::HostileAllDefensesFlatSub { amount, cumulative }
                        }
                        CrewStatScaledTarget::BridgeOfficerDefense => unreachable!(),
                    }
                })
            }
            _ => {
                out.push(seat);
                continue;
            }
        };
        if let Some(effect) = resolved {
            seat.ability.effect = effect;
        } else {
            missing = true;
        }
        out.push(seat);
        if let Some(delta_seat) = companion {
            out.push(delta_seat);
        }
    }
    *seats = out;
    if missing {
        static WARN_ONCE: std::sync::Once = std::sync::Once::new();
        WARN_ONCE.call_once(|| tracing::warn!("Crew-stat-scaled officer effects are unsupported when crew stats or combat-start stat conditions are unknown"));
    }
}

/// Build the fight-setup condition context that
/// [`crate::data::profile::compute_officer_stat_runtime_bonus`] uses to evaluate static
/// officer-stat ability gates (Phase 4b of docs/OFFICER_STAT_FORMULA.md).
fn build_officer_stat_condition_context(
    shared: &SharedScenarioData,
    ship_rec: &ShipRecord,
) -> crate::data::profile::OfficerStatConditionContext {
    let defender_ship_type = Some(
        shared
            .defender_ship_type_for_combat()
            .as_data_slug()
            .to_string(),
    );
    let defender_faction_slug = shared
        .defender_faction_for_combat()
        .as_data_slug()
        .map(str::to_string);
    let defender_faction_id = shared
        .hostile_rec
        .as_ref()
        .and_then(|h| h.faction.as_ref())
        .map(|f| f.id);
    let engagement_types: Vec<String> = shared
        .engagement_enemy_types
        .0
        .iter()
        .map(|t| crate::combat::types::enemy_type_to_key(*t).to_string())
        .collect();
    crate::data::profile::OfficerStatConditionContext {
        attacker_ship_class: Some(ship_rec.ship_class.trim().to_string()).filter(|s| !s.is_empty()),
        attacker_ship_id: Some(ship_rec.id.trim().to_string()).filter(|s| !s.is_empty()),
        attacker_owner_faction: ship_rec.faction.clone(),
        defender_is_player_ship: shared.defender_opponent.defender_is_player_ship(),
        defender_ship_type,
        defender_faction_id,
        defender_faction_slug,
        engagement_types,
        combat_battle_type_id: shared.combat_context.combat_battle_type_id,
        combat_game_context: shared.combat_context.combat_game_context,
        attacker_is_defending: shared.combat_context.attacker_is_defending,
        attacker_at_station: shared.combat_context.attacker_at_station,
    }
}

/// Symmetric defender-perspective fight-setup condition context for PvP `defender_osr`
/// (swaps attacker/defender ship records, owner/opponent factions, and role/station flags so
/// defender officers like Mitchell `SelfAtStation` or Tyler `SelfDefending + CaptureNode` evaluate
/// against the defender's own ship and perspective).
fn build_defender_officer_stat_condition_context(
    shared: &SharedScenarioData,
    attacker_ship_rec: &ShipRecord,
    defender_ship_rec: &ShipRecord,
) -> crate::data::profile::OfficerStatConditionContext {
    let defender_ship_type = Some(attacker_ship_rec.ship_type().as_data_slug().to_string());
    let defender_faction_slug = attacker_ship_rec
        .faction
        .as_deref()
        .and_then(OpponentFactionTag::from_data_slug)
        .and_then(OpponentFactionTag::as_data_slug)
        .map(str::to_string);
    let engagement_types: Vec<String> = shared
        .engagement_enemy_types
        .0
        .iter()
        .map(|t| crate::combat::types::enemy_type_to_key(*t).to_string())
        .collect();
    crate::data::profile::OfficerStatConditionContext {
        attacker_ship_class: Some(defender_ship_rec.ship_class.trim().to_string())
            .filter(|s| !s.is_empty()),
        attacker_ship_id: Some(defender_ship_rec.id.trim().to_string()).filter(|s| !s.is_empty()),
        attacker_owner_faction: defender_ship_rec.faction.clone(),
        defender_is_player_ship: true,
        defender_ship_type,
        defender_faction_id: None,
        defender_faction_slug,
        engagement_types,
        combat_battle_type_id: shared.combat_context.combat_battle_type_id,
        combat_game_context: shared.combat_context.combat_game_context,
        attacker_is_defending: !shared.combat_context.attacker_is_defending,
        attacker_at_station: shared
            .combat_context
            .engagement_enemy_types
            .contains(crate::combat::EnemyType::PvpStation),
    }
}

/// Optional LCARS-resolved **defender** officer crew (captain + bridge + below decks).
/// When present with a non-empty captain, seats are merged after hostile ship abilities and
/// static buff keys are folded into the defender [`Combatant`] (excluding isolytic cascade static;
/// see [`take_isolytic_cascade_static_bonus`] at combat input build time).
#[derive(Debug, Clone, Default)]
pub struct PlayerDefenderOfficerCrewOverride {
    pub captain: Option<String>,
    pub bridge: Option<Vec<Option<String>>>,
    pub below_deck: Option<Vec<Option<String>>>,
    pub below_decks_slots: usize,
}

fn pad_strings_first_repeat(mut v: Vec<String>, len: usize) -> Vec<String> {
    let first = v.first().cloned().unwrap_or_default();
    while v.len() < len {
        v.push(first.clone());
    }
    v.truncate(len);
    v
}

fn officer_display_for_index(officers_by_name: &HashMap<String, Officer>, id: &str) -> String {
    let key = normalize_lookup_key(id.trim());
    officers_by_name
        .get(&key)
        .map(|o| o.name.clone())
        .unwrap_or_else(|| id.to_string())
}

type PlayerDefenderOfficerBundle = (
    Vec<CrewSeatContext>,
    HashMap<String, f64>,
    crate::combat::CrewOfficerStatTotals,
    crate::combat::CrewOfficerStatTotals,
    Vec<crate::lcars::resolver::CrewedOfficerStats>,
    Vec<crate::lcars::PendingOfficerStatContribution>,
);

/// Upstream faction ID for `POLARON WAR STRONGHOLD` (`loca_id: 95001`).
/// Confirmed via live battle logs to enforce a 10-round combat limit rather than standard
/// hostile round scaling (`10 + level`).
const POLARON_WAR_STRONGHOLD_FACTION_ID: i64 = 3_277_455_289;
const POLARON_WAR_STRONGHOLD_MAX_ROUNDS: u32 = 10;

pub(crate) fn combat_rounds_for_hostile(hostile: &HostileRecord) -> u32 {
    if hostile
        .faction
        .as_ref()
        .is_some_and(|f| f.id == POLARON_WAR_STRONGHOLD_FACTION_ID)
    {
        POLARON_WAR_STRONGHOLD_MAX_ROUNDS
    } else {
        100u32.min(10u32.saturating_add(hostile.level))
    }
}

fn resolve_player_defender_officer_bundle(
    o: Option<&PlayerDefenderOfficerCrewOverride>,
    officers_by_name: &HashMap<String, Officer>,
    lcars_data: Option<&LcarsOfficerData>,
    resolve_options: &ResolveOptions,
) -> PlayerDefenderOfficerBundle {
    let Some(o) = o else {
        return (
            Vec::new(),
            HashMap::new(),
            crate::combat::CrewOfficerStatTotals::default(),
            crate::combat::CrewOfficerStatTotals::default(),
            Vec::new(),
            Vec::new(),
        );
    };
    let Some(cap) = o
        .captain
        .as_ref()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    else {
        return (
            Vec::new(),
            HashMap::new(),
            crate::combat::CrewOfficerStatTotals::default(),
            crate::combat::CrewOfficerStatTotals::default(),
            Vec::new(),
            Vec::new(),
        );
    };
    let bridge_src: Vec<String> = o
        .bridge
        .as_ref()
        .map(|v| {
            v.iter()
                .take(BRIDGE_SLOTS)
                .map(|slot| {
                    slot.as_ref()
                        .map(|id| officer_display_for_index(officers_by_name, id))
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    let bridge = pad_strings_first_repeat(bridge_src, BRIDGE_SLOTS);
    let bd_cap = o
        .below_decks_slots
        .clamp(MIN_BELOW_DECKS_SLOTS, MAX_BELOW_DECKS_SLOTS);
    let below_src: Vec<String> = o
        .below_deck
        .as_ref()
        .map(|v| {
            v.iter()
                .take(bd_cap)
                .map(|slot| {
                    slot.as_ref()
                        .map(|id| officer_display_for_index(officers_by_name, id))
                        .unwrap_or_default()
                })
                .collect()
        })
        .unwrap_or_default();
    let below_decks = pad_strings_first_repeat(below_src, bd_cap);
    let candidate = CrewCandidate {
        captain: cap.to_string(),
        bridge,
        below_decks,
    };
    let buffs = build_crew_and_buffs(&candidate, lcars_data, resolve_options);
    (
        buffs.crew.seats,
        buffs.static_buffs,
        buffs.officer_stat_totals,
        buffs.bridge_officer_stat_totals,
        buffs.officer_stat_rows,
        buffs.pending_officer_stat_contributions,
    )
}

#[cfg(test)]
pub(crate) fn scenario_to_combat_input(
    ship: &str,
    hostile: &str,
    candidate: &CrewCandidate,
    seed: u64,
    officers_by_name: &HashMap<String, Officer>,
    profile: &PlayerProfile,
    lcars_data: Option<&LcarsOfficerData>,
) -> CombatSimulationInput {
    let base_seed = stable_seed(
        ship,
        hostile,
        &candidate.captain,
        &candidate.bridge,
        &candidate.below_decks,
        seed,
    );
    let attacker_roster_officer_ids =
        roster_officer_ids_from_candidate(candidate, officers_by_name);

    let resolve_opts = ResolveOptions::default();
    let BuffSet {
        mut static_buffs,
        crew: CrewConfiguration { seats: crew_seats },
        proc_chance,
        proc_multiplier,
        officer_stat_totals,
        bridge_officer_stat_totals,
        officer_stat_rows,
        pending_officer_stat_contributions,
        dynamic_officer_stat_contributions,
    } = build_crew_and_buffs(candidate, lcars_data, &resolve_opts);
    let static_cascade_bonus = take_isolytic_cascade_static_bonus(&mut static_buffs);
    let static_health = take_static_health_pool_bonus(&mut static_buffs);
    let static_weapon_damage_pool = take_static_weapon_damage_pool_bonus(&mut static_buffs);

    if let (Some(ship_rec), Some(hostile_rec)) = (resolve_ship(ship), resolve_hostile(hostile)) {
        let defender_crew = hostile_defender_crew_for_scenario(&hostile_rec, profile);
        let (defender_mitigation, pierce) = mitigation_and_pierce_for_player_vs_hostile(
            &ship_rec,
            &hostile_rec,
            profile,
            &static_buffs,
        );
        let defender_hull = hostile_rec.hull_health;
        let rounds = combat_rounds_for_hostile(&hostile_rec);
        let combat_ctx = crate::data::officer_eligibility::resolve_combat_context(
            None,
            false,
            false,
            Some(&hostile_rec),
            None,
        );
        let engagement_enemy_types = combat_ctx.engagement_enemy_types.clone();
        let defender_ship_type_slug = combat_ctx
            .combat_defender_ship_type
            .unwrap_or_else(|| hostile_rec.ship_type_for_combat())
            .as_data_slug()
            .to_string();
        let cond_ctx = crate::data::profile::OfficerStatConditionContext {
            attacker_ship_class: Some(ship_rec.ship_class.trim().to_string())
                .filter(|s| !s.is_empty()),
            attacker_ship_id: Some(ship_rec.id.trim().to_string()).filter(|s| !s.is_empty()),
            attacker_owner_faction: ship_rec.faction.clone(),
            defender_is_player_ship: false,
            defender_ship_type: Some(defender_ship_type_slug),
            defender_faction_id: hostile_rec.faction.as_ref().map(|f| f.id),
            defender_faction_slug: hostile_rec
                .opponent_faction_tag()
                .as_data_slug()
                .map(str::to_string),
            engagement_types: engagement_enemy_types
                .0
                .iter()
                .map(|t| crate::combat::types::enemy_type_to_key(*t).to_string())
                .collect(),
            combat_battle_type_id: combat_ctx.combat_battle_type_id,
            combat_game_context: combat_ctx.combat_game_context,
            attacker_is_defending: combat_ctx.attacker_is_defending,
            attacker_at_station: combat_ctx.attacker_at_station,
        };
        let extra_target_weapon_damage = profile_target_weapon_damage_bonus_fraction(
            profile,
            combat_ctx.defender_is_outpost,
            combat_ctx.defender_is_armada_hostile,
        );
        let attacker_osr = crate::data::profile::compute_officer_stat_runtime_bonus_with_officers(
            officer_stat_totals,
            bridge_officer_stat_totals,
            &officer_stat_rows,
            &ship_rec,
            profile,
            ship_rec.faction.as_deref(),
            &static_buffs,
            &pending_officer_stat_contributions,
            &cond_ctx,
            &[],
        );
        let mut attacker = apply_profile_to_attacker_with_health_pool_and_target_weapon_bonus(
            Combatant {
                id: ship.to_string(),
                attack: ship_rec.attack,
                mitigation: 0.0,
                armor: 0.0,
                shield_deflection: 0.0,
                dodge: 0.0,
                damage_reduction: 0.0,
                pierce,
                crit_chance: ship_rec.crit_chance,
                crit_multiplier: ship_rec.combat_crit_multiplier(),
                crit_damage_floor: 0.0,
                proc_chance,
                proc_multiplier,
                end_of_round_damage: 0.0,
                hull_health: ship_rec.health_with_launch_bonuses().0,
                shield_health: ship_rec.health_with_launch_bonuses().1,
                shield_mitigation: ship_rec.shield_mitigation.unwrap_or(0.8),
                apex_barrier: 0.0,
                apex_shred: ship_rec.apex_shred,
                isolytic_damage: ship_rec.isolytic_damage,
                isolytic_defense: 0.0,
                weapons: ship_weapons_with_resolved_pierce_through(
                    &ship_rec,
                    &hostile_rec,
                    profile,
                    &static_buffs,
                ),
                hostile_mitigation_params: Some(player_inbound_mitigation_params(
                    &ship_rec,
                    &hostile_rec,
                )),
            },
            profile,
            ship_rec.faction.as_deref(),
            attacker_osr,
            static_health,
            extra_target_weapon_damage + static_weapon_damage_pool,
        );
        if !static_buffs.is_empty() {
            attacker = apply_static_buffs_to_combatant(attacker, &static_buffs);
        }
        let mut seats = crew_seats;
        extend_crew_with_ship_abilities(&mut seats, Some(&ship_rec));
        extend_crew_with_isolytic_cascade_profile_and_static(
            &mut seats,
            profile,
            static_cascade_bonus,
        );
        let weapon_damage_profile_additive_pool =
            weapon_damage_profile_additive_pool_from_env(profile);
        let profile_weapon_damage_fraction = profile_weapon_damage_fraction_for_combat(
            profile,
            ship_rec.faction.as_deref(),
            attacker_osr.attack_bonus,
            static_weapon_damage_pool,
            combat_ctx.defender_is_outpost,
            combat_ctx.defender_is_armada_hostile,
        );
        let officer_stat_round =
            crate::data::officer_stat_round::OfficerStatRoundContext::try_from_ship_and_buffs_with_officers(
                &ship_rec,
                profile,
                &static_buffs,
                officer_stat_totals,
                bridge_officer_stat_totals,
                &officer_stat_rows,
                &pending_officer_stat_contributions,
                &[],
                &dynamic_officer_stat_contributions,
                cond_ctx,
                static_health,
            );
        let mut defender = defender_combatant_from_hostile_record(
            hostile,
            &hostile_rec,
            defender_mitigation,
            ship_rec.ship_type(),
            ship_rec.to_defender_stats(),
            None,
        );
        defender = enrich_hostile_defender_for_scenario(
            defender,
            &hostile_rec,
            &ship_rec,
            profile,
            &static_buffs,
            &defender_crew,
        );
        return CombatSimulationInput {
            attacker,
            defender,
            defender_crew,
            crew: CrewConfiguration { seats },
            rounds,
            defender_hull,
            base_seed,
            weapon_damage_profile_additive_pool,
            profile_weapon_damage_fraction,
            defender_profile_weapon_damage_fraction: 0.0,
            engagement_enemy_types,
            defender_level: Some(hostile_rec.level),
            attacker_roster_officer_ids,
            incoming_shield_mitigation_bonus: 0.0,
            incoming_shield_mitigation_bonus_rounds: 0,
            attacker_owner_faction: attacker_owner_faction_from_ship(Some(&ship_rec)),
            officer_stat_round,
            combat_battle_type_id: combat_ctx.combat_battle_type_id,
            combat_game_context: combat_ctx.combat_game_context,
            attacker_is_defending: combat_ctx.attacker_is_defending,
            attacker_at_station: combat_ctx.attacker_at_station,
        };
    }

    let ship_hash = hash_identifier(ship);
    let hostile_hash = hash_identifier(hostile);
    let defender_hull = 260.0 + ((hostile_hash >> 16) % 280) as f64;
    let defender_mitigation = computed_defender_mitigation(ship, hostile);

    let mut attacker = apply_profile_to_attacker_with_health_pool_and_target_weapon_bonus(
        Combatant {
            id: ship.to_string(),
            attack: 95.0 + (ship_hash % 70) as f64,
            mitigation: 0.0,
            armor: 0.0,
            shield_deflection: 0.0,
            dodge: 0.0,
            damage_reduction: 0.0,
            pierce: 0.08 + ((ship_hash >> 8) % 14) as f64 / 100.0,
            crit_chance: 0.0,
            crit_multiplier: 1.0,
            crit_damage_floor: 0.0,
            proc_chance,
            proc_multiplier,
            end_of_round_damage: 0.0,
            hull_health: 1000.0,
            shield_health: 0.0,
            shield_mitigation: 0.8,
            apex_barrier: 0.0,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            isolytic_defense: 0.0,
            weapons: vec![],
            hostile_mitigation_params: None,
        },
        profile,
        None,
        // Placeholder combatant path: no real ship_rec, so no officer-stat runtime.
        crate::data::profile::OfficerStatRuntimeBonus::default(),
        static_health,
        static_weapon_damage_pool,
    );
    if !static_buffs.is_empty() {
        attacker = apply_static_buffs_to_combatant(attacker, &static_buffs);
    }

    let mut seats = crew_seats;
    extend_crew_with_ship_abilities(&mut seats, resolve_ship(ship).as_ref());
    extend_crew_with_isolytic_cascade_profile_and_static(&mut seats, profile, static_cascade_bonus);

    let defender_crew = CrewConfiguration { seats: Vec::new() };
    let weapon_damage_profile_additive_pool = weapon_damage_profile_additive_pool_from_env(profile);
    let profile_weapon_damage_fraction = profile_weapon_damage_fraction_for_combat(
        profile,
        None,
        0.0,
        static_weapon_damage_pool,
        false,
        false,
    );
    CombatSimulationInput {
        attacker,
        defender: Combatant {
            id: hostile.to_string(),
            attack: 0.0,
            mitigation: defender_mitigation,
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
            weapons: vec![],
            end_of_round_damage: 0.0,
            hull_health: defender_hull,
            shield_health: 400.0,
            shield_mitigation: 0.8,
            apex_barrier: 0.0,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            isolytic_defense: 0.0,
            hostile_mitigation_params: None,
        },
        defender_crew,
        crew: CrewConfiguration { seats },
        rounds: 3 + (hostile_hash % 4) as u32,
        defender_hull,
        base_seed,
        weapon_damage_profile_additive_pool,
        profile_weapon_damage_fraction,
        defender_profile_weapon_damage_fraction: 0.0,
        engagement_enemy_types: EnemyTypes::default(),
        defender_level: None,
        attacker_roster_officer_ids,
        incoming_shield_mitigation_bonus: 0.0,
        incoming_shield_mitigation_bonus_rounds: 0,
        attacker_owner_faction: attacker_owner_faction_from_ship(resolve_ship(ship).as_ref()),
        officer_stat_round: None,
        combat_battle_type_id: None,
        combat_game_context: crate::combat::CombatGameContext::OpenSpace,
        attacker_is_defending: false,
        attacker_at_station: false,
    }
}

fn synthetic_ship_type(identifier_hash: u64) -> ShipType {
    match identifier_hash % 4 {
        0 => ShipType::Battleship,
        1 => ShipType::Explorer,
        2 => ShipType::Interceptor,
        _ => ShipType::Survey,
    }
}

fn synthetic_defender_stats(hostile_hash: u64) -> DefenderStats {
    DefenderStats {
        armor: 120.0 + (hostile_hash % 260) as f64,
        shield_deflection: 110.0 + ((hostile_hash >> 11) % 240) as f64,
        dodge: 90.0 + ((hostile_hash >> 23) % 220) as f64,
    }
}

fn synthetic_attacker_stats(ship_hash: u64) -> AttackerStats {
    AttackerStats {
        armor_piercing: 85.0 + (ship_hash % 220) as f64,
        shield_piercing: 80.0 + ((ship_hash >> 9) % 210) as f64,
        accuracy: 75.0 + ((ship_hash >> 21) % 200) as f64,
    }
}

pub(crate) fn computed_defender_mitigation(ship: &str, hostile: &str) -> f64 {
    if let (Some(ship_rec), Some(hostile_rec)) = (resolve_ship(ship), resolve_hostile(hostile)) {
        return mitigation_for_hostile(
            hostile_rec.to_defender_stats(),
            ship_rec.to_attacker_stats(),
            hostile_rec.ship_type_for_combat(),
            hostile_rec.mystery_mitigation_factor.unwrap_or(0.0),
            hostile_rec.mitigation_floor.unwrap_or(MITIGATION_FLOOR),
            hostile_rec.mitigation_ceiling.unwrap_or(MITIGATION_CEILING),
        );
    }
    let attacker = synthetic_attacker_stats(hash_identifier(ship));
    let defender_hash = hash_identifier(hostile);
    let defender = synthetic_defender_stats(defender_hash);
    let ship_type = synthetic_ship_type(defender_hash);
    mitigation(defender, attacker, ship_type)
}

pub(crate) fn stable_seed(
    ship: &str,
    hostile: &str,
    captain: &str,
    bridge: &[String],
    below_decks: &[String],
    seed: u64,
) -> u64 {
    let mut acc = seed;
    for s in [ship, hostile, captain]
        .into_iter()
        .chain(bridge.iter().map(String::as_str))
        .chain(below_decks.iter().map(String::as_str))
    {
        for b in s.bytes() {
            acc = acc.wrapping_mul(37).wrapping_add(u64::from(b));
        }
    }
    acc
}

/// Candidate-independent seed base for paired scout comparisons (common random numbers).
///
/// All crews in one scout phase receive the same seed panel, reducing variance in differences
/// between crews. Final confirmation continues to use [`stable_seed`] so its evidence remains an
/// independent, candidate-distinct panel.
pub(crate) fn stable_scenario_seed_panel(ship: &str, hostile: &str, seed: u64) -> u64 {
    let mut acc = seed;
    for s in [ship, hostile, "__kobayashi_common_scout_panel_v1"] {
        for b in s.bytes() {
            acc = acc.wrapping_mul(37).wrapping_add(u64::from(b));
        }
    }
    acc
}

/// Process-cached tier-1 base ship cargo capacity keyed by `(asset_root, ship_id)` so standalone
/// scenario builders and benchmarks do not re-parse `hull_id_registry.json` and raw ship JSON on
/// every invocation.
fn standalone_ship_cargo_capacity_cached(asset_root: &Path, ship_id: &str) -> Option<f64> {
    use std::path::PathBuf;
    use std::sync::{Mutex, OnceLock};

    type CargoCapacityCache = Mutex<HashMap<(PathBuf, String), Option<f64>>>;
    static CACHE: OnceLock<CargoCapacityCache> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (asset_root.to_path_buf(), ship_id.to_string());
    if let Ok(guard) = cache.lock() {
        if let Some(&existing) = guard.get(&key) {
            return existing;
        }
    }
    let computed = (|| {
        let reg = crate::data::ship::load_hull_id_registry();
        let hull_id = reg
            .iter()
            .find_map(|(&hid, sid)| (sid == ship_id).then_some(hid))?;
        let raw = crate::data::ship::load_upstream_ship_raw(
            Path::new(crate::data::ship::DEFAULT_UPSTREAM_SHIPS_DIR),
            hull_id,
        )?;
        crate::data::ship::ship_cargo_capacity_from_raw(&raw, 1, None)
    })();
    if let Ok(mut guard) = cache.lock() {
        guard.insert(key, computed);
    }
    computed
}

/// Build scenario data for `(ship, hostile)` without a [DataRegistry] — same sources as legacy
/// [super::simulation::run_monte_carlo_parallel] (canonical officers, profile JSON, optional LCARS).
pub(crate) fn build_shared_scenario_data_standalone(
    ship: &str,
    hostile: &str,
    support_buffs: support_buffs::SupportBuffScenarioRequest<'_>,
    defender_opponent: DefenderOpponent,
    player_defender_officer_crew: Option<PlayerDefenderOfficerCrewOverride>,
) -> SharedScenarioData {
    build_shared_scenario_data_standalone_with_context(
        ship,
        hostile,
        support_buffs,
        defender_opponent,
        player_defender_officer_crew,
        ScenarioEngagementOverride::default(),
    )
}

pub(crate) fn build_shared_scenario_data_standalone_with_context(
    ship: &str,
    hostile: &str,
    support_buffs: support_buffs::SupportBuffScenarioRequest<'_>,
    defender_opponent: DefenderOpponent,
    player_defender_officer_crew: Option<PlayerDefenderOfficerCrewOverride>,
    engagement_override: ScenarioEngagementOverride,
) -> SharedScenarioData {
    let pid = profile_index::resolve_profile_id_for_api(None);
    build_shared_scenario_data_standalone_for_profile(
        ship,
        hostile,
        &pid,
        support_buffs,
        defender_opponent,
        player_defender_officer_crew,
        engagement_override,
    )
}

fn build_shared_scenario_data_standalone_for_profile(
    ship: &str,
    hostile: &str,
    pid: &str,
    support_buffs: support_buffs::SupportBuffScenarioRequest<'_>,
    defender_opponent: DefenderOpponent,
    player_defender_officer_crew: Option<PlayerDefenderOfficerCrewOverride>,
    engagement_override: ScenarioEngagementOverride,
) -> SharedScenarioData {
    let officer_index = load_canonical_officers(DEFAULT_CANONICAL_OFFICERS_PATH)
        .ok()
        .map(index_officers_by_name)
        .map(Arc::new)
        .unwrap_or_default();
    let profile_path_str = profile_path(pid, PROFILE_JSON)
        .to_string_lossy()
        .to_string();
    let ft_path = profile_path(pid, FORBIDDEN_TECH_IMPORTED)
        .to_string_lossy()
        .to_string();
    let mut profile = load_profile(&profile_path_str);
    let ship_rec = resolve_ship(ship);
    let equipped_ship = ship_rec.as_ref().and_then(|record| {
        let ships_path = profile_path(pid, SHIPS_IMPORTED);
        let imported_ships = import::load_imported_ships(&ships_path.to_string_lossy())?;
        owned_ship_for_loadout(
            &imported_ships,
            &crate::data::ship::load_hull_id_registry(),
            &record.id,
            None,
            None,
        )
    });
    let ft_entries = import::load_imported_forbidden_tech(&ft_path).unwrap_or_default();
    let mut forbidden_tech_derived_seats: Vec<CrewSeatContext> = Vec::new();
    let mut borg_alcove_hull_hp_bonus: Option<f64> = None;
    let forbidden_catalog =
        forbidden_chaos::load_forbidden_chaos(forbidden_chaos::DEFAULT_FORBIDDEN_CHAOS_PATH);
    let scale_by_level_tier = forbidden_tech_level_tier_scaling_enabled_from_env();
    let effective_fids: Vec<i64> = forbidden_catalog
        .as_ref()
        .map(|c| resolve_effective_tech_fids(&profile, equipped_ship, c))
        .unwrap_or_default();
    if let Some(ref catalog) = forbidden_catalog {
        if !effective_fids.is_empty() {
            merge_tech_fids_into_profile_with_level_tier(
                &mut profile,
                &effective_fids,
                &ft_entries,
                catalog,
                scale_by_level_tier,
            );
            forbidden_tech_derived_seats = forbidden_tech_derived_attack_phase_seats(
                &ft_entries,
                &effective_fids,
                catalog,
                scale_by_level_tier,
            );
            forbidden_tech_derived_seats.extend(
                quantum_slipstream_forbidden_tech_round_start_seats(
                    &ft_entries,
                    &effective_fids,
                    catalog,
                    scale_by_level_tier,
                ),
            );
            forbidden_tech_derived_seats.extend(temporal_conduit_chaos_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            forbidden_tech_derived_seats.extend(enaran_execution_post_chaos_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            forbidden_tech_derived_seats.extend(silicon_based_parasites_chaos_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            forbidden_tech_derived_seats.extend(infusion_modulator_forbidden_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            forbidden_tech_derived_seats.extend(squadron_forbidden_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            forbidden_tech_derived_seats.extend(ship_class_gated_torpedo_family_derived_seats(
                &ft_entries,
                &effective_fids,
                catalog,
                scale_by_level_tier,
            ));
            forbidden_tech_derived_seats.extend(borg_operating_table_forbidden_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
                scale_by_level_tier,
            ));
            forbidden_tech_derived_seats.extend(borg_nanoplating_forbidden_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            borg_alcove_hull_hp_bonus = borg_alcove_hull_hp_bonus_fraction(
                &ft_entries,
                &effective_fids,
                catalog,
                scale_by_level_tier,
            );
        }
    }

    let hostile_rec = resolve_hostile(hostile);
    let combat_context = crate::data::officer_eligibility::resolve_combat_context_with_tactical(
        engagement_override.enemy_type,
        engagement_override.wave_defense,
        defender_opponent.defender_is_player_ship(),
        hostile_rec.as_ref(),
        None,
        engagement_override.game_context,
        engagement_override.attacker_is_defending,
        engagement_override.attacker_at_station,
    );
    let defender_opponent = if combat_context.opponent_kind.is_player() {
        DefenderOpponent::Player
    } else {
        DefenderOpponent::Hostile
    };
    let (building_opponent, building_opponent_ship_type) = match defender_opponent {
        DefenderOpponent::Hostile => (
            BuildingDefenderOpponent::NpcHostile,
            combat_context.combat_defender_ship_type,
        ),
        DefenderOpponent::Player => (BuildingDefenderOpponent::PlayerShip, None),
    };
    let buildings = merge_scenario_building_bonuses(
        &mut profile,
        pid,
        ship_rec.as_ref(),
        building_opponent,
        building_opponent_ship_type,
    );

    let support_cat = SupportBuffCatalog::load(crate::runtime_paths::resolve(
        support_buffs::DEFAULT_SUPPORT_BUFFS_PATH,
    ))
    .ok();
    let (resolved_support_buffs, unknown_support_buff_ids) = match (
        support_cat.as_ref(),
        support_buffs.attacker.filter(|r| !r.is_empty()),
    ) {
        (Some(cat), Some(req)) => {
            let (resolved, unknown) = support_buffs::resolve_selected_support_buff_ids(cat, req);
            let resolved = support_buffs::retain_support_buffs_for_ship(
                cat,
                &resolved,
                ship_rec.as_ref().map(|r| r.id.as_str()),
            );
            (resolved, unknown)
        }
        _ => (Vec::new(), Vec::new()),
    };
    let sidecar_active = support_buffs.sidecar_fields_present();
    let support_research_gates =
        SupportBuffResearchGateState::from_resolved_support_buff_ids(&resolved_support_buffs);

    let shared_research_catalog = load_research_catalog(DEFAULT_RESEARCH_CATALOG_PATH);
    let canonical_overrides = load_research_canonical_overrides(DEFAULT_RESEARCH_CANONICAL_PATH);
    let research_path = profile_path(pid, RESEARCH_IMPORTED)
        .to_string_lossy()
        .into_owned();
    let imported_research = import::load_imported_research(&research_path).unwrap_or_default();
    let exclude_canonical_rids: HashSet<i64> = canonical_overrides.keys().copied().collect();
    let (incoming_shield_mitigation_bonus, incoming_shield_mitigation_bonus_rounds) =
        incoming_shield_mitigation_for_combat(&imported_research, &canonical_overrides);

    let research_derived_seats = if let Some(ref cat) = shared_research_catalog {
        merge_research_bonuses_into_profile(
            &mut profile,
            &imported_research,
            cat,
            Some(&exclude_canonical_rids),
        );
        research_derived_attack_phase_seats(
            &imported_research,
            cat,
            &support_research_gates,
            &canonical_overrides,
        )
    } else {
        Vec::new()
    };

    let research_for_buffs = if !resolved_support_buffs.is_empty() {
        shared_research_catalog.as_ref()
    } else {
        None
    };
    let (mut support_static_buffs, support_defender_static_buffs) = match support_cat.as_ref() {
        Some(c) if sidecar_active => (
            support_buffs::aggregate_support_static_for_attacker(c, &resolved_support_buffs),
            HashMap::new(),
        ),
        Some(c) => {
            support_buffs::aggregate_support_static_bonuses_split(c, &resolved_support_buffs)
        }
        None => (HashMap::new(), HashMap::new()),
    };
    if let Some(ref cat) = shared_research_catalog {
        support_buffs::augment_static_buffs_with_support_gated_research_excluding(
            &mut support_static_buffs,
            &imported_research,
            cat,
            &support_research_gates,
            Some(&exclude_canonical_rids),
        );
    }
    if let Some(ref cat) = support_cat {
        if !resolved_support_buffs.is_empty() {
            support_buffs::apply_support_buff_research_to_profile(
                &mut profile,
                cat,
                &resolved_support_buffs,
                research_for_buffs,
            );
        }
    }
    let applied_support_buffs = support_cat
        .as_ref()
        .map(|cat| support_buffs::describe_resolved_support_buffs(cat, &resolved_support_buffs))
        .unwrap_or_default();

    // LCARS is the sole officer source, built in-process from canonical; `None` only on load failure.
    let lcars_data = crate::lcars::build_officer_model_default()
        .ok()
        .map(LcarsOfficerData::new)
        .map(Arc::new);

    let roster_path = profile_path(pid, ROSTER_IMPORTED)
        .to_string_lossy()
        .to_string();
    let resolve_options = import::load_imported_roster(&roster_path)
        .map(|entries| resolve_options_from_roster(&entries))
        .unwrap_or_default();

    if let Some(ref cat) = shared_research_catalog {
        merge_ship_setup_research_bonuses_into_profile(
            &mut profile,
            &imported_research,
            cat,
            Some(&exclude_canonical_rids),
            ship_rec.as_ref().and_then(|s| s.grade),
            ship_rec
                .as_ref()
                .and_then(|s| ShipType::from_data_slug(&s.ship_class)),
        );
    }

    merge_native_research_bonuses(
        &mut profile,
        pid,
        ship_rec.as_ref(),
        &imported_research,
        shared_research_catalog.as_ref(),
        Some(&exclude_canonical_rids),
    );
    merge_native_consumable_bonuses(
        &mut profile,
        pid,
        ship_rec.as_ref(),
        defender_opponent == DefenderOpponent::Hostile
            && !combat_context.defender_is_armada_hostile,
    );
    let class_gated_tp_hull = forbidden_catalog.as_ref().and_then(|cat| {
        if effective_fids.is_empty() {
            return None;
        }
        ship_class_gated_torpedo_family_hull_hp_bonus_sum_for_resolved_ship(
            &ft_entries,
            &effective_fids,
            cat,
            scale_by_level_tier,
            ship_rec.as_ref(),
        )
    });
    let class_gated_tp_shield_mit = forbidden_catalog.as_ref().and_then(|cat| {
        if effective_fids.is_empty() {
            return None;
        }
        ship_class_gated_torpedo_family_hostile_shield_mitigation_sum_for_resolved_ship(
            &ft_entries,
            &effective_fids,
            cat,
            scale_by_level_tier,
            ship_rec.as_ref(),
        )
    });
    let class_gated_tp_accuracy = forbidden_catalog.as_ref().and_then(|cat| {
        if effective_fids.is_empty() {
            return None;
        }
        ship_class_gated_torpedo_family_hostile_accuracy_sum_for_resolved_ship(
            &ft_entries,
            &effective_fids,
            cat,
            scale_by_level_tier,
            ship_rec.as_ref(),
        )
    });

    apply_class_gated_torpedo_family_hostile_accuracy_to_profile(
        &mut profile,
        defender_opponent,
        class_gated_tp_accuracy,
    );

    let (
        cached_defender,
        cached_rounds,
        cached_defender_hull,
        cached_pierce,
        cached_defender_mitigation,
    ) = if let (Some(ref ship_r), Some(ref hostile_r)) = (&ship_rec, &hostile_rec) {
        let mut attacker_stats = ship_r.to_attacker_stats();
        apply_profile_piercing_to_attacker_stats(
            &mut attacker_stats,
            &profile,
            ship_r.faction.as_deref(),
        );
        let defender_combat_ship_type = combat_context
            .combat_defender_ship_type
            .unwrap_or_else(|| hostile_r.ship_type_for_combat());
        let defender_mitigation = mitigation_for_hostile(
            hostile_r.to_defender_stats(),
            attacker_stats,
            defender_combat_ship_type,
            hostile_r.mystery_mitigation_factor.unwrap_or(0.0),
            hostile_r.mitigation_floor.unwrap_or(MITIGATION_FLOOR),
            hostile_r.mitigation_ceiling.unwrap_or(MITIGATION_CEILING),
        );
        let pierce = pierce_damage_through_bonus(
            hostile_r.to_defender_stats(),
            attacker_stats,
            defender_combat_ship_type,
        );
        let defender = defender_combatant_from_hostile_record(
            hostile,
            hostile_r,
            defender_mitigation,
            ship_r.ship_type(),
            ship_r.to_defender_stats(),
            None,
        );
        let rounds = combat_rounds_for_hostile(hostile_r);
        (
            Some(defender),
            Some(rounds),
            Some(hostile_r.hull_health),
            Some(pierce),
            Some(defender_mitigation),
        )
    } else {
        (None, None, None, None, None)
    };

    let using_placeholder_combatants = cached_defender.is_none();

    let engagement_enemy_types = combat_context.engagement_enemy_types.clone();
    let defender_level = hostile_rec.as_ref().map(|h| h.level);

    let attacker_owner_faction = attacker_owner_faction_from_ship(ship_rec.as_ref());
    let defender_faction_tag = defender_faction_tag_for_scenario(hostile_rec.as_ref(), None);
    let (dual_gate_research_hull_hp, dual_gate_research_shield_hp) =
        dual_gate_hull_shield_for_scenario(
            shared_research_catalog.as_ref(),
            &imported_research,
            &exclude_canonical_rids,
            ship_rec.as_ref(),
            defender_faction_tag,
        );

    let (
        player_defender_officer_seats,
        player_defender_static_buffs,
        defender_officer_stat_totals,
        defender_bridge_officer_stat_totals,
        defender_officer_stat_rows,
        defender_pending_officer_stat_contributions,
    ) = resolve_player_defender_officer_bundle(
        player_defender_officer_crew.as_ref(),
        &officer_index,
        lcars_data.as_deref(),
        &resolve_options,
    );

    let imported_buffs =
        import::load_imported_buffs(&profile_path(pid, BUFFS_IMPORTED).to_string_lossy())
            .unwrap_or_default();
    let now = chrono::Utc::now().timestamp();
    let (native_defense_derived_seats, native_defense_rounding) =
        native_combat_start_seats_for_profile(
            &imported_buffs,
            now,
            ship_rec.as_ref(),
            profile.syndicate_level,
            defender_opponent.defender_is_player_ship(),
            &support_research_gates,
        );

    let asset_root = crate::runtime_paths::asset_root();
    let resource_names = crate::data::hostile_loca::load_resource_display_names_cached(asset_root);
    let ship_cargo_capacity = ship_rec
        .as_ref()
        .and_then(|s| standalone_ship_cargo_capacity_cached(asset_root, &s.id));

    let cargo_hold = crate::data::cargo::CargoHold::resolve(
        ship_cargo_capacity,
        ship_rec.as_ref(),
        &buildings,
        &imported_research,
        &imported_buffs,
        now,
    );
    let splicer_bonuses = crate::optimizer::loot::SplicerBonuses::resolve(
        hostile_rec.as_ref(),
        ship_rec.as_ref(),
        None,
        &imported_research,
        &imported_buffs,
        now,
    );
    let revenant_loot_bonuses = crate::optimizer::loot::RevenantLootBonuses::resolve(
        hostile_rec.as_ref(),
        ship_rec.as_ref(),
        None,
        &imported_research,
        &imported_buffs,
        now,
    );
    let armada_pillager_bonus = crate::optimizer::loot::resolve_armada_pillager_bonus(
        &imported_research,
        &imported_buffs,
        now,
    );
    crate::optimizer::transogen::apply_combat_bonuses(
        &mut support_static_buffs,
        ship_rec.as_ref(),
        hostile_rec.as_ref(),
        &combat_context,
        &resolved_support_buffs,
        &imported_research,
        &imported_buffs,
        now,
    );
    SharedScenarioData {
        black_flag_bonus: crate::optimizer::transogen::black_flag(
            ship_rec.as_ref(),
            None,
            hostile_rec.as_ref(),
        ),
        splicer_bonuses,
        revenant_loot_bonuses,
        armada_pillager_bonus,
        ship: ship.to_string(),
        hostile: hostile.to_string(),
        officer_index,
        profile,
        lcars_data,
        resolve_options,
        ship_rec,
        hostile_rec,
        cached_defender,
        cached_rounds,
        cached_defender_hull,
        cached_pierce,
        cached_defender_mitigation,
        using_placeholder_combatants,
        resolved_support_buffs,
        applied_support_buffs,
        support_static_buffs,
        support_defender_static_buffs,
        support_attacker_debuff_static_buffs: HashMap::new(),
        unknown_support_buff_ids,
        resolved_defender_support_buffs: vec![],
        resolved_defender_alliance_debuffs: vec![],
        unknown_defender_support_buff_ids: vec![],
        unknown_defender_alliance_debuffs_ids: vec![],
        applied_defender_support_buffs: vec![],
        applied_defender_alliance_debuffs: vec![],
        research_derived_seats,
        native_defense_derived_seats,
        native_defense_rounding,
        forbidden_tech_derived_seats,
        borg_alcove_hull_hp_bonus,
        class_gated_torpedo_family_hull_hp_bonus: class_gated_tp_hull,
        class_gated_torpedo_family_hostile_shield_mitigation_sum: class_gated_tp_shield_mit,
        defender_opponent,
        attacker_owner_faction,
        dual_gate_research_hull_hp,
        dual_gate_research_shield_hp,
        engagement_enemy_types,
        combat_context,
        defender_level,
        incoming_shield_mitigation_bonus,
        incoming_shield_mitigation_bonus_rounds,
        player_defender_officer_seats,
        player_defender_static_buffs,
        defender_officer_stat_totals,
        defender_bridge_officer_stat_totals,
        defender_officer_stat_rows,
        defender_pending_officer_stat_contributions,
        pvp: None,
        defender_ship_rec: None,
        defender_profile: None,
        defender_incoming_shield_mitigation_bonus: 0.0,
        defender_incoming_shield_mitigation_bonus_rounds: 0,
        cargo_hold,
        resource_names,
        single_fight_objective: Default::default(),
    }
}

fn merge_native_research_bonuses(
    profile: &mut PlayerProfile,
    pid: &str,
    ship: Option<&ShipRecord>,
    research: &[import::ResearchEntry],
    catalog: Option<&crate::data::research::ResearchCatalog>,
    excluded: Option<&HashSet<i64>>,
) {
    let Some(catalog) = catalog else {
        return;
    };
    let imported =
        import::load_imported_buffs(&profile_path(pid, BUFFS_IMPORTED).to_string_lossy())
            .unwrap_or_default();
    if let Some(native) = crate::data::native_research_buffs::research_bonuses_for_ship(
        &imported,
        ship.map(|ship| ship.ship_class.as_str()),
        ship.and_then(|ship| ship.grade),
        chrono::Utc::now().timestamp(),
    ) {
        replace_research_setup_bonuses_with_native_snapshot(
            profile,
            research,
            catalog,
            excluded,
            ship.and_then(|s| s.grade),
            ship.and_then(|s| ShipType::from_data_slug(&s.ship_class)),
            &native,
        );
    }
}

/// Resolve the immutable opponent domain before compiling combat-start pools.
/// Missing hostile records never establish the non-Armada condition.
#[cfg(test)]
fn is_non_armada_npc(opponent: DefenderOpponent, hostile: Option<&HostileRecord>) -> bool {
    opponent.defender_is_npc_hostile()
        && hostile.is_some_and(|h| h.ship_type_for_combat() != ShipType::Armada)
}

/// Add reviewed native account buffs to this scenario's in-memory profile once.
/// Combat-start piercing uses the same additive native percentage pool as launch
/// piercing, but only after its fixed NPC/non-Armada opponent gate is resolved.
fn merge_native_consumable_bonuses(
    profile: &mut PlayerProfile,
    pid: &str,
    ship: Option<&ShipRecord>,
    opponent_is_non_armada_npc: bool,
) {
    let imported =
        import::load_imported_buffs(&profile_path(pid, BUFFS_IMPORTED).to_string_lossy())
            .unwrap_or_default();
    let now = chrono::Utc::now().timestamp();
    let mut bonuses = crate::data::native_consumable_buffs::bonuses_for_imported_buffs(
        &imported,
        ship.map(|ship| ship.ship_class.as_str()),
        now,
    );
    if let Some(ship) = ship {
        for (stat, value) in
            crate::data::native_consumable_buffs::ship_gated_setup_bonuses_for_imported_buffs(
                &imported,
                ship.grade,
                ship.faction.as_deref(),
                &ship.id,
                Some(ship.ship_class.as_str()),
                now,
            )
        {
            *bonuses.entry(stat).or_default() += value;
        }
    }
    for (stat, value) in
        crate::data::native_consumable_buffs::combat_start_piercing_bonuses_for_imported_buffs(
            &imported,
            opponent_is_non_armada_npc,
            now,
        )
    {
        *bonuses.entry(stat).or_default() += value;
    }
    for (stat, value) in bonuses {
        *profile.bonuses.entry(stat).or_insert(0.0) += value;
    }
    for (stat, value) in
        crate::data::native_consumable_buffs::conditional_apex_bonuses_for_imported_buffs(
            &imported, now,
        )
    {
        *profile.bonuses.entry(stat).or_default() += value;
    }
}

fn merge_scenario_building_bonuses(
    profile: &mut PlayerProfile,
    pid: &str,
    ship: Option<&ShipRecord>,
    defender_opponent: BuildingDefenderOpponent,
    defender_ship_type: Option<ShipType>,
) -> Vec<import::BuildingEntry> {
    let imported_buffs =
        import::load_imported_buffs(&profile_path(pid, BUFFS_IMPORTED).to_string_lossy())
            .unwrap_or_default();
    let native = crate::data::native_building_buffs::building_bonuses_for_imported_buffs(
        &imported_buffs,
        ship.map(|ship| ship.ship_class.as_str()),
        profile.syndicate_level,
        chrono::Utc::now().timestamp(),
    );
    let buildings =
        import::load_imported_buildings(&profile_path(pid, BUILDINGS_IMPORTED).to_string_lossy())
            .unwrap_or_default();
    let building_index = if buildings.is_empty() {
        None
    } else {
        building::load_building_index(DEFAULT_BUILDINGS_INDEX_PATH)
    };
    let bid_to_id = building_index
        .as_ref()
        .and_then(|index| {
            load_bid_to_building_id(DEFAULT_STARBASE_MODULES_TRANSLATIONS_PATH, index)
        })
        .unwrap_or_default();
    let context = BuildingBonusContext {
        ops_level: profile
            .ops_level
            .or_else(|| infer_ops_level(&buildings, &bid_to_id)),
        mode: BuildingMode::ShipCombat,
        defender_opponent,
        attacker_faction: ship
            .and_then(|ship| ship.faction.as_deref())
            .map(BuildingAttackerFaction::from_ship_faction_slug)
            .unwrap_or(BuildingAttackerFaction::Unknown),
        attacker_ship_type: ship.map(|ship| ship_class_to_type(&ship.ship_class)),
        attacker_ship_grade: ship.and_then(|ship| ship.grade),
        defender_ship_type,
        ..Default::default()
    };
    let data_dir = Path::new(DEFAULT_BUILDINGS_INDEX_PATH)
        .parent()
        .unwrap_or_else(|| Path::new("data/buildings"));
    merge_building_bonuses_from_sources(
        profile,
        &buildings,
        &bid_to_id,
        building_index.as_ref(),
        data_dir,
        &context,
        native.as_ref(),
    );
    buildings
}

/// Resolve source membership and ranks once per scenario, outside crew search.
/// Opponent and combat-start gates remain typed conditions on the resulting seats.
fn native_combat_start_seats_for_profile(
    imported: &[import::GlobalBuffEntry],
    now: i64,
    ship: Option<&ShipRecord>,
    syndicate_level: Option<u32>,
    opponent_is_player: bool,
    support_gates: &SupportBuffResearchGateState,
) -> (Vec<CrewSeatContext>, bool) {
    let ship_class = ship.map(|ship| ship.ship_class.as_str());
    let mut seats =
        crate::data::native_research_buffs::combat_start_defense_seats_for_imported_buffs(
            imported, ship_class, now,
        );
    seats.extend(
        crate::data::native_building_buffs::combat_start_defense_seats_for_imported_buffs(
            imported, ship_class, now,
        ),
    );
    seats.extend(
        crate::data::native_consumable_buffs::combat_start_defense_seats_for_imported_buffs(
            imported, ship_class, now,
        ),
    );
    let has_defense_pool = |bonuses: &HashMap<String, f64>| {
        ["armor", "shield_deflection", "dodge"].iter().any(|stat| {
            bonuses
                .get(*stat)
                .is_some_and(|value| value.is_finite() && *value != 0.0)
        })
    };
    let launch_source_present =
        crate::data::native_research_buffs::research_bonuses_for_imported_buffs(
            imported, ship_class, now,
        )
        .as_ref()
        .is_some_and(has_defense_pool)
            || crate::data::native_building_buffs::building_bonuses_for_imported_buffs(
                imported,
                ship_class,
                syndicate_level,
                now,
            )
            .as_ref()
            .is_some_and(has_defense_pool)
            || has_defense_pool(
                &crate::data::native_consumable_buffs::bonuses_for_imported_buffs(
                    imported, ship_class, now,
                ),
            );
    let rounding = launch_source_present || !seats.is_empty();
    seats.extend(
        crate::data::native_research_buffs::combat_start_opponent_weapon_damage_reduction_seats_for_imported_buffs(
            imported, now,
        ),
    );
    let ship_grade = ship.and_then(|ship| ship.grade);
    let ship_id = ship.map(|ship| ship.id.as_str());
    seats.extend(
        crate::data::native_research_buffs::combat_start_offense_and_cdr_seats_for_ship_with_support_gates(
            imported,
            ship_grade,
            ship_id,
            support_gates,
            now,
        ),
    );
    seats.extend(
        crate::data::native_building_buffs::combat_start_offense_seats_for_imported_buffs(
            imported, ship_grade, now,
        ),
    );
    seats.extend(
        crate::data::native_consumable_buffs::combat_start_offense_seats_for_imported_buffs(
            imported, now,
        ),
    );
    seats.extend(
        crate::data::native_consumable_buffs::combat_start_apex_seats_for_imported_buffs(
            imported,
            ship.map(|ship| ship.id.as_str()),
            opponent_is_player,
            now,
        ),
    );
    seats.extend(
        crate::data::native_consumable_buffs::combat_start_infusion_seats_for_imported_buffs(
            imported, now,
        ),
    );
    (seats, rounding)
}

/// Merge buildings, research, and forbidden tech into a profile for PvP defender-side stats.
fn load_defender_profile_for_pvp(
    registry: &crate::data::data_registry::DataRegistry,
    defender_profile_id: &str,
    defender_ship_id: &str,
    defender_ship_grade: Option<u32>,
    equipped_ship: Option<i64>,
) -> (PlayerProfile, f64, u32) {
    let pid = profile_index::resolve_profile_id_for_api(Some(defender_profile_id));
    let profile_path_str = profile_path(&pid, PROFILE_JSON)
        .to_string_lossy()
        .to_string();
    let ft_path = profile_path(&pid, FORBIDDEN_TECH_IMPORTED)
        .to_string_lossy()
        .to_string();
    let mut profile = load_profile(&profile_path_str);
    let ft_entries = import::load_imported_forbidden_tech(&ft_path).unwrap_or_default();
    let scale_by_level_tier = forbidden_tech_level_tier_scaling_enabled_from_env();
    let effective_fids: Vec<i64> = registry
        .forbidden_chaos_catalog()
        .map(|c| resolve_effective_tech_fids(&profile, equipped_ship, c))
        .unwrap_or_default();
    if let Some(catalog) = registry.forbidden_chaos_catalog() {
        if !effective_fids.is_empty() {
            merge_tech_fids_into_profile_with_level_tier(
                &mut profile,
                &effective_fids,
                &ft_entries,
                catalog,
                scale_by_level_tier,
            );
        }
    }
    merge_scenario_building_bonuses(
        &mut profile,
        &pid,
        resolve_ship(defender_ship_id).as_ref(),
        BuildingDefenderOpponent::PlayerShip,
        None,
    );
    let research_path = profile_path(&pid, RESEARCH_IMPORTED)
        .to_string_lossy()
        .into_owned();
    let imported_research = import::load_imported_research(&research_path).unwrap_or_default();
    let canonical_overrides = load_research_canonical_overrides(DEFAULT_RESEARCH_CANONICAL_PATH);
    let exclude_canonical_rids: HashSet<i64> = canonical_overrides.keys().copied().collect();
    let (incoming_shield_mitigation_bonus, incoming_shield_mitigation_bonus_rounds) =
        incoming_shield_mitigation_for_combat(&imported_research, &canonical_overrides);
    if let Some(catalog) = registry.research_catalog() {
        merge_research_bonuses_into_profile(
            &mut profile,
            &imported_research,
            catalog,
            Some(&exclude_canonical_rids),
        );
        merge_ship_setup_research_bonuses_into_profile(
            &mut profile,
            &imported_research,
            catalog,
            Some(&exclude_canonical_rids),
            defender_ship_grade,
            registry
                .resolve_ship(defender_ship_id)
                .and_then(|s| ShipType::from_data_slug(&s.ship_class)),
        );
    }
    merge_native_research_bonuses(
        &mut profile,
        &pid,
        registry.resolve_ship(defender_ship_id).as_ref(),
        &imported_research,
        registry.research_catalog(),
        Some(&exclude_canonical_rids),
    );
    merge_native_consumable_bonuses(
        &mut profile,
        &pid,
        registry.resolve_ship(defender_ship_id).as_ref(),
        false,
    );
    (
        profile,
        incoming_shield_mitigation_bonus,
        incoming_shield_mitigation_bonus_rounds,
    )
}

/// Build SharedScenarioData from registry (officers, ship, hostile) and load profile/roster/LCARS at call time.
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_shared_scenario_data_from_registry(
    registry: &crate::data::data_registry::DataRegistry,
    ship: &str,
    hostile: &str,
    ship_tier: Option<u32>,
    ship_level: Option<u32>,
    profile_id: Option<&str>,
    support_buffs: support_buffs::SupportBuffScenarioRequest<'_>,
    defender_opponent: DefenderOpponent,
    player_defender_officer_crew: Option<PlayerDefenderOfficerCrewOverride>,
    pvp: Option<PvpScenarioParams>,
) -> SharedScenarioData {
    build_shared_scenario_data_from_registry_with_context(
        registry,
        ship,
        hostile,
        ship_tier,
        ship_level,
        profile_id,
        support_buffs,
        defender_opponent,
        player_defender_officer_crew,
        pvp,
        ScenarioEngagementOverride::default(),
    )
}

/// Like [`build_shared_scenario_data_from_registry`], applying optional user engagement overrides
/// (`enemy_type`, `wave_defense`) through [`crate::data::officer_eligibility::resolve_combat_context`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_shared_scenario_data_from_registry_with_context(
    registry: &crate::data::data_registry::DataRegistry,
    ship: &str,
    hostile: &str,
    ship_tier: Option<u32>,
    ship_level: Option<u32>,
    profile_id: Option<&str>,
    support_buffs: support_buffs::SupportBuffScenarioRequest<'_>,
    defender_opponent: DefenderOpponent,
    player_defender_officer_crew: Option<PlayerDefenderOfficerCrewOverride>,
    pvp: Option<PvpScenarioParams>,
    engagement_override: ScenarioEngagementOverride,
) -> SharedScenarioData {
    let officer_index = Arc::clone(&registry.officers.by_name);

    let pid = profile_index::resolve_profile_id_for_api(profile_id);
    let profile_path_str = profile_path(&pid, PROFILE_JSON)
        .to_string_lossy()
        .to_string();
    let roster_path = profile_path(&pid, ROSTER_IMPORTED)
        .to_string_lossy()
        .to_string();
    let ships_path = profile_path(&pid, SHIPS_IMPORTED)
        .to_string_lossy()
        .to_string();
    let ft_path = profile_path(&pid, FORBIDDEN_TECH_IMPORTED)
        .to_string_lossy()
        .to_string();

    let imported_ships = import::load_imported_ships(&ships_path).unwrap_or_default();
    let ship_rec = registry.resolve_ship_with_tier_level_and_imported_components(
        ship,
        ship_tier,
        ship_level,
        &imported_ships,
    );
    let hostile_rec = if pvp.is_some() {
        None
    } else {
        registry.resolve_hostile(hostile)
    };
    let (
        defender_ship_rec,
        mut defender_profile,
        defender_incoming_shield_mitigation_bonus,
        defender_incoming_shield_mitigation_bonus_rounds,
    ) = if let Some(ref pvp_cfg) = pvp {
        let defender_ships_path = profile_path(&pvp_cfg.defender_profile_id, SHIPS_IMPORTED)
            .to_string_lossy()
            .to_string();
        let defender_imported_ships =
            import::load_imported_ships(&defender_ships_path).unwrap_or_default();
        let def_rec = registry.resolve_ship_with_tier_level_and_imported_components(
            &pvp_cfg.defender_ship,
            pvp_cfg.defender_ship_tier,
            pvp_cfg.defender_ship_level,
            &defender_imported_ships,
        );
        let equipped_ship = def_rec.as_ref().and_then(|record| {
            owned_ship_for_loadout(
                &defender_imported_ships,
                registry.hull_id_registry(),
                &record.id,
                pvp_cfg.defender_ship_tier,
                pvp_cfg.defender_ship_level,
            )
        });
        let (def_prof, ism, ismr) = load_defender_profile_for_pvp(
            registry,
            &pvp_cfg.defender_profile_id,
            &pvp_cfg.defender_ship,
            def_rec.as_ref().and_then(|s| s.grade),
            equipped_ship,
        );
        (def_rec, Some(def_prof), ism, ismr)
    } else {
        (None, None, 0.0, 0)
    };

    let combat_context = crate::data::officer_eligibility::resolve_combat_context_with_tactical(
        engagement_override.enemy_type,
        engagement_override.wave_defense,
        pvp.is_some() || defender_opponent.defender_is_player_ship(),
        hostile_rec.as_ref(),
        defender_ship_rec.as_ref().map(|s| s.ship_type()),
        engagement_override.game_context,
        engagement_override.attacker_is_defending,
        engagement_override.attacker_at_station,
    );
    let defender_opponent = if combat_context.opponent_kind.is_player() {
        DefenderOpponent::Player
    } else {
        DefenderOpponent::Hostile
    };

    // Merge order invariants (profile bonus layer):
    // 1) forbidden/chaos tech (by fid) — may be scaled by tier/level (opt-in)
    // 2) buildings (by bid) — contextualized by ops level + mode
    // 3) research (by rid) — requires research catalog
    let mut profile = load_profile(&profile_path_str);
    let equipped_ship = ship_rec.as_ref().and_then(|record| {
        owned_ship_for_loadout(
            &imported_ships,
            registry.hull_id_registry(),
            &record.id,
            ship_tier,
            ship_level,
        )
    });
    let ft_entries = import::load_imported_forbidden_tech(&ft_path).unwrap_or_default();
    let mut forbidden_tech_derived_seats: Vec<CrewSeatContext> = Vec::new();
    let mut borg_alcove_hull_hp_bonus: Option<f64> = None;
    let scale_by_level_tier = forbidden_tech_level_tier_scaling_enabled_from_env();
    let effective_fids: Vec<i64> = registry
        .forbidden_chaos_catalog()
        .map(|c| resolve_effective_tech_fids(&profile, equipped_ship, c))
        .unwrap_or_default();
    if let Some(catalog) = registry.forbidden_chaos_catalog() {
        if !effective_fids.is_empty() {
            merge_tech_fids_into_profile_with_level_tier(
                &mut profile,
                &effective_fids,
                &ft_entries,
                catalog,
                scale_by_level_tier,
            );
            forbidden_tech_derived_seats = forbidden_tech_derived_attack_phase_seats(
                &ft_entries,
                &effective_fids,
                catalog,
                scale_by_level_tier,
            );
            forbidden_tech_derived_seats.extend(
                quantum_slipstream_forbidden_tech_round_start_seats(
                    &ft_entries,
                    &effective_fids,
                    catalog,
                    scale_by_level_tier,
                ),
            );
            forbidden_tech_derived_seats.extend(temporal_conduit_chaos_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            forbidden_tech_derived_seats.extend(enaran_execution_post_chaos_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            forbidden_tech_derived_seats.extend(silicon_based_parasites_chaos_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            forbidden_tech_derived_seats.extend(infusion_modulator_forbidden_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            forbidden_tech_derived_seats.extend(squadron_forbidden_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            forbidden_tech_derived_seats.extend(ship_class_gated_torpedo_family_derived_seats(
                &ft_entries,
                &effective_fids,
                catalog,
                scale_by_level_tier,
            ));
            forbidden_tech_derived_seats.extend(borg_operating_table_forbidden_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
                scale_by_level_tier,
            ));
            forbidden_tech_derived_seats.extend(borg_nanoplating_forbidden_tech_seats(
                &ft_entries,
                &effective_fids,
                catalog,
            ));
            borg_alcove_hull_hp_bonus = borg_alcove_hull_hp_bonus_fraction(
                &ft_entries,
                &effective_fids,
                catalog,
                scale_by_level_tier,
            );
        }
    }

    let (building_opponent, building_opponent_ship_type) = match defender_opponent {
        DefenderOpponent::Hostile => (
            BuildingDefenderOpponent::NpcHostile,
            combat_context.combat_defender_ship_type,
        ),
        DefenderOpponent::Player => (BuildingDefenderOpponent::PlayerShip, None),
    };
    let buildings = merge_scenario_building_bonuses(
        &mut profile,
        &pid,
        ship_rec.as_ref(),
        building_opponent,
        building_opponent_ship_type,
    );

    let (resolved_support_buffs, unknown_support_buff_ids) = match (
        registry.support_buffs_catalog(),
        support_buffs.attacker.filter(|r| !r.is_empty()),
    ) {
        (Some(cat), Some(req)) => {
            let (resolved, unknown) = support_buffs::resolve_selected_support_buff_ids(cat, req);
            let resolved = support_buffs::retain_support_buffs_for_ship(
                cat,
                &resolved,
                ship_rec.as_ref().map(|r| r.id.as_str()),
            );
            (resolved, unknown)
        }
        _ => (Vec::new(), Vec::new()),
    };
    let sidecar_active = support_buffs.sidecar_fields_present();
    let support_research_gates =
        SupportBuffResearchGateState::from_resolved_support_buff_ids(&resolved_support_buffs);

    let research_path = profile_path(&pid, RESEARCH_IMPORTED)
        .to_string_lossy()
        .into_owned();
    let imported_research = import::load_imported_research(&research_path).unwrap_or_default();
    let canonical_overrides = load_research_canonical_overrides(DEFAULT_RESEARCH_CANONICAL_PATH);
    let exclude_canonical_rids: HashSet<i64> = canonical_overrides.keys().copied().collect();
    let (incoming_shield_mitigation_bonus, incoming_shield_mitigation_bonus_rounds) =
        incoming_shield_mitigation_for_combat(&imported_research, &canonical_overrides);

    let research_derived_seats = if let Some(catalog) = registry.research_catalog() {
        merge_research_bonuses_into_profile(
            &mut profile,
            &imported_research,
            catalog,
            Some(&exclude_canonical_rids),
        );
        research_derived_attack_phase_seats(
            &imported_research,
            catalog,
            &support_research_gates,
            &canonical_overrides,
        )
    } else {
        Vec::new()
    };

    let research_for_buffs = if !resolved_support_buffs.is_empty() {
        registry.research_catalog()
    } else {
        None
    };
    let (mut support_static_buffs, mut support_defender_static_buffs) =
        match registry.support_buffs_catalog() {
            Some(c) if sidecar_active => (
                support_buffs::aggregate_support_static_for_attacker(c, &resolved_support_buffs),
                HashMap::new(),
            ),
            Some(c) => {
                support_buffs::aggregate_support_static_bonuses_split(c, &resolved_support_buffs)
            }
            None => (HashMap::new(), HashMap::new()),
        };
    if let Some(cat) = registry.research_catalog() {
        support_buffs::augment_static_buffs_with_support_gated_research_excluding(
            &mut support_static_buffs,
            &imported_research,
            cat,
            &support_research_gates,
            Some(&exclude_canonical_rids),
        );
    }
    if let Some(cat) = registry.support_buffs_catalog() {
        if !resolved_support_buffs.is_empty() {
            support_buffs::apply_support_buff_research_to_profile(
                &mut profile,
                cat,
                &resolved_support_buffs,
                research_for_buffs,
            );
        }
    }
    let applied_support_buffs = registry
        .support_buffs_catalog()
        .map(|cat| support_buffs::describe_resolved_support_buffs(cat, &resolved_support_buffs))
        .unwrap_or_default();

    let lcars_data = registry.lcars_index().cloned();

    let resolve_options = import::load_imported_roster(&roster_path)
        .map(|entries| resolve_options_from_roster(&entries))
        .unwrap_or_default();

    if let Some(cat) = registry.research_catalog() {
        merge_ship_setup_research_bonuses_into_profile(
            &mut profile,
            &imported_research,
            cat,
            Some(&exclude_canonical_rids),
            ship_rec.as_ref().and_then(|s| s.grade),
            ship_rec
                .as_ref()
                .and_then(|s| ShipType::from_data_slug(&s.ship_class)),
        );
    }
    merge_native_research_bonuses(
        &mut profile,
        &pid,
        ship_rec.as_ref(),
        &imported_research,
        registry.research_catalog(),
        Some(&exclude_canonical_rids),
    );
    merge_native_consumable_bonuses(
        &mut profile,
        &pid,
        ship_rec.as_ref(),
        defender_opponent == DefenderOpponent::Hostile
            && !combat_context.defender_is_armada_hostile,
    );

    let mut pvp_sidecar = support_buffs::SupportBuffPvpSidecarResolution::default();
    if pvp.is_some() {
        if let Some(cat) = registry.support_buffs_catalog() {
            pvp_sidecar = support_buffs::resolve_pvp_support_sidecars(
                cat,
                support_buffs.defender_support,
                support_buffs.defender_alliance_debuffs,
            );
            if !pvp_sidecar.defender_static.is_empty() {
                support_defender_static_buffs = support_buffs::merge_static_buff_maps(
                    &support_defender_static_buffs,
                    &pvp_sidecar.defender_static,
                );
            }
            if let Some(def_prof) = defender_profile.as_mut() {
                if !pvp_sidecar.resolved_defender_support.is_empty() {
                    support_buffs::apply_support_buff_research_to_profile(
                        def_prof,
                        cat,
                        &pvp_sidecar.resolved_defender_support,
                        registry.research_catalog(),
                    );
                }
            }
            if !pvp_sidecar.resolved_alliance_debuffs.is_empty() {
                support_buffs::apply_support_buff_research_to_profile(
                    &mut profile,
                    cat,
                    &pvp_sidecar.resolved_alliance_debuffs,
                    registry.research_catalog(),
                );
            }
        }
    }

    let class_gated_tp_hull = registry.forbidden_chaos_catalog().and_then(|cat| {
        if effective_fids.is_empty() {
            return None;
        }
        ship_class_gated_torpedo_family_hull_hp_bonus_sum_for_resolved_ship(
            &ft_entries,
            &effective_fids,
            cat,
            scale_by_level_tier,
            ship_rec.as_ref(),
        )
    });
    let class_gated_tp_shield_mit = registry.forbidden_chaos_catalog().and_then(|cat| {
        if effective_fids.is_empty() {
            return None;
        }
        ship_class_gated_torpedo_family_hostile_shield_mitigation_sum_for_resolved_ship(
            &ft_entries,
            &effective_fids,
            cat,
            scale_by_level_tier,
            ship_rec.as_ref(),
        )
    });
    let class_gated_tp_accuracy = registry.forbidden_chaos_catalog().and_then(|cat| {
        if effective_fids.is_empty() {
            return None;
        }
        ship_class_gated_torpedo_family_hostile_accuracy_sum_for_resolved_ship(
            &ft_entries,
            &effective_fids,
            cat,
            scale_by_level_tier,
            ship_rec.as_ref(),
        )
    });

    apply_class_gated_torpedo_family_hostile_accuracy_to_profile(
        &mut profile,
        defender_opponent,
        class_gated_tp_accuracy,
    );

    let (
        cached_defender,
        cached_rounds,
        cached_defender_hull,
        cached_pierce,
        cached_defender_mitigation,
    ) = if let (Some(ref ship_r), Some(ref def_ship_r), Some(ref def_profile)) =
        (&ship_rec, &defender_ship_rec, &defender_profile)
    {
        let empty_buffs = HashMap::new();
        let (defender_mitigation, pierce) =
            mitigation_and_pierce_for_player_vs_player(ship_r, def_ship_r, &profile, &empty_buffs);
        let def_level = pvp
            .as_ref()
            .and_then(|p| p.defender_ship_level)
            .unwrap_or(1);
        let rounds = 100u32.min(10u32.saturating_add(def_level));
        let defender_id = pvp
            .as_ref()
            .map(|p| p.defender_ship.as_str())
            .unwrap_or(hostile);
        let defender = defender_combatant_from_ship_record(
            defender_id,
            def_ship_r,
            defender_mitigation,
            ship_r.ship_type(),
            ship_r.to_defender_stats(),
            def_profile,
            &empty_buffs,
        );
        // Profile + officer-stat runtime (including Phase 4c cross-side debuffs) applied per
        // candidate in [`scenario_to_combat_input_from_shared`] via [`build_pvp_defender_combatant`].
        (
            Some(defender),
            Some(rounds),
            Some(def_ship_r.hull_health),
            Some(pierce),
            Some(defender_mitigation),
        )
    } else if let (Some(ref ship_r), Some(ref hostile_r)) = (&ship_rec, &hostile_rec) {
        let mut attacker_stats = ship_r.to_attacker_stats();
        apply_profile_piercing_to_attacker_stats(
            &mut attacker_stats,
            &profile,
            ship_r.faction.as_deref(),
        );
        let defender_combat_ship_type = combat_context
            .combat_defender_ship_type
            .unwrap_or_else(|| hostile_r.ship_type_for_combat());
        let defender_mitigation = mitigation_for_hostile(
            hostile_r.to_defender_stats(),
            attacker_stats,
            defender_combat_ship_type,
            hostile_r.mystery_mitigation_factor.unwrap_or(0.0),
            hostile_r.mitigation_floor.unwrap_or(MITIGATION_FLOOR),
            hostile_r.mitigation_ceiling.unwrap_or(MITIGATION_CEILING),
        );
        let pierce = pierce_damage_through_bonus(
            hostile_r.to_defender_stats(),
            attacker_stats,
            defender_combat_ship_type,
        );
        let defender = defender_combatant_from_hostile_record(
            hostile,
            hostile_r,
            defender_mitigation,
            ship_r.ship_type(),
            ship_r.to_defender_stats(),
            None,
        );
        let rounds = combat_rounds_for_hostile(hostile_r);
        (
            Some(defender),
            Some(rounds),
            Some(hostile_r.hull_health),
            Some(pierce),
            Some(defender_mitigation),
        )
    } else {
        (None, None, None, None, None)
    };

    let using_placeholder_combatants = cached_defender.is_none();

    let engagement_enemy_types = combat_context.engagement_enemy_types.clone();
    let defender_level = if let Some(ref pvp_cfg) = pvp {
        pvp_cfg.defender_ship_level
    } else {
        hostile_rec.as_ref().map(|h| h.level)
    };

    let attacker_owner_faction = attacker_owner_faction_from_ship(ship_rec.as_ref());
    let defender_faction_tag =
        defender_faction_tag_for_scenario(hostile_rec.as_ref(), defender_ship_rec.as_ref());
    let (dual_gate_research_hull_hp, dual_gate_research_shield_hp) =
        dual_gate_hull_shield_for_scenario(
            registry.research_catalog(),
            &imported_research,
            &exclude_canonical_rids,
            ship_rec.as_ref(),
            defender_faction_tag,
        );

    // In PvP, resolve defender officer tiers/levels from the opponent's own profile
    // (`pvp.defender_profile_id`), never leaking the attacker's imported roster.
    let defender_resolve_options = if let Some(ref pvp_cfg) = pvp {
        let def_pid = profile_index::resolve_profile_id_for_api(Some(&pvp_cfg.defender_profile_id));
        let def_roster_path = profile_path(&def_pid, ROSTER_IMPORTED)
            .to_string_lossy()
            .to_string();
        import::load_imported_roster(&def_roster_path)
            .map(|entries| resolve_options_from_roster(&entries))
            .unwrap_or_default()
    } else {
        resolve_options.clone()
    };

    let (
        player_defender_officer_seats,
        player_defender_static_buffs,
        defender_officer_stat_totals,
        defender_bridge_officer_stat_totals,
        defender_officer_stat_rows,
        defender_pending_officer_stat_contributions,
    ) = resolve_player_defender_officer_bundle(
        player_defender_officer_crew.as_ref(),
        &officer_index,
        lcars_data.as_deref(),
        &defender_resolve_options,
    );

    let scenario_hostile_key = pvp
        .as_ref()
        .map(|p| p.defender_ship.clone())
        .unwrap_or_else(|| hostile.to_string());

    let imported_buffs =
        import::load_imported_buffs(&profile_path(&pid, BUFFS_IMPORTED).to_string_lossy())
            .unwrap_or_default();
    let now = chrono::Utc::now().timestamp();
    let (native_defense_derived_seats, native_defense_rounding) =
        native_combat_start_seats_for_profile(
            &imported_buffs,
            now,
            ship_rec.as_ref(),
            profile.syndicate_level,
            defender_opponent.defender_is_player_ship(),
            &support_research_gates,
        );

    let ship_cargo_capacity =
        registry.resolve_ship_cargo_capacity(ship, ship_tier, ship_level, &imported_ships);
    let resource_names = registry.resource_names_arc();

    let cargo_hold = crate::data::cargo::CargoHold::resolve(
        ship_cargo_capacity,
        ship_rec.as_ref(),
        &buildings,
        &imported_research,
        &imported_buffs,
        now,
    );
    let splicer_bonuses = crate::optimizer::loot::SplicerBonuses::resolve(
        hostile_rec.as_ref(),
        ship_rec.as_ref(),
        ship_level,
        &imported_research,
        &imported_buffs,
        now,
    );
    let revenant_loot_bonuses = crate::optimizer::loot::RevenantLootBonuses::resolve(
        hostile_rec.as_ref(),
        ship_rec.as_ref(),
        ship_level,
        &imported_research,
        &imported_buffs,
        now,
    );
    let armada_pillager_bonus = crate::optimizer::loot::resolve_armada_pillager_bonus(
        &imported_research,
        &imported_buffs,
        now,
    );
    crate::optimizer::transogen::apply_combat_bonuses(
        &mut support_static_buffs,
        ship_rec.as_ref(),
        hostile_rec.as_ref(),
        &combat_context,
        &resolved_support_buffs,
        &imported_research,
        &imported_buffs,
        now,
    );
    SharedScenarioData {
        black_flag_bonus: crate::optimizer::transogen::black_flag(
            ship_rec.as_ref(),
            ship_level,
            hostile_rec.as_ref(),
        ),
        splicer_bonuses,
        revenant_loot_bonuses,
        armada_pillager_bonus,
        ship: ship.to_string(),
        hostile: scenario_hostile_key,
        officer_index,
        profile,
        lcars_data,
        resolve_options,
        ship_rec,
        hostile_rec,
        cached_defender,
        cached_rounds,
        cached_defender_hull,
        cached_pierce,
        cached_defender_mitigation,
        using_placeholder_combatants,
        resolved_support_buffs,
        applied_support_buffs,
        support_static_buffs,
        support_defender_static_buffs,
        support_attacker_debuff_static_buffs: pvp_sidecar.attacker_debuff_static,
        unknown_support_buff_ids,
        resolved_defender_support_buffs: pvp_sidecar.resolved_defender_support,
        resolved_defender_alliance_debuffs: pvp_sidecar.resolved_alliance_debuffs,
        unknown_defender_support_buff_ids: pvp_sidecar.unknown_defender_support,
        unknown_defender_alliance_debuffs_ids: pvp_sidecar.unknown_alliance_debuffs,
        applied_defender_support_buffs: pvp_sidecar.applied_defender_support,
        applied_defender_alliance_debuffs: pvp_sidecar.applied_alliance_debuffs,
        research_derived_seats,
        native_defense_derived_seats,
        native_defense_rounding,
        forbidden_tech_derived_seats,
        borg_alcove_hull_hp_bonus,
        class_gated_torpedo_family_hull_hp_bonus: class_gated_tp_hull,
        class_gated_torpedo_family_hostile_shield_mitigation_sum: class_gated_tp_shield_mit,
        defender_opponent,
        attacker_owner_faction,
        dual_gate_research_hull_hp,
        dual_gate_research_shield_hp,
        engagement_enemy_types,
        combat_context,
        defender_level,
        incoming_shield_mitigation_bonus,
        incoming_shield_mitigation_bonus_rounds,
        player_defender_officer_seats,
        player_defender_static_buffs,
        defender_officer_stat_totals,
        defender_bridge_officer_stat_totals,
        defender_officer_stat_rows,
        defender_pending_officer_stat_contributions,
        pvp,
        defender_ship_rec,
        defender_profile,
        defender_incoming_shield_mitigation_bonus,
        defender_incoming_shield_mitigation_bonus_rounds,
        cargo_hold,
        resource_names,
        single_fight_objective: Default::default(),
    }
}

fn infer_ops_level(
    imported_buildings: &[import::BuildingEntry],
    bid_to_id: &HashMap<i64, String>,
) -> Option<u32> {
    imported_buildings.iter().find_map(|entry| {
        let id = bid_to_id.get(&entry.bid)?;
        if id != "ops_center" {
            return None;
        }
        if entry.level < 0 {
            return Some(0);
        }
        Some(entry.level.min(i64::from(u32::MAX)) as u32)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use std::sync::Mutex;

    use crate::combat::abilities::{AbilityClass, AbilityCondition, CrewSeat};
    use crate::combat::AttackerStats;
    use crate::combat::OpponentFactionTag;
    use crate::data::data_registry::DataRegistry;
    use crate::data::forbidden_chaos::{ForbiddenChaosList, ForbiddenChaosRecord};
    use crate::data::hostile::load_hostile_record;
    use crate::data::import::BuildingEntry;
    use crate::data::profile::{
        merge_ship_grade_research_bonuses_into_profile,
        merge_tech_fids_into_profile_with_level_tier,
    };
    use crate::data::profile_index::{
        create_profile, delete_profile, load_profile_index, profile_path, PROFILE_JSON,
        RESEARCH_IMPORTED,
    };
    use crate::data::ship::{ShipAbility, ShipRecord};
    use crate::optimizer::crew_generator::CrewCandidate;
    use uuid::Uuid;

    static SHARED_SCENARIO_RESEARCH_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn ship_loadouts_feed_the_shared_simulation_and_optimizer_scenario() {
        use crate::data::profile::{assign_ship_tech, ShipTechSlot};

        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let pid = format!("ship-loadout-scenario-{}", Uuid::new_v4());
        let dir = profile_index::profile_data_dir(&pid);
        fs::create_dir_all(&dir).unwrap();
        let _fixture = Fixture(dir.clone());
        fs::write(
            dir.join(SHIPS_IMPORTED),
            r#"{"ships":[
                {"psid":101,"hull_id":754460943,"tier":6,"level":30},
                {"psid":102,"hull_id":754460943,"tier":3,"level":15},
                {"psid":201,"hull_id":987222969,"tier":2,"level":5}
            ]}"#,
        )
        .unwrap();
        fs::write(
            dir.join(FORBIDDEN_TECH_IMPORTED),
            r#"{"forbidden_tech":[
                {"fid":482782456,"tier":4,"level":20},
                {"fid":1024185972,"tier":1,"level":5}
            ]}"#,
        )
        .unwrap();
        let registry = DataRegistry::load().unwrap();
        let scenario = |ship, tier, level| {
            build_shared_scenario_data_from_registry(
                &registry,
                ship,
                "3162073836",
                Some(tier),
                Some(level),
                Some(&pid),
                support_buffs::SupportBuffScenarioRequest::default(),
                DefenderOpponent::Hostile,
                None,
                None,
            )
            .profile
            .bonuses
        };
        let mut profile = PlayerProfile {
            equipped_forbidden_fid: Some(482782456),
            equipped_chaos_fid: Some(1024185972),
            ..Default::default()
        };
        let save = |profile: &PlayerProfile| {
            fs::write(dir.join(PROFILE_JSON), serde_json::to_vec(profile).unwrap()).unwrap();
        };
        save(&profile);
        let dauntless = scenario("uss_dauntless", 6, 30);
        let lower_copy = scenario("uss_dauntless", 3, 15);
        let realta = scenario("realta", 2, 5);
        assert!(!dauntless.contains_key("hull_hp"));
        assert!(!dauntless.contains_key("apex_barrier"));

        let move_to = |profile: &mut PlayerProfile, psid| {
            assign_ship_tech(
                &mut profile.ship_tech_loadouts,
                psid,
                ShipTechSlot::Forbidden,
                Some(482782456),
            );
            assign_ship_tech(
                &mut profile.ship_tech_loadouts,
                psid,
                ShipTechSlot::Chaos,
                Some(1024185972),
            );
            save(profile);
        };
        move_to(&mut profile, 101);
        let equipped = scenario("uss_dauntless", 6, 30);
        assert_eq!(equipped["hull_hp"], 1.0);
        assert!(equipped["apex_barrier"] > 0.0);
        assert_eq!(scenario("uss_dauntless", 3, 15), lower_copy);
        assert_eq!(scenario("realta", 2, 5), realta);

        move_to(&mut profile, 201);
        assert_eq!(scenario("uss_dauntless", 6, 30), dauntless);
        let equipped = scenario("realta", 2, 5);
        assert_eq!(equipped["hull_hp"], 1.0);
        assert!(equipped["apex_barrier"] > 0.0);
    }

    #[test]
    fn hostile_hyperthermic_decay_respects_source_rounds() {
        use crate::combat::{
            simulate_combat_with_defender_faction_and_defender_crew, SimulationConfig, TraceMode,
        };

        let candidate = CrewCandidate {
            captain: String::new(),
            bridge: vec![],
            below_decks: vec![],
        };
        let mut profile = PlayerProfile::default();
        profile.bonuses.insert(
            "hyperthermic_stabilizer_vs_aggregation_hostile".into(),
            0.15,
        );
        let registry = DataRegistry::load().unwrap();
        for (hostile, expected) in [
            ("109780618", [9_200.0, 9_200.0]),  // Academy: 8% for one round
            ("1121103437", [9_000.0, 9_000.0]), // Programmable Matter: 10% for one round
            ("1010471584", [7_500.0, 5_000.0]), // Programmable Matter: 25% each round
            ("1006581066", [5_000.0, 0.0]),     // Programmable Matter: 50% each round
            ("1176324587", [5_000.0, 0.0]),     // Central Entity variant: 50% each round
            ("18551664", [8_400.0, 6_800.0]),   // Psionic Assault: 16% each round
            ("21007889", [10_000.0, 10_000.0]), // Academy variant without Hull Decay
            ("6694946", [6_500.0, 3_000.0]),    // Aggregation: 50% less 15 points each round
        ] {
            let input = scenario_to_combat_input(
                "realta",
                hostile,
                &candidate,
                7,
                &HashMap::new(),
                &profile,
                None,
            );
            let attacker = Combatant {
                hull_health: 10_000.0,
                shield_health: 2_000.0,
                ..Default::default()
            };
            let mut shared = build_shared_scenario_data_from_registry(
                registry.as_ref(),
                "realta",
                hostile,
                Some(1),
                Some(1),
                None,
                support_buffs::SupportBuffScenarioRequest::default(),
                DefenderOpponent::Hostile,
                None,
                None,
            );
            shared.profile = profile.clone();
            let registered = scenario_to_combat_input_from_shared(&shared, &candidate, 7);
            for (entry, input) in [("standalone", input), ("registry", registered)] {
                let mut defender = input.defender;
                defender.weapons.clear();
                defender.attack = 0.0;
                for (rounds, expected_hull) in (1..=2).zip(expected) {
                    for trace_mode in [TraceMode::Off, TraceMode::Events] {
                        let config = SimulationConfig {
                            rounds,
                            seed: 7,
                            trace_mode,
                            ..Default::default()
                        };
                        let result = simulate_combat_with_defender_faction_and_defender_crew(
                            &attacker,
                            &defender,
                            &config,
                            &CrewConfiguration::default(),
                            OpponentFactionTag::Unknown,
                            ShipType::Explorer,
                            ShipType::Survey,
                            true,
                            false,
                            &input.defender_crew,
                        );
                        assert_eq!(
                            result.attacker_hull_remaining, expected_hull,
                            "{hostile}, {entry}, round {rounds}, {trace_mode:?}"
                        );
                        assert_eq!(result.attacker_shield_remaining, attacker.shield_health);
                    }
                }
            }
        }
    }

    #[test]
    fn monaveen_apex_uses_each_pvp_owners_tal_gate() {
        let registry = DataRegistry::load().unwrap();
        let mut shared = build_shared_scenario_data_from_registry(
            registry.as_ref(),
            "realta",
            "",
            None,
            None,
            Some(crate::optimizer::crew_generator::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
            support_buffs::SupportBuffScenarioRequest::default(),
            DefenderOpponent::Player,
            None,
            Some(PvpScenarioParams {
                defender_ship: "realta".into(),
                defender_ship_tier: None,
                defender_ship_level: None,
                defender_profile_id: "demo".into(),
            }),
        );
        let rows: Vec<_> = [
            2199227326, 2280947091, 3378417511, 3663693120, 1721910014, 1763915157, 3558267162,
            487851441, 2328144758, 610243845, 1240186710, 2956393975,
        ]
        .into_iter()
        .map(|bid| import::GlobalBuffEntry {
            bid,
            level: 61,
            expiry_time: None,
        })
        .collect();
        let pool =
            crate::data::native_consumable_buffs::conditional_apex_bonuses_for_imported_buffs(
                &rows, 0,
            );
        let key = "apex_barrier_vs_player_tal_not_on_bridge";
        assert_eq!(pool[key], 1500.0);
        shared.profile = PlayerProfile {
            bonuses: pool.clone(),
            ..Default::default()
        };
        *shared.profile.bonuses.get_mut(key).unwrap() += 300.0;
        let mut defender_profile = PlayerProfile {
            bonuses: pool,
            ..Default::default()
        };
        *defender_profile.bonuses.get_mut(key).unwrap() += 200.0;
        shared.defender_profile = Some(defender_profile);
        shared.native_defense_derived_seats.clear();
        for (attacker_tal, defender_seat) in [
            (false, None),
            (true, None),
            (false, Some(CrewSeat::Captain)),
            (true, Some(CrewSeat::Bridge)),
            (false, Some(CrewSeat::BelowDeck)),
        ] {
            shared.player_defender_officer_seats.clear();
            if let Some(seat) = defender_seat {
                let mut marker = CrewSeatContext::legacy(
                    seat,
                    crate::combat::Ability {
                        name: "Tal identity".into(),
                        class: AbilityClass::BridgeAbility,
                        timing: TimingWindow::CombatBegin,
                        boostable: false,
                        effect: AbilityEffect::ApexBarrierBonus(0.0),
                        condition: None,
                        weapon_scope: Default::default(),
                    },
                    false,
                );
                marker.officer_id = Some(crate::combat::abilities::TAL_OFFICER_LCARS_ID.into());
                shared.player_defender_officer_seats.push(marker);
            }
            let candidate = CrewCandidate {
                captain: if attacker_tal {
                    crate::combat::abilities::TAL_OFFICER_LCARS_ID.into()
                } else {
                    "kirk-1323b6".into()
                },
                bridge: vec![],
                below_decks: vec![],
            };
            let input = scenario_to_combat_input_from_shared(&shared, &candidate, 77);
            assert_eq!(
                attacker_crew_tal_assigned_captain_or_bridge(&input.crew),
                attacker_tal
            );
            assert_eq!(
                input.attacker.apex_barrier,
                if attacker_tal { 0.0 } else { 1800.0 }
            );
            let defender_tal = matches!(defender_seat, Some(CrewSeat::Captain | CrewSeat::Bridge));
            assert_eq!(
                input.defender.apex_barrier,
                if defender_tal { 0.0 } else { 1700.0 },
                "defender must use its own crew's Tal gate"
            );
        }
    }

    #[test]
    fn account_piercing_preserves_manual_pool_and_fixed_opponent_gates() {
        let _guard = SHARED_SCENARIO_RESEARCH_LOCK.lock().unwrap();
        let mut index = load_profile_index();
        let id = format!("account_piercing_{}", Uuid::new_v4().as_simple());
        let entry = create_profile(&mut index, Some(&id), "Account bonus isolation").unwrap();
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let mut index = load_profile_index();
                let _ = delete_profile(&mut index, &self.0);
            }
        }
        let _cleanup = Cleanup(entry.id.clone());
        let saved = r#"{"syndicate_level":45,"bonuses":{"accuracy":0.5,"armor_piercing":0.5,"shield_piercing":0.5}}"#;
        fs::write(profile_path(&entry.id, PROFILE_JSON), saved).unwrap();
        let buffs = serde_json::json!({"buffs":[
            {"bid":1333781883i64,"level":61}, {"bid":1333781883i64,"level":60},
            {"bid":3809461333i64,"level":61}, {"bid":1085339663i64,"level":61},
            {"bid":675636702i64,"level":61}, {"bid":609129565i64,"level":61},
            {"bid":2259348690i64,"level":61},
            {"bid":1404701608i64,"level":61}, {"bid":1404701608i64,"level":61},
            {"bid":2886123067i64,"level":61},
            {"bid":949755120i64,"level":2}, {"bid":995187207i64,"level":61}
        ]});
        fs::write(profile_path(&entry.id, BUFFS_IMPORTED), buffs.to_string()).unwrap();
        let mut hostile = load_hostile_record(Path::new("data/hostiles"), "2918121098").unwrap();
        hostile.upstream_ship_type = 0;
        let mut armada = hostile.clone();
        armada.upstream_ship_type = 1;
        let ship = ShipRecord {
            id: "synthetic".into(),
            ship_class: "explorer".into(),
            accuracy: 100.0,
            armor_piercing: 200.0,
            shield_piercing: 300.0,
            ..Default::default()
        };
        for (opponent, record, extra) in [
            (DefenderOpponent::Hostile, Some(&hostile), 0.2),
            (DefenderOpponent::Hostile, Some(&armada), 0.0),
            (DefenderOpponent::Player, Some(&hostile), 0.0),
            (DefenderOpponent::Hostile, None, 0.0),
        ] {
            let mut profile: PlayerProfile = serde_json::from_str(saved).unwrap();
            merge_native_consumable_bonuses(
                &mut profile,
                &entry.id,
                Some(&ship),
                is_non_armada_npc(opponent, record),
            );
            for key in ["accuracy", "armor_piercing", "shield_piercing"] {
                assert!(
                    (profile.bonuses[key] - (0.5 + 6.4 + extra)).abs() < 1e-10,
                    "{key}"
                );
            }
            let stats = effective_attacker_stats_for_mitigation(
                &ship,
                &profile,
                &HashMap::new(),
                ShipType::Explorer,
            );
            assert!((stats.accuracy - 100.0 * (1.0 + 0.5 + 6.4 + extra)).abs() < 1e-9);
            let weapon = crate::data::ship::WeaponRecord {
                accuracy: Some(400.0),
                armor_piercing: Some(500.0),
                shield_piercing: Some(600.0),
                ..Default::default()
            };
            let stats = effective_attacker_stats_for_ship_weapon_row(
                &ship,
                Some(&weapon),
                &profile,
                &HashMap::new(),
                ShipType::Explorer,
            );
            assert!((stats.armor_piercing - 500.0 * (1.0 + 0.5 + 6.4 + extra)).abs() < 1e-9);
            assert!((stats.shield_piercing - 600.0 * (1.0 + 0.5 + 6.4 + extra)).abs() < 1e-9);
        }
        assert_eq!(
            fs::read_to_string(profile_path(&entry.id, PROFILE_JSON)).unwrap(),
            saved
        );
        fs::write(profile_path(&entry.id, BUFFS_IMPORTED), r#"{"buffs":[]}"#).unwrap();
        let mut profile: PlayerProfile = serde_json::from_str(saved).unwrap();
        merge_native_consumable_bonuses(&mut profile, &entry.id, Some(&ship), true);
        assert_eq!(
            profile.bonuses["accuracy"], 0.5,
            "Syndicate level does not create a second reward total"
        );
    }

    #[test]
    fn crew_health_deferred_effects_resolve_only_with_known_health() {
        let officers = crate::lcars::index_lcars_officers_by_id(
            crate::lcars::build_officer_model_file_default()
                .unwrap()
                .officers,
        );
        let opts = ResolveOptions {
            tier: Some(5),
            ..Default::default()
        };
        let buff = crate::lcars::resolve_crew_to_buff_set(
            "charvanek-0f1b5c",
            &["snw-ortegas-7c79fe".into()],
            &[],
            &officers,
            &opts,
        );
        let mut seats = buff.crew.seats;
        let ortegas_condition = seats
            .iter()
            .find(|s| {
                matches!(
                    s.ability.effect,
                    AbilityEffect::CrewStatScaledDeferred {
                        target: crate::combat::CrewStatScaledTarget::AllDefensesPreAll,
                        ..
                    }
                )
            })
            .unwrap()
            .ability
            .condition
            .clone();
        let unchanged = seats.clone();
        resolve_crew_stat_effects(&mut seats, (None, None, None), None);
        assert_eq!(
            seats, unchanged,
            "unknown crew stats must not substitute a guessed value"
        );
        resolve_crew_stat_effects(&mut seats, (Some(50.0), Some(75.0), Some(100.0)), None);
        assert!(seats.iter().any(|s| {
            s.ability.effect
                == AbilityEffect::PreAllPiercingAdd {
                    armor_piercing: 1600.0,
                    shield_piercing: 0.0,
                    accuracy: 0.0,
                    cumulative: false,
                }
        }));
        let ortegas = seats
            .iter()
            .find(|s| {
                s.ability.effect
                    == AbilityEffect::PreAllDefenseAdd {
                        armor: 1800.0,
                        shield_deflection: 1800.0,
                        dodge: 1800.0,
                        cumulative: false,
                    }
            })
            .unwrap();
        assert_eq!(ortegas.ability.condition, ortegas_condition);
    }

    #[test]
    fn roster_resolve_options_keep_actual_levels_and_clear_only_changed_tiers() {
        let rows = vec![
            crate::data::import::RosterEntry {
                canonical_officer_id: "alpha-id".into(),
                canonical_name: "Alpha".into(),
                source_oid: None,
                rank: None,
                tier: Some(3),
                level: Some(24),
            },
            crate::data::import::RosterEntry {
                canonical_officer_id: "beta-id".into(),
                canonical_name: "Beta".into(),
                source_oid: None,
                rank: None,
                tier: Some(2),
                level: Some(13),
            },
        ];
        let base = resolve_options_from_roster(&rows);
        let lcars = LcarsOfficerData {
            by_id: HashMap::new(),
            name_to_id: HashMap::from([
                ("alpha".into(), "alpha-id".into()),
                ("beta".into(), "beta-id".into()),
            ]),
        };
        let candidate = |captain: &str| CrewCandidate {
            captain: captain.into(),
            bridge: vec!["Beta".into()],
            below_decks: vec![],
        };
        let saved = resolve_options_with_candidate_tiers(&base, &candidate("Alpha"), Some(&lcars))
            .into_owned();
        assert_eq!(saved.level_for("alpha-id"), Some(24));
        assert_eq!(saved.level_for("beta-id"), Some(13));
        let same =
            resolve_options_with_candidate_tiers(&base, &candidate("Alpha (T3)"), Some(&lcars))
                .into_owned();
        assert_eq!(same.level_for("alpha-id"), Some(24));
        let changed =
            resolve_options_with_candidate_tiers(&base, &candidate("Alpha (T4)"), Some(&lcars))
                .into_owned();
        assert_eq!(changed.level_for("alpha-id"), None);
        assert_eq!(changed.level_for("beta-id"), Some(13));
        assert_eq!(changed.tier_for("alpha-id"), Some(4));
    }

    #[test]
    fn candidate_tier_options_preserve_roster_levels_and_apply_override_order() {
        let lcars = LcarsOfficerData {
            by_id: HashMap::new(),
            name_to_id: HashMap::from([
                ("alpha".into(), "alpha-id".into()),
                ("beta".into(), "beta-id".into()),
            ]),
        };
        let candidates = [
            CrewCandidate {
                captain: "Alpha".into(),
                bridge: vec!["Beta".into()],
                below_decks: vec![],
            },
            CrewCandidate {
                captain: "Alpha (T2)".into(),
                bridge: vec!["Alpha (T3)".into(), "Beta (T4)".into()],
                below_decks: vec!["Alpha (T5)".into(), "Unknown (T9)".into()],
            },
            CrewCandidate {
                captain: "Unknown (T9)".into(),
                bridge: vec![],
                below_decks: vec![],
            },
        ];
        for officer_tiers in [
            None,
            Some(HashMap::new()),
            Some(HashMap::from([
                ("alpha-id".into(), 1),
                ("beta-id".into(), 2),
            ])),
        ] {
            for officer_levels in [None, Some(HashMap::from([("alpha-id".into(), 12)]))] {
                let base = ResolveOptions {
                    tier: Some(4),
                    officer_tiers: officer_tiers.clone(),
                    officer_levels,
                };
                for candidate in &candidates {
                    // Last occupied-slot override wins. A different explicit tier
                    // invalidates that officer's imported level, not other levels.
                    let mut expected_tiers = base.officer_tiers.clone().unwrap_or_default();
                    let mut overrides = HashMap::new();
                    for slot in std::iter::once(&candidate.captain)
                        .chain(&candidate.bridge)
                        .chain(&candidate.below_decks)
                    {
                        let (name, tier) = split_name_and_tier(slot);
                        if let (Some(tier), Some(id)) =
                            (tier, lcars.name_to_id.get(&normalize_lookup_key(&name)))
                        {
                            overrides.insert(id.clone(), tier);
                        }
                    }
                    let mut expected_levels = base.officer_levels.clone();
                    for (id, tier) in overrides {
                        if base.tier_for(&id) != Some(tier) {
                            if let Some(levels) = expected_levels.as_mut() {
                                levels.remove(&id);
                            }
                        }
                        expected_tiers.insert(id, tier);
                    }
                    let actual =
                        resolve_options_with_candidate_tiers(&base, candidate, Some(&lcars));
                    assert_eq!(actual.tier, base.tier);
                    assert_eq!(actual.officer_levels, expected_levels);
                    assert_eq!(
                        actual.officer_tiers,
                        (!expected_tiers.is_empty()).then_some(expected_tiers)
                    );
                    if candidate.captain == "Alpha"
                        && !base.officer_tiers.as_ref().is_some_and(HashMap::is_empty)
                    {
                        assert!(matches!(actual, Cow::Borrowed(_)));
                    }

                    let without_lcars =
                        resolve_options_with_candidate_tiers(&base, candidate, None);
                    assert_eq!(without_lcars.tier, base.tier);
                    assert_eq!(without_lcars.officer_tiers, base.officer_tiers);
                    assert_eq!(without_lcars.officer_levels, base.officer_levels);
                }
            }
        }
    }

    #[test]
    fn defender_combatant_inherits_top_level_hostile_crit_damage_and_chance() {
        // Hostile JSON without per-weapon crit fields: top-level `crit_damage` / `crit_chance`
        // should flow into Combatant.crit_multiplier / crit_chance so the engine's counter-fire
        // accessors (`weapon_crit_multiplier(idx)` / `weapon_crit_chance(idx)`) fall back to them.
        let j = r#"{
            "id":"hh","hostile_name":"H","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "crit_chance":0.27,"crit_damage":2.4
        }"#;
        let rec: HostileRecord = serde_json::from_str(j).unwrap();
        let d = defender_combatant_from_hostile_record(
            "hh",
            &rec,
            0.0,
            ShipType::Battleship,
            DefenderStats::default(),
            None,
        );
        assert!((d.crit_chance - 0.27).abs() < 1e-12);
        assert!((d.crit_multiplier - 2.4).abs() < 1e-12);
        // No weapon rows: weapon accessor index 0 falls back to the scalar fields.
        assert!((d.weapon_crit_chance(0) - 0.27).abs() < 1e-12);
        assert!((d.weapon_crit_multiplier(0) - 2.4).abs() < 1e-12);
    }

    #[test]
    fn defender_combatant_per_weapon_crit_overrides_top_level() {
        // When a hostile weapon component carries its own `crit_chance` / `crit_modifier`, the
        // per-weapon accessor must prefer the row over the top-level fallback.
        let j = r#"{
            "id":"hh2","hostile_name":"H2","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "crit_chance":0.10,"crit_damage":1.5,
            "components":[
                {"order":1,"data":{"tag":"Weapon","minimum_damage":10,"maximum_damage":20,
                  "crit_chance":0.5,"crit_modifier":3.0}}
            ]
        }"#;
        let rec: HostileRecord = serde_json::from_str(j).unwrap();
        let d = defender_combatant_from_hostile_record(
            "hh2",
            &rec,
            0.0,
            ShipType::Battleship,
            DefenderStats::default(),
            None,
        );
        assert_eq!(d.weapons.len(), 1);
        assert!((d.weapon_crit_chance(0) - 0.5).abs() < 1e-12);
        assert!((d.weapon_crit_multiplier(0) - 3.0).abs() < 1e-12);
        // Combatant scalars still hold the top-level values (consumed when a row is silent).
        assert!((d.crit_chance - 0.10).abs() < 1e-12);
        assert!((d.crit_multiplier - 1.5).abs() < 1e-12);
    }

    #[test]
    fn defender_combatant_clamps_hostile_crit_chance_to_unit_interval() {
        let j = r#"{
            "id":"hh3","hostile_name":"H3","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "crit_chance":1.5
        }"#;
        let rec: HostileRecord = serde_json::from_str(j).unwrap();
        let d = defender_combatant_from_hostile_record(
            "hh3",
            &rec,
            0.0,
            ShipType::Battleship,
            DefenderStats::default(),
            None,
        );
        assert!((d.crit_chance - 1.0).abs() < 1e-12);
    }

    #[test]
    fn bundled_numeric_hostile_maps_weapon_components_for_scenario() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/hostiles");
        let rec = load_hostile_record(&dir, "2918121098").expect("bundled hostile 2918121098.json");
        let w = rec.weapons_from_components();
        assert!(
            !w.is_empty(),
            "expected data.stfc.space style hostile to yield per-weapon stats from components"
        );
        let d = defender_combatant_from_hostile_record(
            "2918121098",
            &rec,
            0.5,
            ShipType::Explorer,
            DefenderStats::default(),
            None,
        );
        assert!(!d.weapons.is_empty());
        assert_eq!(d.pierce, 0.0);
        assert!(d.weapons.iter().all(|weapon| weapon.pierce == Some(0.0)));
    }

    #[test]
    fn profile_merge_order_is_non_commutative_for_mult_then_add() {
        // This test locks the reason we care about merge order:
        // forbidden/chaos tech supports multiplicative bonuses (`operator: mult`) while buildings/research
        // tend to be additive; therefore the order changes results.
        let mut profile = PlayerProfile::default();
        let catalog = ForbiddenChaosList {
            source: Some("test".into()),
            last_updated: None,
            items: vec![ForbiddenChaosRecord {
                fid: Some(1),
                name: "Test mult".into(),
                tech_type: "forbidden".into(),
                tier: None,
                bonuses: vec![crate::data::forbidden_chaos::BonusEntry {
                    stat: "weapon_damage".into(),
                    value: 0.10,
                    operator: "mult".into(),
                    ..Default::default()
                }],
            }],
        };
        let imported = vec![crate::data::import::ForbiddenTechEntry {
            fid: 1,
            tier: 1,
            level: 1,
            shard_count: 0,
        }];

        // Intended order: FT mult first, then additive layers.
        merge_tech_fids_into_profile_with_level_tier(
            &mut profile,
            &[1],
            &imported,
            &catalog,
            false,
        );
        let after_ft = profile.bonuses.get("weapon_damage").copied().unwrap_or(0.0);
        assert!((after_ft - 0.10).abs() < 1e-9);

        // Simulate building + research additive merges (0.20 + 0.30).
        *profile.bonuses.entry("weapon_damage".into()).or_insert(0.0) += 0.20;
        *profile.bonuses.entry("weapon_damage".into()).or_insert(0.0) += 0.30;
        let intended = profile.bonuses.get("weapon_damage").copied().unwrap_or(0.0);
        assert!((intended - 0.60).abs() < 1e-9);

        // Wrong order: additive first, then FT mult yields an interaction term (b*v).
        let mut wrong = PlayerProfile::default();
        wrong.bonuses.insert("weapon_damage".into(), 0.50);
        merge_tech_fids_into_profile_with_level_tier(&mut wrong, &[1], &imported, &catalog, false);
        let wrong_v = wrong.bonuses.get("weapon_damage").copied().unwrap_or(0.0);
        assert!(
            (wrong_v - intended).abs() > 1e-6,
            "expected non-commutative merge; intended={intended}, wrong={wrong_v}"
        );
    }

    #[test]
    fn direct_hit_research_is_applied_by_registry_scenario_and_pvp_defender() {
        // An isolated on-disk sync payload exercises the same path as the API.
        // It needs no profile-index entry and never edits an existing player.
        struct TestProfile(std::path::PathBuf, std::path::PathBuf);
        impl Drop for TestProfile {
            fn drop(&mut self) {
                let target = self.0.canonicalize().expect("test profile directory");
                assert!(target.starts_with(&self.1));
                assert!(target
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("test-grade-"));
                fs::remove_dir_all(target).expect("remove isolated test profile");
            }
        }
        let pid = format!("test-grade-{}", uuid::Uuid::new_v4());
        let dir = profile_index::profile_data_dir(&pid);
        fs::create_dir_all(&dir).unwrap();
        let _cleanup = TestProfile(dir.clone(), dir.parent().unwrap().canonicalize().unwrap());
        fs::write(
            dir.join(RESEARCH_IMPORTED),
            r#"{"research":[{"rid":2999437,"level":2},
                {"rid":2047743532,"level":2},{"rid":535909811,"level":2},
                {"rid":1233598019,"level":2},{"rid":3288570685,"level":2},
                {"rid":851540444,"level":1}]}"#,
        )
        .unwrap();
        let registry = DataRegistry::load().unwrap();
        let hostile = "2918121098";
        for (ship_id, expected) in [("uss_enterprise", 0.0), ("uss_enterprise_a", 0.24)] {
            let registered = build_shared_scenario_data_from_registry(
                registry.as_ref(),
                ship_id,
                hostile,
                Some(1),
                Some(1),
                Some(&pid),
                support_buffs::SupportBuffScenarioRequest::default(),
                DefenderOpponent::Hostile,
                None,
                None,
            );
            let def_grade = registered.ship_rec.as_ref().unwrap().grade;
            let (def_profile, _, _) =
                load_defender_profile_for_pvp(registry.as_ref(), &pid, ship_id, def_grade, None);
            for profile in [&registered.profile, &def_profile] {
                for stat in ["armor_piercing", "shield_piercing", "accuracy"] {
                    assert!(
                        (profile.bonuses.get(stat).copied().unwrap_or(0.0) - expected).abs() < 1e-9,
                        "{ship_id}: {stat} must apply once at the selected rank"
                    );
                }
                assert!(!profile.bonuses.contains_key("pierce"));
                for runtime_only in [
                    "base_mitigation_stats_bonus",
                    "officer_shield_regen_max_fraction",
                ] {
                    assert!(!profile.bonuses.contains_key(runtime_only));
                }
            }
            let input = scenario_to_combat_input_from_shared(
                &registered,
                &CrewCandidate {
                    captain: String::new(),
                    bridge: vec![],
                    below_decks: vec![],
                },
                7,
            );
            let raw = input.attacker.hostile_mitigation_params.as_ref().unwrap();
            let ship_stats = registered.ship_rec.as_ref().unwrap().to_defender_stats();
            assert_eq!(raw.defender_stats.armor, ship_stats.armor);
            assert_eq!(
                raw.defender_stats.shield_deflection,
                ship_stats.shield_deflection
            );
            assert_eq!(raw.defender_stats.dodge, ship_stats.dodge);
            assert_eq!(
                raw.base_attacker_weapon_stats.len(),
                input.defender.weapons.len()
            );
            let research = &registered.research_derived_seats;
            assert_eq!(
                research.len(),
                4,
                "cargo exclusion must not create a combat seat"
            );
            let defense: Vec<_> = research
                .iter()
                .filter(|seat| {
                    matches!(
                        seat.ability.effect,
                        AbilityEffect::BaseMitigationStatsBonus(v) if v == 0.75
                    )
                })
                .collect();
            assert_eq!(defense.len(), 3);
            for gate in [
                AbilityCondition::DefenderBurning,
                AbilityCondition::MoraleActive,
                AbilityCondition::DefenderHullBreach,
            ] {
                assert!(defense
                    .iter()
                    .any(|seat| seat.ability.condition == Some(gate.clone())));
            }
            assert!(research
                .iter()
                .all(|seat| { seat.ability.timing == crate::combat::TimingWindow::RoundStart }));
            assert!(research.iter().any(|seat| matches!(
                seat.ability.effect,
                AbilityEffect::ShieldRegenMaxFraction(v) if v == 0.015
            )));
            assert_eq!(
                input
                    .crew
                    .seats
                    .iter()
                    .filter(|seat| matches!(
                        seat.ability.effect,
                        AbilityEffect::BaseMitigationStatsBonus(_)
                            | AbilityEffect::ShieldRegenMaxFraction(_)
                    ))
                    .count(),
                4,
                "the registry-to-combat path must preserve each research effect exactly once"
            );
        }
    }

    #[test]
    fn direct_hit_research_selects_rank_and_gates_all_three_stats_by_ship_grade() {
        let catalog =
            load_research_catalog(DEFAULT_RESEARCH_CATALOG_PATH).expect("bundled research catalog");
        for (rank, bonus) in [(0, 0.0), (1, 0.21), (2, 0.24), (10, 0.80), (99, 0.80)] {
            let imported = [import::ResearchEntry {
                rid: 2_999_437,
                level: rank,
            }];
            for grade in [None, Some(3), Some(4), Some(5)] {
                let mut profile = PlayerProfile::default();
                merge_research_bonuses_into_profile(&mut profile, &imported, &catalog, None);
                assert!(
                    profile.bonuses.is_empty(),
                    "grade restrictions must not enter flat merge"
                );
                merge_ship_grade_research_bonuses_into_profile(
                    &mut profile,
                    &imported,
                    &catalog,
                    None,
                    grade,
                );
                let eligible = grade.is_some_and(|g| g >= 4);
                let multiplier = 1.0 + if eligible { bonus } else { 0.0 };
                let ship = ShipRecord {
                    grade,
                    armor_piercing: 100.0,
                    shield_piercing: 250.0,
                    accuracy: 400.0,
                    ..Default::default()
                };
                let stats = effective_attacker_stats_for_mitigation(
                    &ship,
                    &profile,
                    &HashMap::new(),
                    ShipType::Battleship,
                );
                assert!((stats.armor_piercing - 100.0 * multiplier).abs() < 1e-9);
                assert!((stats.shield_piercing - 250.0 * multiplier).abs() < 1e-9);
                assert!((stats.accuracy - 400.0 * multiplier).abs() < 1e-9);
                assert!(
                    !profile.bonuses.contains_key("pierce"),
                    "base stats are not damage-through"
                );
                let seats = research_derived_attack_phase_seats(
                    &imported,
                    &catalog,
                    &SupportBuffResearchGateState::default(),
                    &HashMap::new(),
                );
                assert!(
                    seats.is_empty(),
                    "grade-gated stats must not also become combat seats"
                );
            }
        }
    }

    #[test]
    fn research_piercing_uses_each_weapon_base_and_keeps_existing_bonus_pools() {
        let catalog =
            load_research_catalog(DEFAULT_RESEARCH_CATALOG_PATH).expect("bundled research catalog");
        let imported = [import::ResearchEntry {
            rid: 2_999_437,
            level: 2,
        }];
        let mut profile = PlayerProfile::default();
        profile.bonuses.extend([
            ("armor_piercing".into(), 0.10),
            ("shield_piercing".into(), 0.20),
            ("accuracy".into(), 0.30),
        ]);
        merge_ship_grade_research_bonuses_into_profile(
            &mut profile,
            &imported,
            &catalog,
            None,
            Some(4),
        );
        let ship = ShipRecord {
            grade: Some(4),
            armor_piercing: 100.0,
            shield_piercing: 250.0,
            accuracy: 400.0,
            ..Default::default()
        };
        let row = crate::data::ship::WeaponRecord {
            armor_piercing: Some(700.0),
            shield_piercing: None,
            accuracy: Some(900.0),
            ..Default::default()
        };
        let statics = HashMap::from([("accuracy".into(), 7.0)]);
        let stats = effective_attacker_stats_for_ship_weapon_row(
            &ship,
            Some(&row),
            &profile,
            &statics,
            ShipType::Battleship,
        );
        assert!((stats.armor_piercing - 938.0).abs() < 1e-9); // 700 * (1 + .10 + .24)
        assert!((stats.shield_piercing - 360.0).abs() < 1e-9); // fallback 250 * 1.44
        assert!((stats.accuracy - 1393.0).abs() < 1e-9); // 900 * 1.54 + flat 7
        let aggregate = effective_attacker_stats_for_mitigation(
            &ship,
            &profile,
            &statics,
            ShipType::Battleship,
        );
        assert!((aggregate.armor_piercing - 134.0).abs() < 1e-9);
        assert!((aggregate.shield_piercing - 360.0).abs() < 1e-9);
        assert!((aggregate.accuracy - 623.0).abs() < 1e-9);
    }

    #[test]
    fn research_merged_accuracy_multiplies_ship_base_in_effective_attacker_stats() {
        use crate::data::import::ResearchEntry;
        use crate::data::profile::merge_research_bonuses_into_profile;
        use crate::data::research::{
            ResearchBonusEntry, ResearchCatalog, ResearchLevel, ResearchRecord,
        };

        let catalog = ResearchCatalog {
            source: Some("test".into()),
            last_updated: None,
            items: vec![ResearchRecord {
                level_value_mode: Default::default(),
                rid: 42_001,
                name: None,
                data_version: None,
                source_note: None,
                levels: vec![ResearchLevel {
                    level: 1,
                    bonuses: vec![ResearchBonusEntry {
                        stat: "accuracy".into(),
                        value: 0.05,
                        operator: "add".into(),
                        condition: Default::default(),
                    }],
                }],
            }],
        };
        let imported = vec![ResearchEntry {
            rid: 42_001,
            level: 1,
        }];
        let mut profile = PlayerProfile::default();
        merge_research_bonuses_into_profile(&mut profile, &imported, &catalog, None);

        let ship_rec = ShipRecord {
            id: "t".into(),
            ship_name: "T".into(),
            ship_class: "explorer".into(),
            faction: None,
            armor_piercing: 100.0,
            shield_piercing: 100.0,
            accuracy: 400.0,
            armor: 0.0,
            shield_deflection: 0.0,
            dodge: 0.0,
            attack: 1.0,
            crit_chance: 0.0,
            crit_damage: 1.0,
            hull_health: 1.0,
            shield_health: 0.0,
            shield_mitigation: None,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            weapons: None,
            abilities: None,
            ..Default::default()
        };
        let stats = effective_attacker_stats_for_mitigation(
            &ship_rec,
            &profile,
            &HashMap::new(),
            ShipType::Battleship,
        );
        assert!(
            (stats.accuracy - 420.0).abs() < 1e-6,
            "expected 400 * (1 + 0.05) research accuracy bonus, got {}",
            stats.accuracy
        );
    }

    #[test]
    fn combat_begin_ship_accuracy_percent_scales_the_ship_base_rating() {
        let ship = ShipRecord {
            accuracy: 3_876_216.0,
            abilities: Some(vec![ShipAbility {
                id: "1800726742".into(),
                timing: "combat_begin".into(),
                effect_type: "accuracy".into(),
                value: 0.10,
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
            }]),
            ..Default::default()
        };
        let stats = effective_attacker_stats_for_mitigation(
            &ship,
            &PlayerProfile::default(),
            &HashMap::new(),
            ShipType::Battleship,
        );
        assert!(
            (stats.accuracy - 4_263_837.6).abs() < 1e-6,
            "10% hull accuracy ability should scale the 3,876,216 base rating; got {}",
            stats.accuracy
        );
    }

    #[test]
    fn ship_ability_catalog_overrides_apply_when_normalized_to_ships_extended() {
        // This asserts end-to-end wiring:
        // ship_ability_catalog_overrides.json → ship_ability_catalog.json → normalize_data_stfc_space →
        // ships_extended/<id>.json → scenario extend_crew_with_ship_abilities → ship ability seat with faction gate.
        //
        // Franklin-A has upstream ability id `2016654425` which is overridden to:
        // - combat_begin + attack_multiplier
        // - condition_opponent_faction: swarm
        //
        // Pick a known Swarm hostile from bundled `data/hostiles/`.
        let swarm_hostile_id = "23104545";

        let registry = DataRegistry::load().expect("DataRegistry::load");
        let shared = build_shared_scenario_data_from_registry(
            registry.as_ref(),
            "uss_franklin_a",
            swarm_hostile_id,
            Some(1),
            Some(1),
            None,
            support_buffs::SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );

        let ship = shared.ship_rec.as_ref().expect("ship record");
        let hostile = shared.hostile_rec.as_ref().expect("hostile record");
        assert_eq!(hostile.opponent_faction_tag(), OpponentFactionTag::Swarm);

        let mut seats = Vec::new();
        extend_crew_with_ship_abilities(&mut seats, Some(ship));
        let has_swarm_gated_attack_mult = seats.iter().any(|s| {
            s.seat == CrewSeat::Ship
                && matches!(s.ability.effect, AbilityEffect::AttackMultiplier(_))
                && matches!(
                    s.ability.condition,
                    Some(AbilityCondition::DefenderFactionIs(
                        OpponentFactionTag::Swarm
                    ))
                )
        });
        assert!(
            has_swarm_gated_attack_mult,
            "expected Swarm-gated ship ability AttackMultiplier seat from ships_extended catalog import"
        );
    }

    #[test]
    fn effective_accuracy_stacks_profile_officer_buffs_hull_combat_begin_and_mult() {
        let mut profile = PlayerProfile::default();
        profile.bonuses.insert("accuracy".to_string(), 0.25);

        let ship_rec = ShipRecord {
            id: "s".into(),
            ship_name: "S".into(),
            ship_class: "battleship".into(),
            faction: None,
            armor_piercing: 100.0,
            shield_piercing: 100.0,
            accuracy: 100.0,
            armor: 0.0,
            shield_deflection: 0.0,
            dodge: 0.0,
            attack: 50.0,
            crit_chance: 0.0,
            crit_damage: 1.0,
            hull_health: 1000.0,
            shield_health: 0.0,
            shield_mitigation: None,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            weapons: None,
            abilities: Some(vec![ShipAbility {
                id: "cb".into(),
                timing: "combat_begin".into(),
                effect_type: "accuracy".into(),
                value: 0.20,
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
            }]),
            ..Default::default()
        };
        let mut static_buffs = HashMap::new();
        static_buffs.insert("accuracy".to_string(), 10.0);
        static_buffs.insert("accuracy_cb_mult".to_string(), 1.2);

        let stats = effective_attacker_stats_for_mitigation(
            &ship_rec,
            &profile,
            &static_buffs,
            ShipType::Battleship,
        );
        // Native hull accuracy is a fraction: 100 * 1.25 * 1.20 = 150;
        // +10 flat officer static = 160; combat-begin multiplier 1.2 = 192.
        assert!(
            (stats.accuracy - 192.0).abs() < 1e-6,
            "got {}",
            stats.accuracy
        );

        let ship_rec_vs_interceptor_only = ShipRecord {
            abilities: Some(vec![ShipAbility {
                id: "cb2".into(),
                timing: "combat_begin".into(),
                effect_type: "accuracy".into(),
                value: 99.0,
                duration_rounds: None,
                condition_morale: false,
                condition_defender_burning: false,
                condition_defender_hull_breach: false,
                condition_opponent_faction: None,
                condition_opponent_ship_class: Some("interceptor".into()),
                condition_opponent_ship_class_not: None,
                condition_defender_is_npc_hostile: false,
                condition_defender_is_player_ship: false,
                condition_opponent_hostile_tags: None,
                condition_game_context: None,
                round_cap: None,
                level_scaled_values: None,
            }]),
            ..ship_rec.clone()
        };
        let stats_mismatch = effective_attacker_stats_for_mitigation(
            &ship_rec_vs_interceptor_only,
            &profile,
            &static_buffs,
            ShipType::Battleship,
        );
        let stats_match = effective_attacker_stats_for_mitigation(
            &ship_rec_vs_interceptor_only,
            &profile,
            &static_buffs,
            ShipType::Interceptor,
        );
        assert!(
            (stats_match.accuracy - stats_mismatch.accuracy - 125.0 * 99.0 * 1.2).abs() < 1e-6,
            "hull accuracy with interceptor gate should apply only vs interceptors"
        );

        let ship_rec_round_capped = ShipRecord {
            abilities: Some(vec![ShipAbility {
                id: "cb3".into(),
                timing: "combat_begin".into(),
                effect_type: "accuracy".into(),
                value: 77.0,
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
                round_cap: Some(3),
                level_scaled_values: None,
            }]),
            ..ship_rec.clone()
        };
        let stats_capped = effective_attacker_stats_for_mitigation(
            &ship_rec_round_capped,
            &profile,
            &static_buffs,
            ShipType::Battleship,
        );
        assert!(
            (stats_capped.accuracy - 135.0 * 1.2).abs() < 1e-6,
            "round-capped combat_begin hull accuracy must not fold into static mitigation accuracy"
        );
    }

    #[test]
    fn officer_accuracy_buff_lowers_mitigation_without_a_second_pierce_bonus() {
        // Moderate defender stats so mitigation is not stuck at the hostile ceiling (high-tier
        // bundled hostiles often clamp, hiding the dodge/accuracy leg).
        let hostile_rec: HostileRecord = serde_json::from_value(serde_json::json!({
            "id": "test_hostile",
            "hostile_name": "Test Hostile",
            "level": 10,
            "ship_class": "battleship",
            "armor": 220.0,
            "shield_deflection": 210.0,
            "dodge": 190.0,
            "hull_health": 5000.0,
            "shield_health": 2000.0
        }))
        .expect("minimal hostile JSON");
        let ship_rec = ShipRecord {
            id: "test_ship".into(),
            ship_name: "Test".into(),
            ship_class: "explorer".into(),
            faction: None,
            armor_piercing: 150.0,
            shield_piercing: 150.0,
            accuracy: 120.0,
            armor: 0.0,
            shield_deflection: 0.0,
            dodge: 0.0,
            attack: 100.0,
            crit_chance: 0.1,
            crit_damage: 1.5,
            hull_health: 5000.0,
            shield_health: 1000.0,
            shield_mitigation: None,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            weapons: None,
            abilities: None,
            ..Default::default()
        };
        let profile = PlayerProfile::default();
        let (m0, p0) = mitigation_and_pierce_for_player_vs_hostile(
            &ship_rec,
            &hostile_rec,
            &profile,
            &HashMap::new(),
        );
        let mut buffs = HashMap::new();
        buffs.insert("accuracy".to_string(), 80.0);
        let (m1, p1) =
            mitigation_and_pierce_for_player_vs_hostile(&ship_rec, &hostile_rec, &profile, &buffs);
        assert!(
            m1 < m0,
            "accuracy must still lower mitigation; m0={m0} m1={m1}"
        );
        assert_eq!((p0, p1), (0.0, 0.0));
    }

    #[test]
    fn ship_abilities_merged_when_shared_scenario_fallback_no_cached_defender() {
        let ship_rec = ShipRecord {
            id: "test_ship".into(),
            ship_name: "Test".into(),
            ship_class: "battleship".into(),
            faction: None,
            armor_piercing: 100.0,
            shield_piercing: 100.0,
            accuracy: 100.0,
            armor: 0.0,
            shield_deflection: 0.0,
            dodge: 0.0,
            attack: 50.0,
            crit_chance: 0.0,
            crit_damage: 1.0,
            hull_health: 1000.0,
            shield_health: 0.0,
            shield_mitigation: None,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            weapons: None,
            abilities: Some(vec![ShipAbility {
                id: "1".into(),
                timing: "round_start".into(),
                effect_type: "pierce_bonus".into(),
                value: 0.05,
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
            }]),
            ..Default::default()
        };

        let shared = SharedScenarioData {
            ship: "test_ship".into(),
            hostile: "unknown_hostile_xyz".into(),
            officer_index: Arc::default(),
            profile: PlayerProfile::default(),
            lcars_data: None,
            resolve_options: ResolveOptions {
                tier: None,
                officer_tiers: None,
                officer_levels: None,
            },
            ship_rec: Some(ship_rec),
            hostile_rec: None,
            cached_defender: None,
            cached_rounds: None,
            cached_defender_hull: None,
            cached_pierce: None,
            cached_defender_mitigation: None,
            using_placeholder_combatants: true,
            resolved_support_buffs: vec![],
            applied_support_buffs: vec![],
            support_static_buffs: HashMap::new(),
            support_defender_static_buffs: HashMap::new(),
            support_attacker_debuff_static_buffs: HashMap::new(),
            unknown_support_buff_ids: vec![],
            resolved_defender_support_buffs: vec![],
            resolved_defender_alliance_debuffs: vec![],
            unknown_defender_support_buff_ids: vec![],
            unknown_defender_alliance_debuffs_ids: vec![],
            applied_defender_support_buffs: vec![],
            applied_defender_alliance_debuffs: vec![],
            research_derived_seats: vec![],
            native_defense_derived_seats: vec![],
            native_defense_rounding: false,
            forbidden_tech_derived_seats: vec![],
            borg_alcove_hull_hp_bonus: None,
            class_gated_torpedo_family_hull_hp_bonus: None,
            class_gated_torpedo_family_hostile_shield_mitigation_sum: None,
            defender_opponent: DefenderOpponent::Hostile,
            attacker_owner_faction: OpponentFactionTag::Unknown,
            dual_gate_research_hull_hp: 0.0,
            dual_gate_research_shield_hp: 0.0,
            engagement_enemy_types: EnemyTypes::default(),
            combat_context: crate::data::officer_eligibility::resolve_combat_context(
                None, false, false, None, None,
            ),
            defender_level: None,
            incoming_shield_mitigation_bonus: 0.0,
            incoming_shield_mitigation_bonus_rounds: 0,
            player_defender_officer_seats: vec![],
            player_defender_static_buffs: HashMap::new(),
            defender_officer_stat_totals: crate::combat::CrewOfficerStatTotals::default(),
            defender_bridge_officer_stat_totals: crate::combat::CrewOfficerStatTotals::default(),
            defender_officer_stat_rows: Vec::new(),
            defender_pending_officer_stat_contributions: Vec::new(),
            pvp: None,
            defender_ship_rec: None,
            defender_profile: None,
            defender_incoming_shield_mitigation_bonus: 0.0,
            defender_incoming_shield_mitigation_bonus_rounds: 0,
            cargo_hold: None,
            splicer_bonuses: Default::default(),
            revenant_loot_bonuses: Default::default(),
            armada_pillager_bonus: 0.0,
            black_flag_bonus: 0.0,
            resource_names: std::sync::Arc::new(HashMap::new()),
            single_fight_objective: Default::default(),
        };

        let candidate = CrewCandidate {
            captain: "Kirk".to_string(),
            bridge: vec!["Spock".to_string(), "Uhura".to_string()],
            below_decks: vec![
                "Scotty".to_string(),
                "McCoy".to_string(),
                "Rand".to_string(),
            ],
        };

        let input = scenario_to_combat_input_from_shared(&shared, &candidate, 1);
        let ship_seats: Vec<_> = input
            .crew
            .seats
            .iter()
            .filter(|s| s.seat == CrewSeat::Ship)
            .collect();
        assert_eq!(ship_seats.len(), 1);
        assert_eq!(ship_seats[0].ability.class, AbilityClass::ShipAbility);
    }

    #[test]
    fn computed_mitigation_changes_with_defense_and_piercing_inputs() {
        let ship_hash = hash_identifier("USS Enterprise");
        let hostile_hash = hash_identifier("Hostile D4");
        let ship_type = synthetic_ship_type(hostile_hash);

        let base_defender = synthetic_defender_stats(hostile_hash);
        let base_attacker = synthetic_attacker_stats(ship_hash);
        let base = mitigation(base_defender, base_attacker, ship_type);

        let stronger_defender = mitigation(
            DefenderStats {
                armor: base_defender.armor * 1.4,
                shield_deflection: base_defender.shield_deflection * 1.4,
                dodge: base_defender.dodge * 1.4,
            },
            base_attacker,
            ship_type,
        );
        let stronger_attacker = mitigation(
            base_defender,
            AttackerStats {
                armor_piercing: base_attacker.armor_piercing * 1.4,
                shield_piercing: base_attacker.shield_piercing * 1.4,
                accuracy: base_attacker.accuracy * 1.4,
            },
            ship_type,
        );

        assert_ne!(base, stronger_defender);
        assert_ne!(base, stronger_attacker);
    }

    #[test]
    fn computed_mitigation_is_bounded_between_zero_and_one() {
        let samples = [
            ("Mayflower", "Borg Cube"),
            ("Saladin", "Klingon Patrol"),
            ("Kelvin", "Romulan Interceptor"),
            ("Defiant", "Dominion Cruiser"),
        ];

        for (ship, hostile) in samples {
            let value = computed_defender_mitigation(ship, hostile);
            assert!(
                (0.0..=1.0).contains(&value),
                "mitigation={value} for {ship} vs {hostile}"
            );
        }
    }

    #[test]
    fn computed_mitigation_is_deterministic_for_same_inputs() {
        let first = computed_defender_mitigation("Franklin", "Hostile Miner");
        let second = computed_defender_mitigation("Franklin", "Hostile Miner");
        assert_eq!(first, second);

        let candidate = CrewCandidate {
            captain: "Kirk".to_string(),
            bridge: vec!["Spock".to_string(), "Spock".to_string()],
            below_decks: vec![
                "Scotty".to_string(),
                "Scotty".to_string(),
                "Scotty".to_string(),
            ],
        };
        let officers = HashMap::new();
        let profile = PlayerProfile::default();

        let one = scenario_to_combat_input(
            "Franklin",
            "Hostile Miner",
            &candidate,
            7,
            &officers,
            &profile,
            None,
        );
        let two = scenario_to_combat_input(
            "Franklin",
            "Hostile Miner",
            &candidate,
            7,
            &officers,
            &profile,
            None,
        );
        assert_eq!(one.defender.mitigation, two.defender.mitigation);
    }

    #[test]
    fn infer_ops_level_uses_ops_center_building() {
        let imported_buildings = vec![
            BuildingEntry { bid: 1, level: 20 },
            BuildingEntry { bid: 99, level: 35 },
        ];
        let bid_to_id = HashMap::from([
            (1_i64, "ship_hangar".to_string()),
            (99_i64, "ops_center".to_string()),
        ]);

        assert_eq!(infer_ops_level(&imported_buildings, &bid_to_id), Some(35));
    }

    #[test]
    fn owned_mess_hall_uses_operations_requirement_and_full_rank_curve() {
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_file(self.0.join(BUILDINGS_IMPORTED));
                let _ = fs::remove_dir(&self.0);
            }
        }

        let id = format!("mess_hall_{}", Uuid::new_v4().as_simple());
        let dir = profile_index::profile_data_dir(&id);
        fs::create_dir(&dir).unwrap();
        let _cleanup = Cleanup(dir.clone());
        let registry = DataRegistry::load().unwrap();

        let cases = [(14, 1), (15, 1), (80, 80), (80, 81), (80, 99)];
        let actual = cases.map(|(ops, level)| {
            let buildings = serde_json::json!({"buildings": [
                {"bid": 0, "level": ops}, {"bid": 72, "level": level}
            ]});
            fs::write(dir.join(BUILDINGS_IMPORTED), buildings.to_string()).unwrap();
            let shared = build_shared_scenario_data_from_registry(
                registry.as_ref(),
                "phindra",
                "2918121098",
                None,
                None,
                Some(&id),
                support_buffs::SupportBuffScenarioRequest::default(),
                DefenderOpponent::Hostile,
                None,
                None,
            );
            assert!(!shared.using_placeholder_combatants);
            let bonus = |key| shared.profile.bonuses.get(key).copied().unwrap_or(0.0);
            // Operations also contributes to the weapon damage pool.
            (
                bonus("weapon_damage"),
                bonus("officer_attack"),
                bonus("officer_defense"),
                bonus("officer_health"),
            )
        });

        for (result, (weapon, officer)) in actual.into_iter().zip([
            (0.14, 0.0),
            (0.17, 0.02),
            (18.95, 6.55),
            (19.17, 6.79),
            (23.0, 11.0),
        ]) {
            assert!((result.0 - weapon).abs() < 1e-9, "{actual:?}");
            assert_eq!((result.1, result.2, result.3), (officer, officer, officer));
        }
    }

    #[test]
    fn standalone_and_registry_share_ranked_building_combat_bonuses() {
        let id = format!("scenario_buildings_{}", Uuid::new_v4().as_simple());
        let dir = profile_index::profile_data_dir(&id);
        fs::create_dir_all(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_file(self.0.join(PROFILE_JSON));
                let _ = fs::remove_file(self.0.join(BUILDINGS_IMPORTED));
                let _ = fs::remove_dir(&self.0);
            }
        }
        let _cleanup = Cleanup(dir);
        fs::write(
            profile_path(&id, PROFILE_JSON),
            r#"{"bonuses":{"weapon_damage":0.25}}"#,
        )
        .unwrap();
        fs::write(
            profile_path(&id, BUILDINGS_IMPORTED),
            r#"{"buildings":[{"bid":0,"level":40},{"bid":24,"level":2},{"bid":27,"level":2},
                {"bid":28,"level":2},{"bid":29,"level":2},{"bid":33,"level":2}]}"#,
        )
        .unwrap();

        let registry = DataRegistry::load().unwrap();
        let hostile = "2918121098";
        let candidate = CrewCandidate {
            captain: String::new(),
            bridge: vec![],
            below_decks: vec![],
        };
        for (ship, shield_bonus, expected_osr_attack) in
            [("realta", 0.16, 1.0), ("phindra", 0.10, 0.0)]
        {
            let standalone = build_shared_scenario_data_standalone_for_profile(
                ship,
                hostile,
                &id,
                support_buffs::SupportBuffScenarioRequest::default(),
                DefenderOpponent::Hostile,
                None,
                ScenarioEngagementOverride::default(),
            );
            let registered = build_shared_scenario_data_from_registry(
                registry.as_ref(),
                ship,
                hostile,
                None,
                None,
                Some(&id),
                support_buffs::SupportBuffScenarioRequest::default(),
                DefenderOpponent::Hostile,
                None,
                None,
            );
            let (defender_profile, _, _) = load_defender_profile_for_pvp(
                registry.as_ref(),
                &id,
                ship,
                registered.ship_rec.as_ref().and_then(|s| s.grade),
                None,
            );
            for (stat, expected) in [
                ("weapon_damage", 0.67),
                ("hull_hp", 0.10),
                ("shield_hp", shield_bonus),
                ("armor", 0.10),
                ("shield_deflection", 0.12),
                ("dodge", 0.10),
                ("officer_attack", 0.02),
                ("officer_defense", 0.02),
                ("officer_health", 0.02),
            ] {
                let actual = standalone.profile.bonuses.get(stat).copied().unwrap_or(0.0);
                assert!(
                    (actual - expected).abs() < 1e-12,
                    "{ship} {stat}: {actual} vs {expected}"
                );
                assert_eq!(
                    registered.profile.bonuses.get(stat),
                    Some(&actual),
                    "{ship} {stat}"
                );
                assert_eq!(
                    defender_profile.bonuses.get(stat),
                    Some(&actual),
                    "PvP defender {ship} {stat}"
                );
            }

            let input = scenario_to_combat_input_from_shared(&standalone, &candidate, 41);
            let registered_input =
                scenario_to_combat_input_from_shared(&registered, &candidate, 41);
            let expected_wd_pool = 0.67 + expected_osr_attack;
            assert!(
                (input.profile_weapon_damage_fraction - expected_wd_pool).abs() < 1e-12,
                "{ship}: expected {expected_wd_pool}, got {}",
                input.profile_weapon_damage_fraction
            );
            assert!(
                (registered_input.profile_weapon_damage_fraction - expected_wd_pool).abs() < 1e-12
            );
            assert_eq!(
                input.attacker.hull_health,
                registered_input.attacker.hull_health
            );
            assert_eq!(
                input.attacker.shield_health,
                registered_input.attacker.shield_health
            );
        }
    }

    #[test]
    fn native_building_ranks_apply_without_owned_building_sync() {
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_file(self.0.join(PROFILE_JSON));
                let _ = fs::remove_file(self.0.join(BUFFS_IMPORTED));
                let _ = fs::remove_dir(&self.0);
            }
        }
        let id = format!("native_buildings_{}", Uuid::new_v4().as_simple());
        let dir = profile_index::profile_data_dir(&id);
        fs::create_dir(&dir).unwrap();
        let _cleanup = Cleanup(dir.clone());
        fs::write(dir.join(PROFILE_JSON), r#"{"bonuses":{"hull_hp":0.5}}"#).unwrap();
        fs::write(
            dir.join(BUFFS_IMPORTED),
            r#"{"buffs":[{"bid":1400315411,"level":2},{"bid":1761515720,"level":2},{"bid":2334827430,"level":2}]}"#,
        )
        .unwrap();

        let registry = DataRegistry::load().unwrap();
        let shared = build_shared_scenario_data_from_registry(
            registry.as_ref(),
            "phindra",
            "2918121098",
            None,
            None,
            Some(&id),
            support_buffs::SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        assert_eq!(shared.profile.bonuses.get("dodge"), Some(&0.02));
        assert_eq!(shared.profile.bonuses.get("shield_hp"), Some(&0.06));
        assert_eq!(shared.profile.bonuses.get("hull_hp"), Some(&0.56));
        assert!(!shared.using_placeholder_combatants);
        let standalone = build_shared_scenario_data_standalone_for_profile(
            "phindra",
            "2918121098",
            &id,
            support_buffs::SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            ScenarioEngagementOverride::default(),
        );
        assert_eq!(standalone.profile.bonuses, shared.profile.bonuses);
        let crew = CrewCandidate {
            captain: String::new(),
            bridge: vec![],
            below_decks: vec![],
        };
        let attacker = scenario_to_combat_input_from_shared(&shared, &crew, 1).attacker;
        let ship = shared.ship_rec.as_ref().unwrap();
        assert!((attacker.hull_health - ship.hull_health * 1.56).abs() < 1e-8);
        assert!((attacker.shield_health - ship.shield_health * 1.06).abs() < 1e-8);

        let (defender, _, _) =
            load_defender_profile_for_pvp(registry.as_ref(), &id, "realta", None, None);
        assert_eq!(defender.bonuses.get("dodge"), Some(&0.02));
        assert_eq!(defender.bonuses.get("hull_hp"), Some(&0.56));
        assert!(!defender.bonuses.contains_key("shield_hp"));

        let summary = crate::data::building_summary::building_combat_summary_for_profile_with_ship(
            &id,
            Some("phindra"),
        );
        assert_eq!(summary.synced_building_count, 0);
        assert_eq!(summary.setup_bonus_source, "native_active_buffs");
        assert_eq!(
            summary.combat_bonuses_from_buildings.get("shield_hp"),
            Some(&0.06)
        );
        assert_eq!(
            summary.combat_bonuses_from_buildings.get("hull_hp"),
            Some(&0.06)
        );
    }

    #[test]
    fn build_shared_scenario_data_merges_research_import_into_profile() {
        let _guard = SHARED_SCENARIO_RESEARCH_LOCK.lock().unwrap();

        let mut index = load_profile_index();
        let id = format!("scenario_research_{}", Uuid::new_v4().as_simple());
        let entry = create_profile(&mut index, Some(&id), "Scenario research integration")
            .expect("create profile");

        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let mut index = load_profile_index();
                let _ = delete_profile(&mut index, &self.0);
            }
        }
        let _cleanup = Cleanup(entry.id.clone());

        fs::write(profile_path(&entry.id, PROFILE_JSON), "{}").expect("profile.json");
        fs::write(
            profile_path(&entry.id, RESEARCH_IMPORTED),
            r#"{"research":[{"rid":4055439002,"level":2}]}"#,
        )
        .expect("research.imported.json");

        let registry = DataRegistry::load().expect("DataRegistry::load");
        let shared = build_shared_scenario_data_from_registry(
            registry.as_ref(),
            "saladin",
            "2918121098",
            None,
            None,
            Some(&entry.id),
            support_buffs::SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );

        // Client-verified Hull Health snapshots: 30 at L1, 50 at L2.
        // The owned rank contributes 50 flat HP, without summing earlier ranks.
        let hull_flat = shared
            .profile
            .bonuses
            .get("hull_hp_flat")
            .copied()
            .expect("flat hull health from research merge");
        assert!(
            (hull_flat - 50.0).abs() < 1e-9,
            "expected hull_hp_flat = 50 at rank 2, got {hull_flat} (bonuses={:?})",
            shared.profile.bonuses
        );
    }

    #[test]
    fn player_crit_reduction_profile_bonus_emits_pvp_only_seat() {
        let mut seats = Vec::new();
        let mut profile = PlayerProfile::default();
        profile
            .bonuses
            .insert("player_crit_damage_reduction".to_string(), 0.18);

        extend_crew_with_player_crit_damage_reduction_profile_bonus(
            &mut seats,
            &profile,
            DefenderOpponent::Hostile,
        );
        assert!(
            seats.is_empty(),
            "hostile fights must not receive pvp-only crit reduction seat"
        );

        extend_crew_with_player_crit_damage_reduction_profile_bonus(
            &mut seats,
            &profile,
            DefenderOpponent::Player,
        );
        assert_eq!(seats.len(), 1);
        match seats[0].ability.effect {
            AbilityEffect::HostileCritDamageReduction {
                reduction,
                duration_rounds,
                additive_percentage_points: false,
                stacks: false,
            } => {
                assert!((reduction - 0.18).abs() < 1e-12);
                assert_eq!(duration_rounds, crate::combat::types::MAX_COMBAT_ROUNDS);
            }
            _ => panic!("unexpected effect emitted for player_crit_damage_reduction"),
        }
    }

    #[test]
    fn academy_crit_mitigation_and_hostile_apex_shred_scenario_wiring() {
        let mut profile = PlayerProfile::default();
        profile
            .bonuses
            .insert("academy_crit_mitigation_rating".to_string(), 150_000.0);

        let mut pvp_seats = Vec::new();
        extend_crew_with_academy_crit_mitigation_profile_bonus(
            &mut pvp_seats,
            &profile,
            DefenderOpponent::Player,
        );
        assert!(pvp_seats.is_empty());

        let mut pve_seats = Vec::new();
        extend_crew_with_academy_crit_mitigation_profile_bonus(
            &mut pve_seats,
            &profile,
            DefenderOpponent::Hostile,
        );
        assert_eq!(pve_seats.len(), 1);
        assert!(matches!(
            pve_seats[0].ability.effect,
            AbilityEffect::CritMitigationRating(r) if (r - 150_000.0).abs() < 1e-12
        ));
        assert_eq!(
            pve_seats[0].ability.condition,
            Some(crate::combat::AbilityCondition::And(vec![
                crate::combat::AbilityCondition::DefenderIsNpcHostile,
                crate::combat::AbilityCondition::DefenderHostileTagsAllPresent {
                    required_mask: crate::combat::hostile_tags::HOSTILE_TAG_MASK_ACADEMY,
                },
            ]))
        );

        let base_def = Combatant {
            id: "drone".into(),
            attack: 100.0,
            mitigation: 0.0,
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
            weapons: vec![],
            end_of_round_damage: 0.0,
            hull_health: 100.0,
            shield_health: 0.0,
            shield_mitigation: 0.8,
            apex_barrier: 0.0,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            isolytic_defense: 0.0,
            hostile_mitigation_params: None,
        };
        let def_crew = CrewConfiguration {
            seats: vec![CrewSeatContext {
                seat: CrewSeat::Ship,
                ability: Ability {
                    weapon_scope: Default::default(),
                    name: "apex_offense".into(),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: AbilityEffect::ApexShredBonus(0.5),
                    condition: None,
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            }],
        };
        let enriched = apply_hostile_ability_combatant_bonuses(base_def, &def_crew);
        assert!((enriched.apex_shred - 0.5).abs() < 1e-12);
    }

    #[test]
    fn player_apex_barrier_profile_bonus_respects_tal_gate() {
        let mut profile = PlayerProfile::default();
        profile
            .bonuses
            .insert("apex_barrier_vs_player_tal_not_on_bridge".to_string(), 0.22);
        let mut attacker = Combatant {
            id: "s".into(),
            attack: 1.0,
            mitigation: 0.0,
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
            weapons: vec![],
            end_of_round_damage: 0.0,
            hull_health: 1.0,
            shield_health: 1.0,
            shield_mitigation: 0.8,
            apex_barrier: 0.0,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            isolytic_defense: 0.0,
            hostile_mitigation_params: None,
        };

        apply_profile_player_apex_barrier_tal_gate(
            &mut attacker,
            &profile,
            DefenderOpponent::Hostile,
            false,
        );
        assert_eq!(attacker.apex_barrier, 0.0);

        apply_profile_player_apex_barrier_tal_gate(
            &mut attacker,
            &profile,
            DefenderOpponent::Player,
            true,
        );
        assert_eq!(attacker.apex_barrier, 0.0);

        apply_profile_player_apex_barrier_tal_gate(
            &mut attacker,
            &profile,
            DefenderOpponent::Player,
            false,
        );
        assert!((attacker.apex_barrier - 0.22).abs() < 1e-12);
    }

    #[test]
    fn npc_hostile_apex_barrier_profile_bonus_respects_tal_and_armada_gates() {
        let mut profile = PlayerProfile::default();
        profile.bonuses.insert(
            "apex_barrier_vs_npc_hostile_tal_not_on_bridge".to_string(),
            500.0,
        );
        let mut attacker = Combatant {
            id: "s".into(),
            attack: 1.0,
            mitigation: 0.0,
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
            weapons: vec![],
            end_of_round_damage: 0.0,
            hull_health: 1.0,
            shield_health: 1.0,
            shield_mitigation: 0.8,
            apex_barrier: 0.0,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            isolytic_defense: 0.0,
            hostile_mitigation_params: None,
        };

        apply_profile_npc_hostile_apex_barrier_tal_gate(
            &mut attacker,
            &profile,
            DefenderOpponent::Player,
            ShipType::Battleship,
            false,
        );
        assert_eq!(attacker.apex_barrier, 0.0);

        apply_profile_npc_hostile_apex_barrier_tal_gate(
            &mut attacker,
            &profile,
            DefenderOpponent::Hostile,
            ShipType::Armada,
            false,
        );
        assert_eq!(attacker.apex_barrier, 0.0);

        apply_profile_npc_hostile_apex_barrier_tal_gate(
            &mut attacker,
            &profile,
            DefenderOpponent::Hostile,
            ShipType::Battleship,
            true,
        );
        assert_eq!(attacker.apex_barrier, 0.0);

        apply_profile_npc_hostile_apex_barrier_tal_gate(
            &mut attacker,
            &profile,
            DefenderOpponent::Hostile,
            ShipType::Battleship,
            false,
        );
        assert!((attacker.apex_barrier - 500.0).abs() < 1e-12);
    }

    #[test]
    fn profile_weapon_damage_fraction_includes_outpost_bonus_when_flagged() {
        let mut profile = PlayerProfile::default();
        profile.bonuses.insert("weapon_damage".to_string(), 0.1);
        profile
            .bonuses
            .insert("weapon_damage_vs_outpost".to_string(), 0.25);
        assert!(
            (profile_weapon_damage_fraction_for_combat(&profile, None, 0.0, 0.0, false, false)
                - 0.1)
                .abs()
                < 1e-12
        );
        assert!(
            (profile_weapon_damage_fraction_for_combat(&profile, None, 0.0, 0.0, true, false)
                - 0.35)
                .abs()
                < 1e-12
        );
    }

    #[test]
    fn profile_weapon_damage_fraction_includes_armada_hostile_bonus_when_flagged() {
        let mut profile = PlayerProfile::default();
        profile.bonuses.insert("weapon_damage".to_string(), 0.1);
        profile
            .bonuses
            .insert("weapon_damage_vs_armada_hostile".to_string(), 0.02);
        assert!(
            (profile_weapon_damage_fraction_for_combat(&profile, None, 0.0, 0.0, false, false)
                - 0.1)
                .abs()
                < 1e-12
        );
        assert!(
            (profile_weapon_damage_fraction_for_combat(&profile, None, 0.0, 0.0, false, true)
                - 0.12)
                .abs()
                < 1e-12
        );
    }

    #[test]
    fn profile_weapon_damage_fraction_includes_owner_faction_officer_attack_and_static_pool() {
        let mut profile = PlayerProfile::default();
        profile.bonuses.insert("weapon_damage".to_string(), 10.0);
        profile
            .research_owner_faction_bonuses
            .entry("federation".to_string())
            .or_default()
            .insert("weapon_damage".to_string(), 2.5);
        let got = profile_weapon_damage_fraction_for_combat(
            &profile,
            Some("federation"),
            3.5,
            21.0,
            false,
            false,
        );
        assert!((got - 37.0).abs() < 1e-12, "expected 37.0, got {got}");
    }

    #[test]
    fn unresolved_officer_names_reports_only_unknown_seats() {
        let mut name_to_id: HashMap<String, String> = HashMap::new();
        name_to_id.insert(normalize_lookup_key("Kirk"), "kirk-1".to_string());
        name_to_id.insert(normalize_lookup_key("Spock"), "spock-2".to_string());
        name_to_id.insert(normalize_lookup_key("Uhura"), "uhura-3".to_string());

        let candidate = CrewCandidate {
            captain: "Kirk".to_string(),
            // One resolvable (with a tier suffix, which must be stripped), one bogus, one empty,
            // one placeholder — only the bogus name should be reported.
            bridge: vec![
                "Spock (T5)".to_string(),
                "Nobody McFake".to_string(),
                String::new(),
            ],
            below_decks: vec!["Uhura".to_string(), "--".to_string()],
        };

        let unresolved = unresolved_officer_names(&candidate, &name_to_id);
        assert_eq!(unresolved, vec!["Nobody McFake".to_string()]);
    }

    #[test]
    fn unresolved_officer_names_empty_when_all_resolve() {
        let mut name_to_id: HashMap<String, String> = HashMap::new();
        name_to_id.insert(normalize_lookup_key("Kirk"), "kirk-1".to_string());
        name_to_id.insert(normalize_lookup_key("kirk-1"), "kirk-1".to_string());
        let candidate = CrewCandidate {
            captain: "Kirk".to_string(),
            // Reference by id as well as name — both key forms resolve.
            bridge: vec!["kirk-1".to_string()],
            below_decks: vec![],
        };
        assert!(unresolved_officer_names(&candidate, &name_to_id).is_empty());
    }

    #[test]
    fn op5_scenario_materializes_all_three_axes_including_wesley_and_kirk_spock() {
        let registry = crate::data::data_registry::DataRegistry::load().expect("load registry");
        let mut shared = build_shared_scenario_data_from_registry(
            &registry,
            "realta",
            "159955007",
            Some(4),
            Some(20),
            None,
            Default::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        let lcars = shared.lcars_data.as_ref().expect("lcars loaded");
        let mut tiers = HashMap::new();
        let mut levels = HashMap::new();
        for (name, tier, level) in [
            ("Beverly Crusher", 5u8, 30u32),
            ("Mirek", 5, 30),
            ("B'Elanna Torres", 5, 30),
            ("Tom Paris", 4, 20),
            ("Wesley Crusher", 5, 30),
            ("Kirk", 5, 30),
            ("Spock", 5, 30),
        ] {
            let id = resolve_officer_name(&lcars.name_to_id, name).expect(name);
            tiers.insert(id.clone(), tier);
            levels.insert(id, level);
        }
        shared.resolve_options = ResolveOptions {
            tier: None,
            officer_tiers: Some(tiers),
            officer_levels: Some(levels),
        };

        // 1. Mixed 3-axis crew: Beverly (Health -> ShieldRegen), Mirek (Defense -> FlatWeaponDamagePreCrit),
        //    B'Elanna (Attack -> Reactive PreAllAllPiercingAdd), Tom Paris (Defense -> PreAllDefenseAdd).
        let mixed = CrewCandidate {
            captain: "Beverly Crusher".into(),
            bridge: vec!["Mirek".into(), "B'Elanna Torres".into()],
            below_decks: vec!["Tom Paris".into()],
        };
        let input = scenario_to_combat_input_from_shared(&shared, &mixed, 7);
        assert!(
            input.crew.seats.iter().all(|s| !matches!(
                s.ability.effect,
                AbilityEffect::CrewStatScaledDeferred { .. }
            )),
            "all deferred op 5 seats must materialize when crew levels are known"
        );
        assert!(input
            .crew
            .seats
            .iter()
            .any(|s| matches!(s.ability.effect, AbilityEffect::ShieldRegen(v) if v > 100.0)));
        assert!(input.crew.seats.iter().any(|s| matches!(
            s.ability.effect,
            AbilityEffect::FlatWeaponDamagePreCrit { amount, .. } if amount > 100.0
        )));
        assert!(input.crew.seats.iter().any(|s| matches!(
            s.ability.effect,
            AbilityEffect::ReactiveDamageTaken {
                kind: crate::combat::ReactiveDamageTakenKind::PreAllAllPiercingAdd(v),
                duration_rounds: 1,
                ..
            } if v > 100.0
        )));
        assert!(input.crew.seats.iter().any(|s| matches!(
            s.ability.effect,
            AbilityEffect::PreAllDefenseAdd { armor, shield_deflection, dodge, .. }
                if armor > 100.0 && (armor - shield_deflection).abs() < 1e-9 && (armor - dodge).abs() < 1e-9
        )));

        // 2. Wesley Crusher: his own bridge SelfOfficer OfficerStatAll launch buff must fold into
        //    effective crew Attack when resolving his captain AllDamage op 5 ability!
        let wesley = CrewCandidate {
            captain: "Wesley Crusher".into(),
            bridge: vec![],
            below_decks: vec![],
        };
        let wesley_input = scenario_to_combat_input_from_shared(&shared, &wesley, 7);
        let wesley_id = resolve_officer_name(&lcars.name_to_id, "Wesley Crusher").unwrap();
        let wesley_raw_attack = lcars.by_id[&wesley_id].stats_at_level(30).unwrap().attack;
        let wesley_dmg = wesley_input
            .crew
            .seats
            .iter()
            .find_map(|s| match s.ability.effect {
                AbilityEffect::FlatWeaponDamagePreCrit { amount, .. } => Some(amount),
                _ => None,
            })
            .expect("Wesley captain FlatWeaponDamagePreCrit materialized");
        assert!(
            wesley_dmg > wesley_raw_attack,
            "Wesley's own launch OfficerStatAll buff must increase materialized Attack damage ({wesley_dmg} vs raw {wesley_raw_attack})"
        );

        // 3. Kirk + Spock: Kirk's dynamic RoundStart Morale OfficerStatAll row must NOT block
        //    Spock's ShieldHPRepair op 5 materialization at combat start!
        let kirk_spock = CrewCandidate {
            captain: "Kirk".into(),
            bridge: vec!["Spock".into()],
            below_decks: vec![],
        };
        let ks_input = scenario_to_combat_input_from_shared(&shared, &kirk_spock, 7);
        assert!(
            ks_input.crew.seats.iter().any(|s| matches!(
                s.ability.effect,
                AbilityEffect::ShieldRegen(v) if v > 100.0
            )),
            "Spock ShieldHPRepair must materialize cleanly alongside Kirk's dynamic Morale OfficerStatAll"
        );
    }
}
