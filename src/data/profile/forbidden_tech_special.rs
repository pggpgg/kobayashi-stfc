//! Forbidden-tech FIDs with non-flat combat routing (Borg Alcove, Operating Table,
//! Quantum Slipstream, ship-class torpedo family).

use std::collections::{HashMap, HashSet};

use crate::combat::{
    Ability, AbilityClass, AbilityCondition, AbilityEffect, CrewSeat, CrewSeatContext, EnemyType,
    OpponentFactionTag, ShipType, TimingWindow, EPSILON, NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use crate::data::forbidden_chaos::{
    borg_nanoplating_tech_buffs, squadron_tech_buffs, ForbiddenChaosList,
    BORG_NANOPLATING_FORBIDDEN_TECH_FID, KLINGON_MIND_SCANNER_FID, PROTOMORPHOSIS_T_CELL_FID,
};
use crate::data::import::ForbiddenTechEntry;
use crate::data::ship::ShipRecord;

/// Game fid for **Borg Alcove** forbidden tech. Combat bonuses are **not** applied as unconditional
/// [`PlayerProfile::bonuses`]; see [`forbidden_tech_derived_attack_phase_seats`] and
/// [`borg_alcove_hull_hp_bonus_fraction`].
pub const BORG_ALCOVE_FORBIDDEN_TECH_FID: i64 = 733381942;

/// **Borg Operating Table** (Update 89 prototype forbidden tech). Combat rows are **not** merged into
/// unconditional [`PlayerProfile::bonuses`]; see [`borg_operating_table_forbidden_tech_seats`].
pub const BORG_OPERATING_TABLE_FORBIDDEN_TECH_FID: i64 = 3042210440;

/// Quantum Slipstream Drive — opponent mitigation debuff is modeled in combat, not as additive player
/// [`PlayerProfile::bonuses`] `shield_mitigation`.
pub const QUANTUM_SLIPSTREAM_FORBIDDEN_TECH_FID: i64 = 2439729135;

const TEMPORAL_CONDUIT_FID: i64 = 258_464_522;
const TEMPORAL_CONDUIT_HULL_BREACH: u64 = 1_202_092_082;
const TEMPORAL_CONDUIT_APEX_BARRIER: u64 = 3_438_063_136;

/// **Silicon-based Parasites** (Update 96 chaos tech): Weapon Damage vs Solo Outposts and
/// Outpost Retaliation Attackers on FKR ships or the U.S.S. Vengeance. Never merged flat.
pub const SILICON_BASED_PARASITES_CHAOS_TECH_FID: i64 = 2_509_318_364;
const SILICON_PARASITES_WEAPON_DAMAGE_BUFF_ID: u64 = 1_083_514_166;

/// **`[PRO] Infusion Modulator`** (Update 96 forbidden tech): Infusion Capacitors, Weapon Damage,
/// and Critical Damage vs FKR Hostiles and Squadrons on FKR ships or the U.S.S. Vengeance.
pub const INFUSION_MODULATOR_FORBIDDEN_TECH_FID: i64 = 2_933_035_524;
const INFUSION_MODULATOR_CAPACITORS_BUFF_ID: u64 = 2_751_824_553;
const INFUSION_MODULATOR_WEAPON_DAMAGE_BUFF_ID: u64 = 3_264_000_304;
const INFUSION_MODULATOR_CRIT_DAMAGE_BUFF_ID: u64 = 2_136_167_773;

/// Data ship id for U.S.S. Vengeance (`data/ships_extended/uss_vengeance.json`).
pub const USS_VENGEANCE_SHIP_ID: &str = "uss_vengeance";

/// Enaran Execution Post (chaos tech): Isolytic Damage for Gorn Eviscerator vs Gorn Hunters
/// and RoundStart Burning chance (when Tal is not on bridge). Never merged flat.
pub const ENARAN_EXECUTION_POST_CHAOS_TECH_FID: i64 = 3_838_074_426;
const ENARAN_EXECUTION_POST_ISOLYTIC_DAMAGE_BUFF_ID: u64 = 801_611_551;
const ENARAN_EXECUTION_POST_BURNING_BUFF_ID: u64 = 459_798_558;
pub const GORN_EVISCERATOR_SHIP_ID: &str = "gorn_eviscerator";
const GORN_HUNTER_FACTION_ID: i64 = 133_823_197;

/// Corrupted Cybernetic Implant (forbidden tech): Hull HP unlocks at Tier 3 (`rank_curve`);
/// Isolytic Damage and Weapon Damage apply only when attacking player Stations and are
/// excluded from unconditional PvE flat merging.
pub const CORRUPTED_CYBERNETIC_IMPLANT_FORBIDDEN_TECH_FID: i64 = 3_814_128_430;

/// S31 Torpedo Pods — upstream copy is **Battleship**-scoped; hostile-only lines use [`AbilityCondition`]
/// with [`AbilityCondition::DefenderIsNpcHostile`].
pub const S31_TORPEDO_PODS_FORBIDDEN_TECH_FID: i64 = 473132032;

/// Control Seeker Probes — **Explorer**-scoped torpedo family (same tier template as S31).
pub const CONTROL_SEEKER_PROBES_FORBIDDEN_TECH_FID: i64 = 2423550592;

/// Dual Photon Warheads — **Interceptor**-scoped torpedo family (same tier template as S31).
pub const DUAL_PHOTON_WARHEADS_FORBIDDEN_TECH_FID: i64 = 1364700249;

/// Data ship id for U.S.S. Voyager (`data/ships_extended/uss_voyager.json`).
pub const USS_VOYAGER_SHIP_ID: &str = "uss_voyager";

#[inline]
fn is_borg_alcove_forbidden_tech_fid(fid: i64) -> bool {
    fid == BORG_ALCOVE_FORBIDDEN_TECH_FID
}

#[inline]
fn is_borg_operating_table_forbidden_tech_fid(fid: i64) -> bool {
    fid == BORG_OPERATING_TABLE_FORBIDDEN_TECH_FID
}

#[inline]
fn is_quantum_slipstream_forbidden_tech_fid(fid: i64) -> bool {
    fid == QUANTUM_SLIPSTREAM_FORBIDDEN_TECH_FID
}

pub(crate) fn requires_native_rank_curve(fid: i64, stat: &str) -> bool {
    (is_quantum_slipstream_forbidden_tech_fid(fid)
        && matches!(stat, "crit_chance" | "shield_hp" | "shield_mitigation"))
        || (fid == CORRUPTED_CYBERNETIC_IMPLANT_FORBIDDEN_TECH_FID && stat == "hull_hp")
}

/// Hull-class + hostile-gated "torpedo family" forbidden tech: catalog bonuses apply only when the resolved
/// attacker ship matches the tech's hull class and the defender is an NPC hostile (see derived seats / scenario).
#[inline]
pub fn ship_class_gated_torpedo_family_attacker_ship_type(fid: i64) -> Option<ShipType> {
    match fid {
        S31_TORPEDO_PODS_FORBIDDEN_TECH_FID => Some(ShipType::Battleship),
        CONTROL_SEEKER_PROBES_FORBIDDEN_TECH_FID => Some(ShipType::Explorer),
        DUAL_PHOTON_WARHEADS_FORBIDDEN_TECH_FID => Some(ShipType::Interceptor),
        _ => None,
    }
}

#[inline]
fn is_ship_class_gated_torpedo_family_forbidden_tech_fid(fid: i64) -> bool {
    ship_class_gated_torpedo_family_attacker_ship_type(fid).is_some()
}

/// FIDs whose catalog bonuses must not be merged as unconditional [`super::PlayerProfile::bonuses`].
#[inline]
pub(crate) fn skips_entire_flat_merge(fid: i64) -> bool {
    is_borg_alcove_forbidden_tech_fid(fid)
        || is_borg_operating_table_forbidden_tech_fid(fid)
        || fid == BORG_NANOPLATING_FORBIDDEN_TECH_FID
        || is_ship_class_gated_torpedo_family_forbidden_tech_fid(fid)
        || fid == TEMPORAL_CONDUIT_FID
        || fid == SILICON_BASED_PARASITES_CHAOS_TECH_FID
        || fid == INFUSION_MODULATOR_FORBIDDEN_TECH_FID
        || !squadron_tech_buffs(fid).is_empty()
        || fid == ENARAN_EXECUTION_POST_CHAOS_TECH_FID
}

/// Bonuses that exist in the catalog for sync/scaling but must not become unconditional profile modifiers.
#[inline]
pub(crate) fn skip_forbidden_tech_profile_bonus_for_fid(fid: i64, stat: &str) -> bool {
    (stat == "shield_mitigation" && is_quantum_slipstream_forbidden_tech_fid(fid))
        || (fid == CORRUPTED_CYBERNETIC_IMPLANT_FORBIDDEN_TECH_FID
            && matches!(stat, "isolytic_damage" | "weapon_damage"))
}

/// How a forbidden/chaos catalog bonus row reaches combat (profile merge, timed seats, or scalars).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForbiddenTechBonusCombatRoute {
    /// Unconditional [`merge_tech_fids_into_profile`] when the fid is equipped.
    ProfileFlat,
    /// Attack/round-start seats from dedicated builders (Borg, Quantum, torpedo family, …).
    TimedSeat,
    /// Hull HP or hostile-accuracy scalars applied in scenario build (torpedo family, Borg Alcove hull).
    HullOrAccuracyScalar,
    /// Catalog row exists for sync/scaling but is intentionally not a flat profile modifier.
    SkippedIntentionally,
}

/// Returns `None` when the catalog `(fid, stat)` pair has no modeled combat consumer (mapping gap).
pub fn forbidden_tech_bonus_combat_route(
    fid: i64,
    stat: &str,
) -> Option<ForbiddenTechBonusCombatRoute> {
    let bindings = squadron_tech_buffs(fid);
    if !bindings.is_empty() {
        return bindings
            .iter()
            .any(|&(key, _, _)| key == stat)
            .then_some(ForbiddenTechBonusCombatRoute::TimedSeat);
    }
    if fid == TEMPORAL_CONDUIT_FID {
        return match stat {
            "apex_barrier" | "hull_breach_chance" => Some(ForbiddenTechBonusCombatRoute::TimedSeat),
            _ => None,
        };
    }
    if fid == SILICON_BASED_PARASITES_CHAOS_TECH_FID {
        return match stat {
            "weapon_damage" => Some(ForbiddenTechBonusCombatRoute::TimedSeat),
            _ => None,
        };
    }
    if fid == INFUSION_MODULATOR_FORBIDDEN_TECH_FID {
        return match stat {
            "infusion_capacitors" | "weapon_damage" | "crit_damage" => {
                Some(ForbiddenTechBonusCombatRoute::TimedSeat)
            }
            _ => None,
        };
    }
    if fid == ENARAN_EXECUTION_POST_CHAOS_TECH_FID {
        return match stat {
            "isolytic_damage" | "burning_chance" => Some(ForbiddenTechBonusCombatRoute::TimedSeat),
            _ => None,
        };
    }
    if is_borg_alcove_forbidden_tech_fid(fid) {
        return match stat {
            "crit_chance" | "crit_damage" => Some(ForbiddenTechBonusCombatRoute::TimedSeat),
            "hull_hp" => Some(ForbiddenTechBonusCombatRoute::HullOrAccuracyScalar),
            _ => None,
        };
    }
    if is_borg_operating_table_forbidden_tech_fid(fid) {
        return match stat {
            "crit_damage" | "apex_shred" | "hostile_crit_damage_reduction" => {
                Some(ForbiddenTechBonusCombatRoute::TimedSeat)
            }
            _ => None,
        };
    }
    if fid == BORG_NANOPLATING_FORBIDDEN_TECH_FID {
        return borg_nanoplating_tech_buffs()
            .iter()
            .any(|&(key, _, _)| key == stat)
            .then_some(ForbiddenTechBonusCombatRoute::TimedSeat);
    }
    if is_quantum_slipstream_forbidden_tech_fid(fid) {
        return match stat {
            "shield_mitigation" => Some(ForbiddenTechBonusCombatRoute::TimedSeat),
            _ if super::normalize_profile_combat_stat(stat).is_some() => {
                Some(ForbiddenTechBonusCombatRoute::ProfileFlat)
            }
            _ => None,
        };
    }
    if is_ship_class_gated_torpedo_family_forbidden_tech_fid(fid) {
        return match stat {
            "armor" | "dodge" | "pierce" | "weapon_damage" => {
                Some(ForbiddenTechBonusCombatRoute::TimedSeat)
            }
            "hull_hp" | "shield_mitigation" | "accuracy" => {
                Some(ForbiddenTechBonusCombatRoute::HullOrAccuracyScalar)
            }
            _ => None,
        };
    }
    if skip_forbidden_tech_profile_bonus_for_fid(fid, stat) {
        return Some(ForbiddenTechBonusCombatRoute::SkippedIntentionally);
    }
    if super::normalize_profile_combat_stat(stat).is_some() {
        return Some(ForbiddenTechBonusCombatRoute::ProfileFlat);
    }
    None
}

pub(crate) fn forbidden_tech_bonus_value_for_imported_entry(
    bonus: &crate::data::forbidden_chaos::BonusEntry,
    record: &crate::data::forbidden_chaos::ForbiddenChaosRecord,
    imported: Option<&ForbiddenTechEntry>,
    scale_by_level_tier: bool,
) -> f64 {
    if requires_native_rank_curve(record.fid.unwrap_or_default(), &bonus.stat)
        && bonus.rank_curve.is_none()
    {
        return 0.0;
    }
    if let Some(curve) = &bonus.rank_curve {
        let Some(imported) = imported else {
            return 0.0;
        };
        if imported.tier < i64::from(curve.minimum_tier) || imported.level <= 0 {
            return 0.0;
        }
        return usize::try_from(imported.level - 1)
            .ok()
            .and_then(|rank| curve.values.get(rank))
            .copied()
            .filter(|value| value.is_finite())
            .unwrap_or(0.0);
    }
    if !scale_by_level_tier {
        return bonus.value;
    }
    let Some(imported) = imported else {
        return bonus.value;
    };
    super::scale_forbidden_tech_bonus_value_linear_by_level_tier(
        bonus.value,
        record.tier,
        imported.tier,
        imported.level,
    )
}

/// Scaled `hull_hp` catalog bonus for Borg Alcove when that tech is active (apply only on
/// [`USS_VOYAGER_SHIP_ID`] in scenario build).
pub fn borg_alcove_hull_hp_bonus_fraction(
    imported_ft: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
    scale_by_level_tier: bool,
) -> Option<f64> {
    if !effective_fids
        .iter()
        .any(|&f| is_borg_alcove_forbidden_tech_fid(f))
    {
        return None;
    }
    let by_fid: HashMap<i64, &crate::data::forbidden_chaos::ForbiddenChaosRecord> = catalog
        .items
        .iter()
        .filter_map(|r| r.fid.map(|id| (id, r)))
        .collect();
    let record = *by_fid.get(&BORG_ALCOVE_FORBIDDEN_TECH_FID)?;
    let imported_by_fid: HashMap<i64, &ForbiddenTechEntry> =
        imported_ft.iter().map(|e| (e.fid, e)).collect();
    let imported = imported_by_fid
        .get(&BORG_ALCOVE_FORBIDDEN_TECH_FID)
        .copied();
    for bonus in &record.bonuses {
        if bonus.stat != "hull_hp" {
            continue;
        }
        let v = forbidden_tech_bonus_value_for_imported_entry(
            bonus,
            record,
            imported,
            scale_by_level_tier,
        );
        if v.is_finite() && v != 0.0 {
            return Some(v);
        }
    }
    None
}

/// Borg Alcove: crit stats as attack-phase ship seats (Voyager + NPC for crit chance; NPC-only for
/// crit damage). **Delta Quadrant** scoping from in-game copy is not modeled (no regional hostile tag).
pub fn forbidden_tech_derived_attack_phase_seats(
    imported_ft: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
    scale_by_level_tier: bool,
) -> Vec<CrewSeatContext> {
    if !effective_fids
        .iter()
        .any(|&f| is_borg_alcove_forbidden_tech_fid(f))
    {
        return Vec::new();
    }
    let by_fid: HashMap<i64, &crate::data::forbidden_chaos::ForbiddenChaosRecord> = catalog
        .items
        .iter()
        .filter_map(|r| r.fid.map(|id| (id, r)))
        .collect();
    let Some(record) = by_fid.get(&BORG_ALCOVE_FORBIDDEN_TECH_FID).copied() else {
        return Vec::new();
    };
    let imported_by_fid: HashMap<i64, &ForbiddenTechEntry> =
        imported_ft.iter().map(|e| (e.fid, e)).collect();
    let imported = imported_by_fid
        .get(&BORG_ALCOVE_FORBIDDEN_TECH_FID)
        .copied();

    let voyager_and_npc = AbilityCondition::And(vec![
        AbilityCondition::AttackerShipIdIs(USS_VOYAGER_SHIP_ID.to_string()),
        AbilityCondition::DefenderIsNpcHostile,
    ]);
    let npc_only = AbilityCondition::DefenderIsNpcHostile;

    let mut out: Vec<CrewSeatContext> = Vec::new();
    let mut idx = 0u32;
    for bonus in &record.bonuses {
        let v = forbidden_tech_bonus_value_for_imported_entry(
            bonus,
            record,
            imported,
            scale_by_level_tier,
        );
        if !v.is_finite() || v == 0.0 {
            continue;
        }
        match bonus.stat.as_str() {
            "crit_chance" => {
                idx = idx.saturating_add(1);
                out.push(CrewSeatContext {
                    seat: CrewSeat::Ship,
                    ability: Ability {
                        weapon_scope: Default::default(),
                        name: format!("forbidden_tech_borg_alcove_crit_chance_{idx}"),
                        class: AbilityClass::ShipAbility,
                        timing: TimingWindow::AttackPhase,
                        boostable: false,
                        effect: AbilityEffect::CritChanceBonus(
                            crate::data::ship_ability_resolve::normalize_probability(v),
                        ),
                        condition: Some(voyager_and_npc.clone()),
                    },
                    boosted: false,
                    officer_id: None,
                    contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
                });
            }
            "crit_damage" => {
                idx = idx.saturating_add(1);
                out.push(CrewSeatContext {
                    seat: CrewSeat::Ship,
                    ability: Ability {
                        weapon_scope: Default::default(),
                        name: format!("forbidden_tech_borg_alcove_crit_damage_{idx}"),
                        class: AbilityClass::ShipAbility,
                        timing: TimingWindow::AttackPhase,
                        boostable: false,
                        effect: AbilityEffect::CritDamageMultiplier((1.0 + v).max(EPSILON)),
                        condition: Some(npc_only.clone()),
                    },
                    boosted: false,
                    officer_id: None,
                    contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
                });
            }
            "hull_hp" => {}
            _ => {}
        }
    }
    out
}

/// Borg Operating Table: [`AbilityEffect`] seats gated on **Conqueror Borg** hostiles (tag
/// `conqueror_borg` on the defender) plus [`AbilityCondition::DefenderIsNpcHostile`].
///
/// Catalog magnitudes are maintained in [`crate::data::forbidden_chaos::ForbiddenChaosList`] (see
/// `data/import/forbidden_chaos_tech.csv`); they are **curated** from upstream
/// `data/upstream/data-stfc-space/forbidden_tech/3042210440.json` and Update 89 copy (crit damage /
/// apex shred vs Conqueror; reduction on incoming hostile crits). Refine when log-backed fights exist.
///
/// Supported catalog stats on this fid:
/// - `crit_damage` → [`AbilityEffect::CritDamageMultiplier`] at [`TimingWindow::AttackPhase`]
/// - `apex_shred` → [`AbilityEffect::ApexShredBonus`]
/// - `hostile_crit_damage_reduction` → [`AbilityEffect::HostileCritDamageReduction`] at [`TimingWindow::CombatBegin`]
pub fn borg_operating_table_forbidden_tech_seats(
    imported_ft: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
    scale_by_level_tier: bool,
) -> Vec<CrewSeatContext> {
    if !effective_fids
        .iter()
        .any(|&f| is_borg_operating_table_forbidden_tech_fid(f))
    {
        return Vec::new();
    }
    let by_fid: HashMap<i64, &crate::data::forbidden_chaos::ForbiddenChaosRecord> = catalog
        .items
        .iter()
        .filter_map(|r| r.fid.map(|id| (id, r)))
        .collect();
    let Some(record) = by_fid
        .get(&BORG_OPERATING_TABLE_FORBIDDEN_TECH_FID)
        .copied()
    else {
        return Vec::new();
    };
    let imported_by_fid: HashMap<i64, &ForbiddenTechEntry> =
        imported_ft.iter().map(|e| (e.fid, e)).collect();
    let imported = imported_by_fid
        .get(&BORG_OPERATING_TABLE_FORBIDDEN_TECH_FID)
        .copied();

    let conqueror_gate = AbilityCondition::And(vec![
        AbilityCondition::DefenderIsNpcHostile,
        AbilityCondition::DefenderHostileTagsAllPresent {
            required_mask: crate::combat::hostile_tags::HOSTILE_TAG_MASK_CONQUEROR_BORG,
        },
    ]);

    let mut out: Vec<CrewSeatContext> = Vec::new();
    let mut idx: u32 = 0;
    for bonus in &record.bonuses {
        let v = forbidden_tech_bonus_value_for_imported_entry(
            bonus,
            record,
            imported,
            scale_by_level_tier,
        );
        if !v.is_finite() || v <= 0.0 {
            continue;
        }
        match bonus.stat.as_str() {
            "crit_damage" => {
                idx = idx.saturating_add(1);
                out.push(CrewSeatContext {
                    seat: CrewSeat::Ship,
                    ability: Ability {
                        weapon_scope: Default::default(),
                        name: format!("forbidden_tech_borg_operating_table_crit_damage_{idx}"),
                        class: AbilityClass::ShipAbility,
                        timing: TimingWindow::AttackPhase,
                        boostable: false,
                        effect: AbilityEffect::CritDamageMultiplier((1.0 + v).max(EPSILON)),
                        condition: Some(conqueror_gate.clone()),
                    },
                    boosted: false,
                    officer_id: None,
                    contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
                });
            }
            "apex_shred" => {
                idx = idx.saturating_add(1);
                out.push(CrewSeatContext {
                    seat: CrewSeat::Ship,
                    ability: Ability {
                        weapon_scope: Default::default(),
                        name: format!("forbidden_tech_borg_operating_table_apex_shred_{idx}"),
                        class: AbilityClass::ShipAbility,
                        timing: TimingWindow::AttackPhase,
                        boostable: false,
                        effect: AbilityEffect::ApexShredBonus(v),
                        condition: Some(conqueror_gate.clone()),
                    },
                    boosted: false,
                    officer_id: None,
                    contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
                });
            }
            "hostile_crit_damage_reduction" => {
                idx = idx.saturating_add(1);
                out.push(CrewSeatContext {
                    seat: CrewSeat::Ship,
                    ability: Ability {
                        weapon_scope: Default::default(),
                        name: format!(
                            "forbidden_tech_borg_operating_table_hostile_crit_reduction_{idx}"
                        ),
                        class: AbilityClass::ShipAbility,
                        timing: TimingWindow::CombatBegin,
                        boostable: false,
                        effect: AbilityEffect::HostileCritDamageReduction {
                            reduction: v.clamp(0.0, 0.95),
                            duration_rounds: crate::combat::types::MAX_COMBAT_ROUNDS,
                            additive_percentage_points: false,
                            stacks: false,
                        },
                        condition: Some(conqueror_gate.clone()),
                    },
                    boosted: false,
                    officer_id: None,
                    contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
                });
            }
            _ => {}
        }
    }
    out
}

/// Quantum Slipstream: cumulative debuff to **opponent** shield mitigation.
/// Native BID2885215064 is an opponent SUB at every round start. The rank
/// coefficient is the per-round subtraction, not a cap or a three-round total.
/// The simulator's shield-mitigation domain saturates at zero after subtraction.
pub fn quantum_slipstream_forbidden_tech_round_start_seats(
    imported_ft: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
    scale_by_level_tier: bool,
) -> Vec<CrewSeatContext> {
    if !effective_fids
        .iter()
        .any(|&f| is_quantum_slipstream_forbidden_tech_fid(f))
    {
        return Vec::new();
    }
    let by_fid: HashMap<i64, &crate::data::forbidden_chaos::ForbiddenChaosRecord> = catalog
        .items
        .iter()
        .filter_map(|r| r.fid.map(|id| (id, r)))
        .collect();
    let Some(record) = by_fid.get(&QUANTUM_SLIPSTREAM_FORBIDDEN_TECH_FID).copied() else {
        return Vec::new();
    };
    let imported_by_fid: HashMap<i64, &ForbiddenTechEntry> =
        imported_ft.iter().map(|e| (e.fid, e)).collect();
    let imported = imported_by_fid
        .get(&QUANTUM_SLIPSTREAM_FORBIDDEN_TECH_FID)
        .copied();

    let mut per_round: Option<f64> = None;
    for bonus in &record.bonuses {
        if bonus.stat != "shield_mitigation" {
            continue;
        }
        if !bonus
            .rank_curve
            .as_ref()
            .is_some_and(|curve| curve.buff_id == 2_885_215_064 && curve.minimum_tier == 6)
        {
            continue;
        }
        let v = forbidden_tech_bonus_value_for_imported_entry(
            bonus,
            record,
            imported,
            scale_by_level_tier,
        );
        if v.is_finite() && v > 0.0 {
            per_round = Some(v);
            break;
        }
    }
    let Some(per_round) = per_round else {
        return Vec::new();
    };

    vec![CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            weapon_scope: Default::default(),
            name: "forbidden_tech_quantum_slipstream_opponent_shield_mitigation_debuff".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::RoundStart,
            boostable: false,
            effect: AbilityEffect::CumulativeOpponentShieldMitigationDebuff {
                per_round,
                cap: 1.0,
            },
            condition: None,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    }]
}

/// Temporal Conduit deals with rank-selected combat effects. The loot bonus has its own economy route.
pub fn temporal_conduit_chaos_tech_seats(
    imported: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
) -> Vec<CrewSeatContext> {
    if !effective_fids.contains(&TEMPORAL_CONDUIT_FID) {
        return Vec::new();
    }
    let Some(record) = catalog
        .items
        .iter()
        .find(|row| row.fid == Some(TEMPORAL_CONDUIT_FID))
    else {
        return Vec::new();
    };
    let equipped = imported
        .iter()
        .rev()
        .find(|row| row.fid == TEMPORAL_CONDUIT_FID);
    record
        .bonuses
        .iter()
        .filter_map(|bonus| {
            let curve = bonus.rank_curve.as_ref()?;
            let value =
                forbidden_tech_bonus_value_for_imported_entry(bonus, record, equipped, false);
            if value <= 0.0 {
                return None;
            }
            let (name, timing, effect, condition) = match (bonus.stat.as_str(), curve.buff_id) {
                ("apex_barrier", TEMPORAL_CONDUIT_APEX_BARRIER) => (
                    "Temporal Conduit: Apex Barrier",
                    TimingWindow::CombatBegin,
                    AbilityEffect::ApexBarrierBonus(value),
                    AbilityCondition::And(vec![
                        AbilityCondition::DefenderIsNpcHostile,
                        AbilityCondition::Or(vec![
                            AbilityCondition::DefenderHullFactionIdIs(2_745_774_076),
                            AbilityCondition::DefenderHullFactionIdIs(2_352_723_133),
                        ]),
                    ]),
                ),
                ("hull_breach_chance", TEMPORAL_CONDUIT_HULL_BREACH) if value <= 1.0 => (
                    "Temporal Conduit: Hull Breach",
                    TimingWindow::RoundStart,
                    AbilityEffect::HullBreach {
                        chance: value,
                        duration_rounds: 2,
                        requires_critical: false,
                    },
                    AbilityCondition::Or(vec![
                        AbilityCondition::DefenderIsNpcHostile,
                        AbilityCondition::EngagementIncludes(EnemyType::GroupArmadas),
                        AbilityCondition::EngagementIncludes(EnemyType::SoloArmadas),
                        AbilityCondition::EngagementIncludes(EnemyType::OutpostArmadas),
                    ]),
                ),
                _ => return None,
            };
            Some(CrewSeatContext {
                seat: CrewSeat::Ship,
                ability: Ability {
                    weapon_scope: Default::default(),
                    name: name.to_owned(),
                    class: AbilityClass::ShipAbility,
                    timing,
                    boostable: false,
                    effect,
                    condition: Some(condition),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            })
        })
        .collect()
}

fn fkr_or_vengeance_condition() -> AbilityCondition {
    AbilityCondition::Or(vec![
        AbilityCondition::AttackerOwnerFactionIs(OpponentFactionTag::Federation),
        AbilityCondition::AttackerOwnerFactionIs(OpponentFactionTag::Klingon),
        AbilityCondition::AttackerOwnerFactionIs(OpponentFactionTag::Romulan),
        AbilityCondition::AttackerShipIdIs(USS_VENGEANCE_SHIP_ID.to_string()),
    ])
}

fn fkr_defender_condition() -> AbilityCondition {
    AbilityCondition::Or(vec![
        AbilityCondition::DefenderFactionIs(OpponentFactionTag::Federation),
        AbilityCondition::DefenderFactionIs(OpponentFactionTag::Klingon),
        AbilityCondition::DefenderFactionIs(OpponentFactionTag::Romulan),
    ])
}

fn polaron_squadron_condition(include_raid: bool) -> AbilityCondition {
    use crate::combat::hostile_tags::{
        HOSTILE_TAG_MASK_POLARON_RAID_SQUADRON, HOSTILE_TAG_MASK_POLARON_SOLO_SQUADRON,
    };
    let solo = AbilityCondition::DefenderHostileTagsAllPresent {
        required_mask: HOSTILE_TAG_MASK_POLARON_SOLO_SQUADRON,
    };
    if !include_raid {
        return solo;
    }
    AbilityCondition::Or(vec![
        solo,
        AbilityCondition::DefenderHostileTagsAllPresent {
            required_mask: HOSTILE_TAG_MASK_POLARON_RAID_SQUADRON,
        },
    ])
}

/// Stage I targets Solo Squadrons. The Scanner also targets the known Raid families.
/// Both use base weapon damage before Inertial Diverters suppress the standard leg.
pub fn squadron_forbidden_tech_seats(
    imported: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
) -> Vec<CrewSeatContext> {
    let mut seats = Vec::new();
    for fid in [PROTOMORPHOSIS_T_CELL_FID, KLINGON_MIND_SCANNER_FID] {
        if !effective_fids.contains(&fid) {
            continue;
        }
        let Some(record) = catalog.items.iter().find(|r| r.fid == Some(fid)) else {
            continue;
        };
        let equipped = imported.iter().rev().find(|row| row.fid == fid);
        let gate = AbilityCondition::And(vec![
            fkr_or_vengeance_condition(),
            AbilityCondition::DefenderIsNpcHostile,
            fkr_defender_condition(),
            polaron_squadron_condition(fid == KLINGON_MIND_SCANNER_FID),
        ]);
        for &(stat, buff_id, tier) in squadron_tech_buffs(fid) {
            let Some(bonus) = record.bonuses.iter().find(|b| {
                b.stat == stat
                    && b.rank_curve
                        .as_ref()
                        .is_some_and(|curve| curve.buff_id == buff_id && curve.minimum_tier == tier)
            }) else {
                continue;
            };
            let value =
                forbidden_tech_bonus_value_for_imported_entry(bonus, record, equipped, false);
            if value <= 0.0 {
                continue;
            }
            let (label, effect) = match stat {
                "infusion_capacitors" => (
                    "Infusion Capacitors",
                    AbilityEffect::InfusionCapacitors(value),
                ),
                "weapon_damage" => ("Standard Damage", AbilityEffect::AttackMultiplier(value)),
                "crit_chance" => ("Critical Chance", AbilityEffect::CritChanceBonus(value)),
                "crit_damage" => ("Critical Damage", AbilityEffect::BaseCritDamageBonus(value)),
                _ => continue,
            };
            seats.push(CrewSeatContext::legacy(
                CrewSeat::Ship,
                Ability {
                    name: format!("{}: {label}", record.name),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect,
                    condition: Some(gate.clone()),
                    weapon_scope: Default::default(),
                },
                false,
            ));
        }
    }
    seats
}

/// Galactic Anomaly *Squadron Support* (`buff_id 1444834117`, rank 10):
/// +10,000 base Infusion Capacitors on FKR ships and the U.S.S. Vengeance against level 50–53
/// FKR Polaron Solo Squadrons. Active only when the `galactic_anomaly_squadron_support` support
/// buff is selected in the scenario.
pub fn galactic_anomaly_squadron_support_seats(
    resolved_support_buffs: &[String],
) -> Vec<CrewSeatContext> {
    if !resolved_support_buffs
        .iter()
        .any(|id| id == super::GALACTIC_ANOMALY_SQUADRON_SUPPORT_BUFF_ID)
    {
        return Vec::new();
    }
    let gate = AbilityCondition::And(vec![
        fkr_or_vengeance_condition(),
        AbilityCondition::DefenderIsNpcHostile,
        fkr_defender_condition(),
        polaron_squadron_condition(false),
        AbilityCondition::DefenderLevelAtMost(53),
    ]);
    vec![CrewSeatContext::legacy(
        CrewSeat::Ship,
        Ability {
            name: "Galactic Anomaly: Squadron Support".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::CombatBegin,
            boostable: false,
            effect: AbilityEffect::InfusionCapacitors(10_000.0),
            condition: Some(gate),
            weapon_scope: Default::default(),
        },
        false,
    )]
}

/// **Borg Nanoplating** (`3044733190`): Solo-Armada-gated CombatBegin ship seats using exact
/// upstream tier-gated per-level curves (`T1: crit_chance`, `T3: base_piercing_stats_bonus`,
/// `T6: base_mitigation_stats_bonus`, `T8: crit_damage`). Verified in live Borg Type 03.2 Solo
/// Armada logs (`#29`–`#32`, Tier 2 Level 10 `+14%` crit chance).
pub fn borg_nanoplating_forbidden_tech_seats(
    imported: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
) -> Vec<CrewSeatContext> {
    if !effective_fids.contains(&BORG_NANOPLATING_FORBIDDEN_TECH_FID) {
        return Vec::new();
    }
    let Some(record) = catalog
        .items
        .iter()
        .find(|r| r.fid == Some(BORG_NANOPLATING_FORBIDDEN_TECH_FID))
    else {
        return Vec::new();
    };
    let equipped = imported
        .iter()
        .rev()
        .find(|row| row.fid == BORG_NANOPLATING_FORBIDDEN_TECH_FID);
    let gate = AbilityCondition::And(vec![
        AbilityCondition::DefenderIsNpcHostile,
        AbilityCondition::EngagementIncludes(EnemyType::SoloArmadas),
    ]);
    let mut seats = Vec::new();
    for &(stat, buff_id, tier) in borg_nanoplating_tech_buffs() {
        let Some(bonus) = record.bonuses.iter().find(|b| {
            b.stat == stat
                && b.rank_curve
                    .as_ref()
                    .is_some_and(|curve| curve.buff_id == buff_id && curve.minimum_tier == tier)
        }) else {
            continue;
        };
        let value = forbidden_tech_bonus_value_for_imported_entry(bonus, record, equipped, false);
        if !value.is_finite() || value <= 0.0 {
            continue;
        }
        let (label, effect) = match stat {
            "crit_chance" => ("Critical Chance", AbilityEffect::CritChanceBonus(value)),
            "base_piercing_stats_bonus" => {
                ("All Piercing", AbilityEffect::BasePiercingStatsBonus(value))
            }
            "base_mitigation_stats_bonus" => (
                "All Defenses",
                AbilityEffect::BaseMitigationStatsBonus(value),
            ),
            "crit_damage" => ("Critical Damage", AbilityEffect::BaseCritDamageBonus(value)),
            _ => continue,
        };
        seats.push(CrewSeatContext::legacy(
            CrewSeat::Ship,
            Ability {
                name: format!("{}: {label}", record.name),
                class: AbilityClass::ShipAbility,
                timing: TimingWindow::CombatBegin,
                boostable: false,
                effect,
                condition: Some(gate.clone()),
                weapon_scope: Default::default(),
            },
            false,
        ));
    }
    seats
}

/// Silicon-based Parasites (Update 96 chaos tech): Weapon Damage vs Solo Outposts and Outpost
/// Retaliation Attackers while installed on an FKR ship or the U.S.S. Vengeance.
/// Uses exact upstream rank curves; credits/medals economy buffs stay out of combat.
pub fn silicon_based_parasites_chaos_tech_seats(
    imported: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
) -> Vec<CrewSeatContext> {
    if !effective_fids.contains(&SILICON_BASED_PARASITES_CHAOS_TECH_FID) {
        return Vec::new();
    }
    let Some(record) = catalog
        .items
        .iter()
        .find(|row| row.fid == Some(SILICON_BASED_PARASITES_CHAOS_TECH_FID))
    else {
        return Vec::new();
    };
    let equipped = imported
        .iter()
        .rev()
        .find(|row| row.fid == SILICON_BASED_PARASITES_CHAOS_TECH_FID);
    let gate = AbilityCondition::And(vec![
        fkr_or_vengeance_condition(),
        AbilityCondition::Or(vec![
            AbilityCondition::EngagementIncludes(EnemyType::OutpostArmadas),
            AbilityCondition::EngagementIncludes(EnemyType::OutpostRetaliationAttackers),
        ]),
    ]);
    record
        .bonuses
        .iter()
        .filter_map(|bonus| {
            let curve = bonus.rank_curve.as_ref()?;
            if bonus.stat != "weapon_damage"
                || curve.buff_id != SILICON_PARASITES_WEAPON_DAMAGE_BUFF_ID
            {
                return None;
            }
            let value =
                forbidden_tech_bonus_value_for_imported_entry(bonus, record, equipped, false);
            if !value.is_finite() || value <= 0.0 {
                return None;
            }
            Some(CrewSeatContext {
                seat: CrewSeat::Ship,
                ability: Ability {
                    weapon_scope: Default::default(),
                    name: "Silicon-based Parasites: Outpost Weapon Damage".to_owned(),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: AbilityEffect::AttackMultiplier(value),
                    condition: Some(gate.clone()),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            })
        })
        .collect()
}

/// `[PRO] Infusion Modulator` (Update 96 forbidden tech): Infusion Capacitors (T1+), Weapon Damage
/// (T3+), and Critical Damage (T6+) vs FKR Hostiles and Squadrons while installed on an FKR ship or U.S.S. Vengeance.
/// Uses exact upstream rank curves; base loot (T8+) stays out of combat.
pub fn infusion_modulator_forbidden_tech_seats(
    imported: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
) -> Vec<CrewSeatContext> {
    if !effective_fids.contains(&INFUSION_MODULATOR_FORBIDDEN_TECH_FID) {
        return Vec::new();
    }
    let Some(record) = catalog
        .items
        .iter()
        .find(|row| row.fid == Some(INFUSION_MODULATOR_FORBIDDEN_TECH_FID))
    else {
        return Vec::new();
    };
    let equipped = imported
        .iter()
        .rev()
        .find(|row| row.fid == INFUSION_MODULATOR_FORBIDDEN_TECH_FID);
    let gate = AbilityCondition::And(vec![
        fkr_or_vengeance_condition(),
        AbilityCondition::DefenderIsNpcHostile,
        AbilityCondition::Or(vec![
            AbilityCondition::CombatBattleTypeAny(vec![2, 5, 6]),
            polaron_squadron_condition(true),
        ]),
        fkr_defender_condition(),
    ]);
    record
        .bonuses
        .iter()
        .filter_map(|bonus| {
            let curve = bonus.rank_curve.as_ref()?;
            let value =
                forbidden_tech_bonus_value_for_imported_entry(bonus, record, equipped, false);
            if !value.is_finite() || value <= 0.0 {
                return None;
            }
            let (name, effect) = match (bonus.stat.as_str(), curve.buff_id) {
                ("infusion_capacitors", INFUSION_MODULATOR_CAPACITORS_BUFF_ID) => (
                    "[PRO] Infusion Modulator: Infusion Capacitors",
                    AbilityEffect::InfusionCapacitors(value),
                ),
                ("weapon_damage", INFUSION_MODULATOR_WEAPON_DAMAGE_BUFF_ID) => (
                    "[PRO] Infusion Modulator: Weapon Damage",
                    AbilityEffect::AttackMultiplier(value),
                ),
                ("crit_damage", INFUSION_MODULATOR_CRIT_DAMAGE_BUFF_ID) => (
                    "[PRO] Infusion Modulator: Critical Damage",
                    AbilityEffect::BaseCritDamageBonus(value),
                ),
                _ => return None,
            };
            Some(CrewSeatContext {
                seat: CrewSeat::Ship,
                ability: Ability {
                    weapon_scope: Default::default(),
                    name: name.to_owned(),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect,
                    condition: Some(gate.clone()),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            })
        })
        .collect()
}

/// Enaran Execution Post (chaos tech): Isolytic Damage for Gorn Eviscerator vs Gorn Hunters
/// (T1+) and RoundStart Burning for 2 rounds vs Hostiles/Armadas when Tal is not on bridge (T1+).
/// Uses exact upstream 60-level rank curves; never flat-merged.
pub fn enaran_execution_post_chaos_tech_seats(
    imported: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
) -> Vec<CrewSeatContext> {
    if !effective_fids.contains(&ENARAN_EXECUTION_POST_CHAOS_TECH_FID) {
        return Vec::new();
    }
    let Some(record) = catalog
        .items
        .iter()
        .find(|row| row.fid == Some(ENARAN_EXECUTION_POST_CHAOS_TECH_FID))
    else {
        return Vec::new();
    };
    let equipped = imported
        .iter()
        .rev()
        .find(|row| row.fid == ENARAN_EXECUTION_POST_CHAOS_TECH_FID);
    record
        .bonuses
        .iter()
        .filter_map(|bonus| {
            let curve = bonus.rank_curve.as_ref()?;
            let value =
                forbidden_tech_bonus_value_for_imported_entry(bonus, record, equipped, false);
            if !value.is_finite() || value <= 0.0 {
                return None;
            }
            let (name, timing, effect, condition) = match (bonus.stat.as_str(), curve.buff_id) {
                ("isolytic_damage", ENARAN_EXECUTION_POST_ISOLYTIC_DAMAGE_BUFF_ID) => (
                    "Enaran Execution Post: Isolytic Damage",
                    TimingWindow::CombatBegin,
                    AbilityEffect::IsolyticDamageBonus(value),
                    AbilityCondition::And(vec![
                        AbilityCondition::AttackerShipIdIs(GORN_EVISCERATOR_SHIP_ID.to_string()),
                        AbilityCondition::DefenderHullFactionIdIs(GORN_HUNTER_FACTION_ID),
                    ]),
                ),
                ("burning_chance", ENARAN_EXECUTION_POST_BURNING_BUFF_ID) if value <= 1.0 => (
                    "Enaran Execution Post: Burning",
                    TimingWindow::RoundStart,
                    AbilityEffect::Burning {
                        chance: value,
                        duration_rounds: 2,
                    },
                    AbilityCondition::And(vec![
                        AbilityCondition::AttackerOfficerTalNotOnBridge,
                        AbilityCondition::Or(vec![
                            AbilityCondition::DefenderIsNpcHostile,
                            AbilityCondition::EngagementIncludes(EnemyType::GroupArmadas),
                            AbilityCondition::EngagementIncludes(EnemyType::SoloArmadas),
                            AbilityCondition::EngagementIncludes(EnemyType::OutpostArmadas),
                        ]),
                    ]),
                ),
                _ => return None,
            };
            Some(CrewSeatContext {
                seat: CrewSeat::Ship,
                ability: Ability {
                    weapon_scope: Default::default(),
                    name: name.to_owned(),
                    class: AbilityClass::ShipAbility,
                    timing,
                    boostable: false,
                    effect,
                    condition: Some(condition),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            })
        })
        .collect()
}

fn torpedo_family_hostile_accuracy_fraction_for_record(
    record: &crate::data::forbidden_chaos::ForbiddenChaosRecord,
    imported: Option<&ForbiddenTechEntry>,
    scale_by_level_tier: bool,
) -> Option<f64> {
    for bonus in &record.bonuses {
        if bonus.stat != "accuracy" {
            continue;
        }
        let v = forbidden_tech_bonus_value_for_imported_entry(
            bonus,
            record,
            imported,
            scale_by_level_tier,
        );
        if v.is_finite() && v > 0.0 {
            return Some(v);
        }
    }
    for bonus in &record.bonuses {
        if bonus.stat != "pierce" {
            continue;
        }
        let v = forbidden_tech_bonus_value_for_imported_entry(
            bonus,
            record,
            imported,
            scale_by_level_tier,
        );
        if v.is_finite() && v > 0.0 {
            return Some(v);
        }
    }
    None
}

/// Sum of catalog `hull_hp` bonuses for torpedo-family techs whose hull gate matches `ship_rec`.
/// Returns [`None`] when the ship is unknown so hull is not scaled unconditionally.
pub fn ship_class_gated_torpedo_family_hull_hp_bonus_sum_for_resolved_ship(
    imported_ft: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
    scale_by_level_tier: bool,
    ship_rec: Option<&ShipRecord>,
) -> Option<f64> {
    let sr = ship_rec?;
    let st = sr.ship_type();
    let by_fid: HashMap<i64, &crate::data::forbidden_chaos::ForbiddenChaosRecord> = catalog
        .items
        .iter()
        .filter_map(|r| r.fid.map(|id| (id, r)))
        .collect();
    let imported_by_fid: HashMap<i64, &ForbiddenTechEntry> =
        imported_ft.iter().map(|e| (e.fid, e)).collect();
    let mut seen: HashSet<i64> = HashSet::new();
    let mut sum = 0.0_f64;
    for &fid in effective_fids {
        if !seen.insert(fid) {
            continue;
        }
        if ship_class_gated_torpedo_family_attacker_ship_type(fid) != Some(st) {
            continue;
        }
        let Some(record) = by_fid.get(&fid).copied() else {
            continue;
        };
        let imported = imported_by_fid.get(&fid).copied();
        for bonus in &record.bonuses {
            if bonus.stat != "hull_hp" {
                continue;
            }
            let v = forbidden_tech_bonus_value_for_imported_entry(
                bonus,
                record,
                imported,
                scale_by_level_tier,
            );
            if v.is_finite() && v > 0.0 {
                sum += v;
            }
        }
    }
    (sum.is_finite() && sum > 0.0).then_some(sum)
}

/// Additive shield deflection for the player combatant; scenario applies vs hostiles only.
pub fn ship_class_gated_torpedo_family_hostile_shield_mitigation_sum_for_resolved_ship(
    imported_ft: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
    scale_by_level_tier: bool,
    ship_rec: Option<&ShipRecord>,
) -> Option<f64> {
    let sr = ship_rec?;
    let st = sr.ship_type();
    let by_fid: HashMap<i64, &crate::data::forbidden_chaos::ForbiddenChaosRecord> = catalog
        .items
        .iter()
        .filter_map(|r| r.fid.map(|id| (id, r)))
        .collect();
    let imported_by_fid: HashMap<i64, &ForbiddenTechEntry> =
        imported_ft.iter().map(|e| (e.fid, e)).collect();
    let mut seen: HashSet<i64> = HashSet::new();
    let mut sum = 0.0_f64;
    for &fid in effective_fids {
        if !seen.insert(fid) {
            continue;
        }
        if ship_class_gated_torpedo_family_attacker_ship_type(fid) != Some(st) {
            continue;
        }
        let Some(record) = by_fid.get(&fid).copied() else {
            continue;
        };
        let imported = imported_by_fid.get(&fid).copied();
        for bonus in &record.bonuses {
            if bonus.stat != "shield_mitigation" {
                continue;
            }
            let v = forbidden_tech_bonus_value_for_imported_entry(
                bonus,
                record,
                imported,
                scale_by_level_tier,
            );
            if v.is_finite() && v > 0.0 {
                sum += v;
            }
        }
    }
    (sum.is_finite() && sum > 0.0).then_some(sum)
}

/// Sum of catalog hostile-accuracy fractions (`accuracy` row, else `pierce`) for matching-hull family techs.
/// Profile layer uses [`apply_profile_accuracy_to_attacker_stats`].
pub fn ship_class_gated_torpedo_family_hostile_accuracy_sum_for_resolved_ship(
    imported_ft: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
    scale_by_level_tier: bool,
    ship_rec: Option<&ShipRecord>,
) -> Option<f64> {
    let sr = ship_rec?;
    let st = sr.ship_type();
    let by_fid: HashMap<i64, &crate::data::forbidden_chaos::ForbiddenChaosRecord> = catalog
        .items
        .iter()
        .filter_map(|r| r.fid.map(|id| (id, r)))
        .collect();
    let imported_by_fid: HashMap<i64, &ForbiddenTechEntry> =
        imported_ft.iter().map(|e| (e.fid, e)).collect();
    let mut seen: HashSet<i64> = HashSet::new();
    let mut sum = 0.0_f64;
    for &fid in effective_fids {
        if !seen.insert(fid) {
            continue;
        }
        if ship_class_gated_torpedo_family_attacker_ship_type(fid) != Some(st) {
            continue;
        }
        let Some(record) = by_fid.get(&fid).copied() else {
            continue;
        };
        let imported = imported_by_fid.get(&fid).copied();
        if let Some(a) = torpedo_family_hostile_accuracy_fraction_for_record(
            record,
            imported,
            scale_by_level_tier,
        ) {
            sum += a;
        }
    }
    (sum.is_finite() && sum > 0.0).then_some(sum)
}

/// Per equipped family fid: armor+dodge (return-fire mitigation), pierce, weapon damage — gated on hull class + hostile.
/// Shield mitigation and hull are applied in [`crate::optimizer::monte_carlo::scenario`].
pub fn ship_class_gated_torpedo_family_derived_seats(
    imported_ft: &[ForbiddenTechEntry],
    effective_fids: &[i64],
    catalog: &ForbiddenChaosList,
    scale_by_level_tier: bool,
) -> Vec<CrewSeatContext> {
    let by_fid: HashMap<i64, &crate::data::forbidden_chaos::ForbiddenChaosRecord> = catalog
        .items
        .iter()
        .filter_map(|r| r.fid.map(|id| (id, r)))
        .collect();
    let imported_by_fid: HashMap<i64, &ForbiddenTechEntry> =
        imported_ft.iter().map(|e| (e.fid, e)).collect();
    let mut seen: HashSet<i64> = HashSet::new();
    let mut out: Vec<CrewSeatContext> = Vec::new();
    for &fid in effective_fids {
        if !seen.insert(fid) {
            continue;
        }
        let Some(ship_gate) = ship_class_gated_torpedo_family_attacker_ship_type(fid) else {
            continue;
        };
        let Some(record) = by_fid.get(&fid).copied() else {
            continue;
        };
        let imported = imported_by_fid.get(&fid).copied();
        let mut armor = 0.0_f64;
        let mut dodge = 0.0_f64;
        let mut pierce: Option<f64> = None;
        let mut weapon_damage: Option<f64> = None;
        for bonus in &record.bonuses {
            let v = forbidden_tech_bonus_value_for_imported_entry(
                bonus,
                record,
                imported,
                scale_by_level_tier,
            );
            if !v.is_finite() || v == 0.0 {
                continue;
            }
            match bonus.stat.as_str() {
                "armor" => armor = v,
                "dodge" => dodge = v,
                "pierce" => pierce = Some(v),
                "weapon_damage" => weapon_damage = Some(v),
                _ => {}
            }
        }
        let gated = AbilityCondition::And(vec![
            AbilityCondition::AttackerShipTypeIs(ship_gate),
            AbilityCondition::DefenderIsNpcHostile,
        ]);
        let mitigation_packed = armor + dodge;
        if mitigation_packed.is_finite() && mitigation_packed > 0.0 {
            out.push(CrewSeatContext {
                seat: CrewSeat::Ship,
                ability: Ability {
                    weapon_scope: Default::default(),
                    name: format!(
                        "forbidden_tech_ship_class_torpedo_family_{fid}_armor_dodge_return_fire"
                    ),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: AbilityEffect::MitigationAdditive(mitigation_packed),
                    condition: Some(gated.clone()),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            });
        }
        if let Some(p) = pierce {
            if p.is_finite() && p > 0.0 {
                out.push(CrewSeatContext {
                    seat: CrewSeat::Ship,
                    ability: Ability {
                        weapon_scope: Default::default(),
                        name: format!("forbidden_tech_ship_class_torpedo_family_{fid}_pierce"),
                        class: AbilityClass::ShipAbility,
                        timing: TimingWindow::CombatBegin,
                        boostable: false,
                        effect: AbilityEffect::PierceBonus(p),
                        condition: Some(gated.clone()),
                    },
                    boosted: false,
                    officer_id: None,
                    contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
                });
            }
        }
        if let Some(wd) = weapon_damage {
            if wd.is_finite() && wd > 0.0 {
                out.push(CrewSeatContext {
                    seat: CrewSeat::Ship,
                    ability: Ability {
                        weapon_scope: Default::default(),
                        name: format!(
                            "forbidden_tech_ship_class_torpedo_family_{fid}_weapon_damage"
                        ),
                        class: AbilityClass::ShipAbility,
                        timing: TimingWindow::AttackPhase,
                        boostable: false,
                        effect: AbilityEffect::AttackMultiplier(wd),
                        condition: Some(gated),
                    },
                    boosted: false,
                    officer_id: None,
                    contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::forbidden_chaos::{BonusEntry, ForbiddenChaosList, ForbiddenChaosRecord};
    use crate::data::import::ForbiddenTechEntry;
    use crate::data::profile::{merge_tech_fids_into_profile_with_level_tier, PlayerProfile};
    use crate::data::ship::ShipRecord;

    #[test]
    fn forbidden_tech_bonus_combat_route_classifies_known_fids() {
        use ForbiddenTechBonusCombatRoute as R;

        assert_eq!(
            forbidden_tech_bonus_combat_route(BORG_ALCOVE_FORBIDDEN_TECH_FID, "crit_chance"),
            Some(R::TimedSeat)
        );
        assert_eq!(
            forbidden_tech_bonus_combat_route(
                BORG_OPERATING_TABLE_FORBIDDEN_TECH_FID,
                "hostile_crit_damage_reduction"
            ),
            Some(R::TimedSeat)
        );
        assert_eq!(
            forbidden_tech_bonus_combat_route(
                QUANTUM_SLIPSTREAM_FORBIDDEN_TECH_FID,
                "shield_mitigation"
            ),
            Some(R::TimedSeat)
        );
        assert_eq!(
            forbidden_tech_bonus_combat_route(S31_TORPEDO_PODS_FORBIDDEN_TECH_FID, "weapon_damage"),
            Some(R::TimedSeat)
        );
        assert_eq!(
            forbidden_tech_bonus_combat_route(S31_TORPEDO_PODS_FORBIDDEN_TECH_FID, "hull_hp"),
            Some(R::HullOrAccuracyScalar)
        );
        assert_eq!(
            forbidden_tech_bonus_combat_route(999_999_999, "weapon_damage"),
            Some(R::ProfileFlat)
        );
        assert_eq!(
            forbidden_tech_bonus_combat_route(BORG_ALCOVE_FORBIDDEN_TECH_FID, "weapon_damage"),
            None
        );
    }

    #[test]
    fn borg_alcove_skips_flat_profile_and_exposes_hull_fraction_and_crit_seats() {
        let catalog = ForbiddenChaosList {
            source: None,
            last_updated: None,
            items: vec![ForbiddenChaosRecord {
                fid: Some(super::BORG_ALCOVE_FORBIDDEN_TECH_FID),
                name: "Borg Alcove".into(),
                tech_type: "forbidden".into(),
                tier: Some(12),
                bonuses: vec![
                    BonusEntry {
                        stat: "crit_chance".into(),
                        value: 0.2,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "hull_hp".into(),
                        value: 0.12,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "crit_damage".into(),
                        value: 0.85,
                        operator: "add".into(),
                        ..Default::default()
                    },
                ],
            }],
        };
        let imported = vec![ForbiddenTechEntry {
            fid: super::BORG_ALCOVE_FORBIDDEN_TECH_FID,
            tier: 12,
            level: 60,
            shard_count: 0,
        }];
        let effective = vec![super::BORG_ALCOVE_FORBIDDEN_TECH_FID];

        let mut profile = PlayerProfile::default();
        merge_tech_fids_into_profile_with_level_tier(
            &mut profile,
            &effective,
            &imported,
            &catalog,
            false,
        );
        assert!(!profile.bonuses.contains_key("crit_chance"));
        assert!(!profile.bonuses.contains_key("hull_hp"));
        assert!(!profile.bonuses.contains_key("crit_damage"));

        let seats = super::forbidden_tech_derived_attack_phase_seats(
            &imported, &effective, &catalog, false,
        );
        assert_eq!(seats.len(), 2);

        let hull =
            super::borg_alcove_hull_hp_bonus_fraction(&imported, &effective, &catalog, false);
        assert!((hull.unwrap() - 0.12).abs() < 1e-12);
    }

    #[test]
    fn borg_operating_table_skips_flat_profile_and_emits_conqueror_gated_seats() {
        let catalog = ForbiddenChaosList {
            source: None,
            last_updated: None,
            items: vec![ForbiddenChaosRecord {
                fid: Some(super::BORG_OPERATING_TABLE_FORBIDDEN_TECH_FID),
                name: "Borg Operating Table".into(),
                tech_type: "forbidden".into(),
                tier: Some(12),
                bonuses: vec![
                    BonusEntry {
                        stat: "crit_damage".into(),
                        value: 1.0,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "apex_shred".into(),
                        value: 0.1,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "hostile_crit_damage_reduction".into(),
                        value: 0.05,
                        operator: "add".into(),
                        ..Default::default()
                    },
                ],
            }],
        };
        let imported = vec![ForbiddenTechEntry {
            fid: super::BORG_OPERATING_TABLE_FORBIDDEN_TECH_FID,
            tier: 12,
            level: 60,
            shard_count: 0,
        }];
        let effective = vec![super::BORG_OPERATING_TABLE_FORBIDDEN_TECH_FID];

        let mut profile = PlayerProfile::default();
        merge_tech_fids_into_profile_with_level_tier(
            &mut profile,
            &effective,
            &imported,
            &catalog,
            false,
        );
        assert!(!profile.bonuses.contains_key("crit_damage"));
        assert!(!profile.bonuses.contains_key("apex_shred"));

        let seats = super::borg_operating_table_forbidden_tech_seats(
            &imported, &effective, &catalog, false,
        );
        assert_eq!(seats.len(), 3);
        assert!(seats.iter().all(|s| s.ability.condition.is_some()));
    }

    #[test]
    fn quantum_slipstream_legacy_summaries_cannot_replace_native_rank_context() {
        let fid = super::QUANTUM_SLIPSTREAM_FORBIDDEN_TECH_FID;
        let catalog = ForbiddenChaosList {
            source: None,
            last_updated: None,
            items: vec![ForbiddenChaosRecord {
                fid: Some(fid),
                name: "Quantum Slipstream Drive".into(),
                tech_type: "forbidden".into(),
                tier: Some(12),
                bonuses: vec![
                    BonusEntry {
                        stat: "crit_chance".into(),
                        value: 0.16,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "shield_mitigation".into(),
                        value: 0.15,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "shield_hp".into(),
                        value: 0.195,
                        operator: "add".into(),
                        ..Default::default()
                    },
                ],
            }],
        };
        let imported = vec![ForbiddenTechEntry {
            fid,
            tier: 12,
            level: 60,
            shard_count: 0,
        }];
        let effective = vec![fid];

        let mut profile = PlayerProfile::default();
        merge_tech_fids_into_profile_with_level_tier(
            &mut profile,
            &effective,
            &imported,
            &catalog,
            false,
        );
        assert!(profile.bonuses.is_empty());

        let seats = super::quantum_slipstream_forbidden_tech_round_start_seats(
            &imported, &effective, &catalog, false,
        );
        assert!(
            seats.is_empty(),
            "no invented cap, three-round spread or fallback coefficient"
        );
    }

    #[test]
    fn quantum_slipstream_native_rank_preserves_crit_and_opponent_round_subtraction() {
        let catalog = crate::data::forbidden_chaos::load_forbidden_chaos(
            crate::data::forbidden_chaos::DEFAULT_FORBIDDEN_CHAOS_PATH,
        )
        .unwrap();
        let fid = super::QUANTUM_SLIPSTREAM_FORBIDDEN_TECH_FID;
        let imported = [ForbiddenTechEntry {
            fid,
            tier: 10,
            level: 49,
            shard_count: 0,
        }];
        let mut profile = PlayerProfile::default();
        merge_tech_fids_into_profile_with_level_tier(
            &mut profile,
            &[fid],
            &imported,
            &catalog,
            false,
        );
        assert_eq!(profile.bonuses.get("crit_chance"), Some(&0.18));
        assert_eq!(profile.bonuses.get("shield_hp"), Some(&19.5));
        assert!(!profile.bonuses.contains_key("shield_mitigation"));
        let seats = super::quantum_slipstream_forbidden_tech_round_start_seats(
            &imported,
            &[fid],
            &catalog,
            false,
        );
        assert_eq!(seats.len(), 1);
        assert_eq!(
            seats[0].ability.timing,
            crate::combat::TimingWindow::RoundStart
        );
        assert!(
            seats[0].ability.condition.is_none(),
            "native row has no NPC-only predicate"
        );
        match &seats[0].ability.effect {
            AbilityEffect::CumulativeOpponentShieldMitigationDebuff { per_round, cap } => {
                assert_eq!(*per_round, 0.17);
                assert_eq!(*cap, 1.0, "only engine shield-mitigation domain saturation");
            }
            _ => panic!("expected cumulative opponent shield mitigation debuff"),
        }
    }

    #[test]
    fn ship_class_torpedo_family_s31_skips_flat_profile_and_exposes_gated_seats_and_hull_fraction()
    {
        use crate::combat::AbilityCondition;
        use crate::combat::ShipType;

        let fid = super::S31_TORPEDO_PODS_FORBIDDEN_TECH_FID;
        let catalog = ForbiddenChaosList {
            source: None,
            last_updated: None,
            items: vec![ForbiddenChaosRecord {
                fid: Some(fid),
                name: "S31 Torpedo Pods".into(),
                tech_type: "forbidden".into(),
                tier: Some(12),
                bonuses: vec![
                    BonusEntry {
                        stat: "armor".into(),
                        value: 0.08,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "shield_mitigation".into(),
                        value: 0.08,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "dodge".into(),
                        value: 0.08,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "hull_hp".into(),
                        value: 0.12,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "pierce".into(),
                        value: 0.06,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "weapon_damage".into(),
                        value: 0.155,
                        operator: "add".into(),
                        ..Default::default()
                    },
                ],
            }],
        };
        let imported = vec![ForbiddenTechEntry {
            fid,
            tier: 12,
            level: 60,
            shard_count: 0,
        }];
        let effective = vec![fid];

        let mut profile = PlayerProfile::default();
        merge_tech_fids_into_profile_with_level_tier(
            &mut profile,
            &effective,
            &imported,
            &catalog,
            false,
        );
        assert!(profile.bonuses.is_empty());

        assert!(
            super::ship_class_gated_torpedo_family_hull_hp_bonus_sum_for_resolved_ship(
                &imported, &effective, &catalog, false, None,
            )
            .is_none()
        );

        let ship_bb = ShipRecord {
            id: "t".into(),
            ship_name: "T".into(),
            ship_class: "battleship".into(),
            faction: None,
            armor_piercing: 0.0,
            shield_piercing: 0.0,
            accuracy: 100.0,
            armor: 0.0,
            shield_deflection: 0.0,
            dodge: 0.0,
            attack: 1.0,
            crit_chance: 0.0,
            crit_damage: 1.0,
            hull_health: 1000.0,
            shield_health: 0.0,
            shield_mitigation: None,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            weapons: None,
            abilities: None,
            ..Default::default()
        };
        let hull = super::ship_class_gated_torpedo_family_hull_hp_bonus_sum_for_resolved_ship(
            &imported,
            &effective,
            &catalog,
            false,
            Some(&ship_bb),
        );
        assert!((hull.unwrap() - 0.12).abs() < 1e-12);
        let sm =
            super::ship_class_gated_torpedo_family_hostile_shield_mitigation_sum_for_resolved_ship(
                &imported,
                &effective,
                &catalog,
                false,
                Some(&ship_bb),
            );
        assert!((sm.unwrap() - 0.08).abs() < 1e-12);
        let acc = super::ship_class_gated_torpedo_family_hostile_accuracy_sum_for_resolved_ship(
            &imported,
            &effective,
            &catalog,
            false,
            Some(&ship_bb),
        );
        assert!((acc.unwrap() - 0.06).abs() < 1e-12);

        let seats = super::ship_class_gated_torpedo_family_derived_seats(
            &imported, &effective, &catalog, false,
        );
        assert_eq!(seats.len(), 3);
        let expected_gate = AbilityCondition::And(vec![
            AbilityCondition::AttackerShipTypeIs(ShipType::Battleship),
            AbilityCondition::DefenderIsNpcHostile,
        ]);
        for s in &seats {
            assert_eq!(s.ability.condition.as_ref(), Some(&expected_gate));
        }
    }

    #[test]
    fn ship_class_torpedo_family_control_seeker_matches_explorer_hull_only() {
        let fid = super::CONTROL_SEEKER_PROBES_FORBIDDEN_TECH_FID;
        let catalog = ForbiddenChaosList {
            source: None,
            last_updated: None,
            items: vec![ForbiddenChaosRecord {
                fid: Some(fid),
                name: "Control Seeker Probes".into(),
                tech_type: "forbidden".into(),
                tier: Some(12),
                bonuses: vec![
                    BonusEntry {
                        stat: "hull_hp".into(),
                        value: 0.12,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "shield_mitigation".into(),
                        value: 0.08,
                        operator: "add".into(),
                        ..Default::default()
                    },
                    BonusEntry {
                        stat: "accuracy".into(),
                        value: 0.06,
                        operator: "add".into(),
                        ..Default::default()
                    },
                ],
            }],
        };
        let imported = vec![ForbiddenTechEntry {
            fid,
            tier: 12,
            level: 60,
            shard_count: 0,
        }];
        let effective = vec![fid];

        let ship_explorer = ShipRecord {
            id: "e".into(),
            ship_name: "E".into(),
            ship_class: "explorer".into(),
            faction: None,
            armor_piercing: 0.0,
            shield_piercing: 0.0,
            accuracy: 100.0,
            armor: 0.0,
            shield_deflection: 0.0,
            dodge: 0.0,
            attack: 1.0,
            crit_chance: 0.0,
            crit_damage: 1.0,
            hull_health: 1000.0,
            shield_health: 0.0,
            shield_mitigation: None,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            weapons: None,
            abilities: None,
            ..Default::default()
        };
        let ship_bb = ShipRecord {
            id: "b".into(),
            ship_name: "B".into(),
            ship_class: "battleship".into(),
            faction: None,
            armor_piercing: 0.0,
            shield_piercing: 0.0,
            accuracy: 100.0,
            armor: 0.0,
            shield_deflection: 0.0,
            dodge: 0.0,
            attack: 1.0,
            crit_chance: 0.0,
            crit_damage: 1.0,
            hull_health: 1000.0,
            shield_health: 0.0,
            shield_mitigation: None,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            weapons: None,
            abilities: None,
            ..Default::default()
        };

        let h_ex = super::ship_class_gated_torpedo_family_hull_hp_bonus_sum_for_resolved_ship(
            &imported,
            &effective,
            &catalog,
            false,
            Some(&ship_explorer),
        );
        assert!((h_ex.unwrap() - 0.12).abs() < 1e-12);
        assert!(
            super::ship_class_gated_torpedo_family_hull_hp_bonus_sum_for_resolved_ship(
                &imported,
                &effective,
                &catalog,
                false,
                Some(&ship_bb),
            )
            .is_none()
        );
    }

    #[test]
    fn enaran_execution_post_uses_rank_curve_and_gorn_gates_without_flat_leak() {
        let catalog = crate::data::forbidden_chaos::load_forbidden_chaos(
            crate::data::forbidden_chaos::DEFAULT_FORBIDDEN_CHAOS_PATH,
        )
        .expect("forbidden_chaos_tech catalog must load");
        let fid = super::ENARAN_EXECUTION_POST_CHAOS_TECH_FID;
        assert!(super::skips_entire_flat_merge(fid));

        // Tier 12 Level 59 matches live L60 Acrocanth battlelogs:
        // +90.0 Isolytic Damage (Gorn Eviscerator vs Gorn Hunters) and 0.85 2-round Burning.
        let imported = vec![ForbiddenTechEntry {
            fid,
            tier: 12,
            level: 59,
            shard_count: 200,
        }];
        let effective = vec![fid];

        // Flat profile merge must stay empty so Enaran never leaks to other ships/targets.
        let mut profile = crate::data::profile::PlayerProfile::default();
        crate::data::profile::merge_tech_fids_into_profile_with_level_tier(
            &mut profile,
            &effective,
            &imported,
            &catalog,
            false,
        );
        assert_eq!(profile.bonuses.get("isolytic_damage"), None);

        let seats = super::enaran_execution_post_chaos_tech_seats(&imported, &effective, &catalog);
        assert_eq!(seats.len(), 2);

        let iso_seat = seats
            .iter()
            .find(|s| matches!(s.ability.effect, AbilityEffect::IsolyticDamageBonus(_)))
            .expect("isolytic damage seat");
        assert_eq!(iso_seat.ability.timing, TimingWindow::CombatBegin);
        assert!(matches!(
            iso_seat.ability.effect,
            AbilityEffect::IsolyticDamageBonus(v) if (v - 90.0).abs() < 1e-12
        ));
        assert_eq!(
            iso_seat.ability.condition,
            Some(AbilityCondition::And(vec![
                AbilityCondition::AttackerShipIdIs(super::GORN_EVISCERATOR_SHIP_ID.to_string()),
                AbilityCondition::DefenderHullFactionIdIs(super::GORN_HUNTER_FACTION_ID),
            ]))
        );

        let burn_seat = seats
            .iter()
            .find(|s| matches!(s.ability.effect, AbilityEffect::Burning { .. }))
            .expect("burning seat");
        assert_eq!(burn_seat.ability.timing, TimingWindow::RoundStart);
        assert!(matches!(
            burn_seat.ability.effect,
            AbilityEffect::Burning {
                chance,
                duration_rounds: 2
            } if (chance - 0.85).abs() < 1e-12
        ));
        assert!(matches!(
            burn_seat.ability.condition,
            Some(AbilityCondition::And(ref parts))
                if parts.first() == Some(&AbilityCondition::AttackerOfficerTalNotOnBridge)
        ));
    }

    #[test]
    fn corrupted_cybernetic_implant_gates_hull_at_tier3_and_skips_station_only_stats() {
        let catalog = crate::data::forbidden_chaos::load_forbidden_chaos(
            crate::data::forbidden_chaos::DEFAULT_FORBIDDEN_CHAOS_PATH,
        )
        .expect("forbidden_chaos_tech catalog must load");
        let fid = super::CORRUPTED_CYBERNETIC_IMPLANT_FORBIDDEN_TECH_FID;
        let effective = vec![fid];

        // Tier 2 Level 10: Hull HP (Tier 3+) is 0; station-only iso/weapon_damage are skipped.
        let t2_imported = vec![ForbiddenTechEntry {
            fid,
            tier: 2,
            level: 10,
            shard_count: 150,
        }];
        let mut t2_profile = crate::data::profile::PlayerProfile::default();
        crate::data::profile::merge_tech_fids_into_profile_with_level_tier(
            &mut t2_profile,
            &effective,
            &t2_imported,
            &catalog,
            false,
        );
        assert_eq!(
            t2_profile.bonuses.get("hull_hp").copied().unwrap_or(0.0),
            0.0
        );
        assert_eq!(t2_profile.bonuses.get("isolytic_damage"), None);
        assert_eq!(t2_profile.bonuses.get("weapon_damage"), None);

        // Tier 3 Level 10: Hull HP unlocks at 1.5; station-only iso/weapon_damage remain skipped.
        let t3_imported = vec![ForbiddenTechEntry {
            fid,
            tier: 3,
            level: 10,
            shard_count: 150,
        }];
        let mut t3_profile = crate::data::profile::PlayerProfile::default();
        crate::data::profile::merge_tech_fids_into_profile_with_level_tier(
            &mut t3_profile,
            &effective,
            &t3_imported,
            &catalog,
            false,
        );
        assert!((t3_profile.bonuses.get("hull_hp").copied().unwrap_or(0.0) - 1.5).abs() < 1e-12);
        assert_eq!(t3_profile.bonuses.get("isolytic_damage"), None);
        assert_eq!(t3_profile.bonuses.get("weapon_damage"), None);
    }
}
