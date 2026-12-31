//! Farming loot & cargo capacity evaluation for chain-grind (`max_expected_loot`) and
//! single-fight (`loot_per_hull` and `loot_per_kill`) objectives.
//!
//! Combines hostile drops with applicable officer, ship and research rewards.
//! Cargo capacity includes the installed bay, flat tier additions and eligible
//! account and officer bonuses.

mod revenant;
mod splicers;
pub(crate) use revenant::{
    catalog_digest as revenant_armada_catalog_digest, resolve_armada_pillager_bonus,
    RevenantLootBonuses,
};
pub(crate) use splicers::SplicerBonuses;

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::combat::{EnemyType, OpponentFactionTag, ShipType};
use crate::data::hostile::HostileRecord;
use crate::data::hostile_loca::{is_basic_currency_name, is_faction_point_resource};
use crate::data::officer::{normalize_officer_lookup_key, Officer, OfficerAbility};
use crate::lcars::ResolveOptions;
use crate::optimizer::crew_generator::CrewCandidate;
use crate::optimizer::monte_carlo::crew_resolution::split_name_and_tier;
use crate::optimizer::monte_carlo::scenario::SharedScenarioData;

/// Expected farming loot metrics attached to [`crate::optimizer::chain::ChainSimulationSummary`]
/// when the hostile carries positive drops and `max_expected_loot` is active (or whenever loot
/// accounting is evaluated for a farming chain).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ChainLootSummary {
    /// Upstream resource id for the named primary farming drop (e.g. `103783761` = Tech Module).
    pub resource_id: u64,
    /// Human-readable name of the primary farming resource (e.g. `"Tech Module"`).
    pub resource_name: String,
    /// Mean expected quantity of `resource_name` collected across the chain (capped by cargo hold).
    pub expected_loot_mean: f64,
    /// Lower 95% confidence bound on `expected_loot_mean`.
    pub expected_loot_ci_low: f64,
    /// Upper 95% confidence bound on `expected_loot_mean`.
    pub expected_loot_ci_high: f64,
    /// Mean unbuffed drop per single hostile kill (`(min + max) / 2`).
    pub base_drop_per_kill: f64,
    /// One plus the sum of applicable officer, ship and research loot bonuses.
    pub loot_multiplier: f64,
    /// Effective hold after tier, account and officer cargo bonuses (`None` when ship
    /// cargo data is unavailable, in which case drops are uncapped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cargo_capacity: Option<f64>,
    /// True when uncapped `kills_target` drops exceed `cargo_capacity`.
    pub cargo_capped: bool,
    /// Sources of the loot and cargo bonuses for this crew.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loot_sources: Vec<String>,
}

/// Regularization floor when ship cargo capacity is unavailable (caps repair-efficiency
/// extrapolation at 100 kills/hull so 0-hull-damage noise cannot divide by zero).
pub const LOOT_PER_HULL_REPAIR_EPS: f64 = 0.01;
const MAX_REPORTED_KILLS_PER_HULL: f64 = 1.0 / LOOT_PER_HULL_REPAIR_EPS;

/// Single-fight effective loot per trip/hull summary attached when `objective == loot_per_hull`.
///
/// Uses the Renewal-Reward ratio `U = (win_rate * loot_per_kill) / (1 - avg_hull_remaining)`
/// smoothly capped by effective primary cargo capacity `C_eff`:
/// `V_trip = U * (1 - exp(-C_eff / U))` (limit `C_eff` as hull loss -> 0, limit `U` when
/// `U << C_eff`). When ship cargo capacity is unavailable, falls back to regularized
/// repair efficiency `V_repair = (win_rate * loot_per_kill) / (1 - avg_hull_remaining + eps)`.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LootPerHullSummary {
    /// Upstream resource id for the named primary farming drop, when the hostile carries drops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<u64>,
    /// Human-readable name of the primary farming resource (e.g. `"Tech Module"`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_name: Option<String>,
    /// Expected effective primary loot per trip/hull (`V_trip` when cargo-capped, `V_repair` otherwise).
    pub expected_loot_per_hull: f64,
    /// Lower 95% confidence bound on `expected_loot_per_hull`.
    pub expected_loot_per_hull_ci_low: f64,
    /// Upper 95% confidence bound on `expected_loot_per_hull`.
    pub expected_loot_per_hull_ci_high: f64,
    /// Crew-independent monotone normalized score (base cargo holds per trip when ship cargo
    /// capacity is known, or bounded `[0, 1)` score otherwise) used for ranking, racing, and MMR.
    pub normalized_score: f64,
    pub normalized_score_ci_low: f64,
    pub normalized_score_ci_high: f64,
    /// Expected clean hostile kills per full hull bar (`win_rate / (1 - avg_hull_remaining)`),
    /// capped at `1 / eps` when hull loss is near zero.
    pub expected_kills_per_hull: f64,
    /// Mean unbuffed drop per single hostile kill (`1.0` unitless when the hostile has no catalog drops).
    pub base_drop_per_kill: f64,
    /// One plus the sum of applicable officer, ship and research loot bonuses.
    pub loot_multiplier: f64,
    /// Effective hold after tier, account and officer cargo bonuses (`None` when unavailable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cargo_capacity: Option<f64>,
    /// True when uncapped expected loot per hull meets or exceeds effective primary cargo capacity.
    pub cargo_capped: bool,
    /// Sources of the loot and cargo bonuses for this crew.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loot_sources: Vec<String>,
}

/// Payout from one opportunity. A loss or stall consumes an attempt and pays zero.
/// Without catalog drops, quantities are multiples of one unbuffed drop.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LootPerKillSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_name: Option<String>,
    pub base_drop_per_kill: f64,
    /// One plus the sum of applicable officer, ship and research loot bonuses.
    pub loot_multiplier: f64,
    /// Expected primary resource on one successful kill after the cargo limit.
    pub loot_per_kill: f64,
    /// Win probability times loot per kill. The interval propagates win-rate uncertainty.
    pub expected_loot_per_attempt: f64,
    pub expected_loot_per_attempt_ci_low: f64,
    pub expected_loot_per_attempt_ci_high: f64,
    /// Effective hold after tier, account and officer cargo bonuses (`None` when unavailable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cargo_capacity: Option<f64>,
    pub cargo_capped: bool,
    /// Sources of the loot and cargo bonuses for this crew.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loot_sources: Vec<String>,
}

/// Precomputed per-crew farming loot parameters for a scenario.
#[derive(Debug, Clone)]
pub struct CrewLootProfile {
    pub resource_id: u64,
    pub resource_name: String,
    pub has_catalog_drop: bool,
    pub primary_base_per_kill: f64,
    pub other_base_per_kill: f64,
    pub primary_loot_multiplier: f64,
    pub other_loot_multiplier: f64,
    pub base_cargo_capacity: Option<f64>,
    pub effective_cargo_capacity: Option<f64>,
    pub loot_sources: Vec<String>,
}

impl CrewLootProfile {
    pub(crate) fn per_kill_summary(&self, win: f64, low: f64, high: f64) -> LootPerKillSummary {
        let payout = self.primary_loot_for_kills(1);
        LootPerKillSummary {
            resource_id: self.has_catalog_drop.then_some(self.resource_id),
            resource_name: self.has_catalog_drop.then(|| self.resource_name.clone()),
            base_drop_per_kill: self.primary_base_per_kill,
            loot_multiplier: self.primary_loot_multiplier,
            loot_per_kill: payout,
            expected_loot_per_attempt: win * payout,
            expected_loot_per_attempt_ci_low: low * payout,
            expected_loot_per_attempt_ci_high: high * payout,
            cargo_capacity: self.effective_cargo_capacity,
            cargo_capped: self.is_cargo_capped_at_target(1),
            loot_sources: self.loot_sources.clone(),
        }
    }

    /// Expected primary resource quantity collected after `kills` clean hostile kills, enforcing
    /// total cargo capacity across all positive drops from this hostile.
    pub fn primary_loot_for_kills(&self, kills: u32) -> f64 {
        if kills == 0 || self.primary_base_per_kill <= 0.0 {
            return 0.0;
        }
        let k = f64::from(kills);
        let primary_uncapped = k * self.primary_base_per_kill * self.primary_loot_multiplier;
        let other_uncapped = k * self.other_base_per_kill * self.other_loot_multiplier;
        let total_uncapped = primary_uncapped + other_uncapped;
        if let Some(cap) = self.effective_cargo_capacity.filter(|&c| c > 0.0) {
            if total_uncapped > cap && total_uncapped > 0.0 {
                return primary_uncapped * (cap / total_uncapped);
            }
        }
        primary_uncapped
    }

    /// True if `kills_target` kills would fill or exceed the effective cargo hold.
    pub fn is_cargo_capped_at_target(&self, kills_target: u32) -> bool {
        let Some(cap) = self.effective_cargo_capacity.filter(|&c| c > 0.0) else {
            return false;
        };
        let k = f64::from(kills_target.max(1));
        let total_uncapped = k * self.primary_base_per_kill * self.primary_loot_multiplier
            + k * self.other_base_per_kill * self.other_loot_multiplier;
        total_uncapped >= cap - 1e-6
    }
}

/// Resolve an officer from `officer_index` by normalized name or exact canonical id,
/// returning any explicit inline `(T#)` rank override carried on the slot label.
fn lookup_officer_with_tier<'a>(
    officer_index: &'a HashMap<String, Officer>,
    slot_value: &str,
) -> Option<(&'a Officer, Option<u8>)> {
    let (name_part, explicit_tier) = split_name_and_tier(slot_value);
    let trimmed = name_part.trim();
    if trimmed.is_empty() {
        return None;
    }
    let key = normalize_officer_lookup_key(trimmed);
    if let Some(off) = officer_index.get(&key) {
        return Some((off, explicit_tier));
    }
    officer_index
        .values()
        .find(|o| o.id.eq_ignore_ascii_case(trimmed))
        .map(|o| (o, explicit_tier))
}

fn officer_rank_1_based(officer: &Officer, explicit_tier: Option<u8>, opts: &ResolveOptions) -> u8 {
    if let Some(t) = explicit_tier {
        return t.clamp(1, 5);
    }
    if let Some(tiers) = opts.officer_tiers.as_ref() {
        if let Some(&t) = tiers
            .get(&officer.id)
            .or_else(|| tiers.get(&officer.name))
            .or_else(|| tiers.get(&normalize_officer_lookup_key(&officer.name)))
        {
            return t.clamp(1, 5);
        }
    }
    opts.tier.unwrap_or(1).clamp(1, 5)
}

/// Native captain curves store a base plus two class-dependent increments.
/// Index zero means no synergy, not a second copy of the base.
fn captain_synergy_value(
    shared: &SharedScenarioData,
    captain: &Officer,
    bridge: &[&Officer],
    ability: &OfficerAbility,
) -> Option<f64> {
    let base = *ability.value_by_rank.first()?;
    if !base.is_finite() {
        return None;
    }
    let identity = |officer: &Officer| {
        shared
            .lcars_data
            .as_ref()?
            .by_id
            .get(&officer.id)?
            .native_synergy
            .as_ref()
            .map(|s| s.identity)
    };
    let Some(cap) = identity(captain) else {
        return Some(base);
    };
    let seats = std::array::from_fn(|i| {
        let officer = *bridge.get(i)?;
        if officer.id == captain.id || (i == 1 && officer.id == bridge[0].id) {
            return None;
        }
        identity(officer)
    });
    let mut value = base;
    for i in crate::data::synergy::captain_synergy_indices(cap, seats) {
        if i != 0 {
            if let Some(&inc) = ability.value_by_rank.get(i) {
                if inc.is_finite() {
                    value += inc;
                }
            }
        }
    }
    Some(value)
}

fn rank_scaled_value(
    officer: &Officer,
    explicit_tier: Option<u8>,
    ability: &OfficerAbility,
    opts: &ResolveOptions,
) -> Option<f64> {
    if ability.value_by_rank.is_empty() {
        return None;
    }
    let rank = officer_rank_1_based(officer, explicit_tier, opts) as usize;
    let idx = rank.saturating_sub(1).min(ability.value_by_rank.len() - 1);
    let val = ability.value_by_rank[idx];
    (val.is_finite() && val > 0.0).then_some(val)
}

fn ship_condition_matches(condition: &str, ship_id: &str) -> bool {
    let ship = ship_id.trim().to_ascii_lowercase();
    match condition {
        "SelfHullFranklins" => ship == "uss_franklin" || ship == "uss_franklin_a",
        "SelfHullVoyager" => ship == "uss_voyager",
        "SelfHullNseaProtector" => ship == "nsea_protector",
        "SelfHullAmalgam" => ship == "amalgam",
        _ => false,
    }
}

/// Evaluate whether an officer loot/cargo ability's canonical conditions hold for this scenario.
/// Unknown or unsupported conditions fail closed (return false) per project accuracy policy.
fn loot_ability_conditions_match(
    conditions: &[String],
    ship_id: &str,
    defender_is_hostile: bool,
    defender_is_armada: bool,
) -> bool {
    for cond in conditions {
        let ok = match cond.as_str() {
            "EnemyHostile" => defender_is_hostile,
            "TargetNotArmada" | "TargetNotSoloArmada" => !defender_is_armada,
            "TargetIsArmada" => defender_is_armada,
            "SelfHullFranklins"
            | "SelfHullVoyager"
            | "SelfHullNseaProtector"
            | "SelfHullAmalgam" => ship_condition_matches(cond, ship_id),
            // Unknown / unsupported conditions (e.g. Origin Sector faction gate) fail closed.
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

fn hostile_is_hirogen_or_8472(hostile: &HostileRecord) -> bool {
    let name = hostile.hostile_name.to_ascii_lowercase();
    name.contains("hirogen") || name.contains("species 8472") || name.contains("8472")
}

/// True when the encounter draws from STFC's armada loot pool (`flag: 62` `ArmadaLoot`
/// officers — FCM Data, WOK Scotty, Geordi La Forge — and `Armada Pillager` `1058042623`,
/// which shares `flag: 62`; `HostileLoot` does not apply).
///
/// Matches `data/officers/eligibility_matrix.json`: Group/Solo/Outpost Armadas
/// (`ShipType::Armada`) and Invading Entities / Solo Squadrons (`EnemyType::InvadingEntities`,
/// e.g. Static/Charged Krenim Warships and Polaron Solo Squadrons), which resolve to
/// `ShipType::Survey` (non-Armada) for combat `TargetNotArmada` gates while still paying out
/// from the armada loot pool on victory.
fn defender_uses_armada_loot_pool(shared: &SharedScenarioData) -> bool {
    shared.defender_ship_type_for_combat() == ShipType::Armada
        || shared
            .engagement_enemy_types
            .contains(EnemyType::InvadingEntities)
}

/// Determine whether a canonical loot modifier applies to this hostile encounter and resource.
fn loot_modifier_applies(
    modifier: &str,
    hostile: &HostileRecord,
    defender_faction: OpponentFactionTag,
    uses_armada_loot_pool: bool,
    resource_name: &str,
) -> bool {
    let res_lower = resource_name.to_ascii_lowercase();
    match modifier {
        "CombatPveRewards" => true,
        "HostileLoot" => !uses_armada_loot_pool,
        "XindiHostileLoot" => defender_faction == OpponentFactionTag::Xindi,
        "ArmadaLoot" => uses_armada_loot_pool,
        "GornHostileVolatileLoot" => defender_faction == OpponentFactionTag::GornHuntingPack,
        "HirogenRelicAndBiotoxinLoot" => hostile_is_hirogen_or_8472(hostile),
        "ActianVenomAndNanoprobeLoot" => {
            matches!(
                defender_faction,
                OpponentFactionTag::Actian | OpponentFactionTag::Borg
            )
        }
        "TrelliumRewards" => defender_faction == OpponentFactionTag::MirrorUniverse,
        "WokAugmentAllLootRewards" => {
            defender_faction == OpponentFactionTag::Augment
                || (hostile.hostile_tag_mask()
                    & crate::combat::hostile_tags::HOSTILE_TAG_MASK_AUGMENT_EXILE)
                    != 0
        }
        "BrokenShipPartsLoot" => res_lower.contains("broken") && res_lower.contains("part"),
        "CombatParsteelReward" => res_lower == "parsteel",
        "CombatTritaniumReward" => res_lower == "tritanium",
        "CombatDilithiumReward" => res_lower == "dilithium",
        "PveChestLootMultiplierLimitedResources" => {
            res_lower.contains("xindi")
                || res_lower.contains("hirogen")
                || res_lower.contains("biotoxin")
                || res_lower.contains("trellium")
                || res_lower.contains("fatu-kray")
                || res_lower.contains("mycellium")
                || res_lower.contains("mycelium")
        }
        _ => false,
    }
}

/// Select the primary farming drop `(resource_id, resource_name, primary_mean, other_drops_mean)`
/// from a hostile's `resources[]` table. Returns `None` if the hostile drops no positive resources.
pub fn select_hostile_farming_drops(
    hostile: &HostileRecord,
    resource_names: &HashMap<u64, String>,
) -> Option<(u64, String, f64, f64)> {
    let mut drops: Vec<(u64, String, f64, bool)> = Vec::new();
    for drop in &hostile.resources {
        if is_faction_point_resource(drop.resource_id) {
            continue;
        }
        let lo = drop.min.max(0) as f64;
        let hi = drop.max.max(0) as f64;
        let mean = (lo + hi) * 0.5;
        if !mean.is_finite() || mean <= 0.0 {
            continue;
        }
        let name = resource_names
            .get(&drop.resource_id)
            .cloned()
            .unwrap_or_else(|| format!("Resource {}", drop.resource_id));
        let is_specialty = !is_basic_currency_name(&name);
        drops.push((drop.resource_id, name, mean, is_specialty));
    }
    if drops.is_empty() {
        return None;
    }

    let (best_idx, _) = drops.iter().enumerate().max_by(|(_, a), (_, b)| {
        a.3.cmp(&b.3)
            .then_with(|| a.2.total_cmp(&b.2))
            .then_with(|| b.0.cmp(&a.0))
    })?;
    let (primary_id, primary_name, primary_mean, _) = drops[best_idx].clone();
    let other_mean: f64 = drops
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != best_idx)
        .map(|(_, d)| d.2)
        .sum();
    Some((primary_id, primary_name, primary_mean, other_mean))
}

/// True when `ability` is a loot or cargo modifier that can actually contribute positive payout
/// against the scenario's target hostile and player ship (for `max_expected_loot` optimization).
pub(crate) fn ability_applies_to_scenario_loot(
    ability: &OfficerAbility,
    shared: &SharedScenarioData,
) -> bool {
    if !shared.defender_opponent.defender_is_npc_hostile() {
        return false;
    }
    let Some(hostile) = shared.hostile_rec.as_ref() else {
        return false;
    };
    let Some(modifier) = ability.modifier.as_deref() else {
        return false;
    };
    let defender_is_armada = shared.defender_ship_type_for_combat() == ShipType::Armada;
    let uses_armada_loot_pool = defender_uses_armada_loot_pool(shared);
    let ship_id = shared
        .ship_rec
        .as_ref()
        .map(|s| s.id.as_str())
        .unwrap_or(shared.ship.as_str());
    if !loot_ability_conditions_match(&ability.conditions, ship_id, true, defender_is_armada) {
        return false;
    }
    if modifier.eq_ignore_ascii_case("CargoCapacity") {
        return true;
    }
    let resource_name = select_hostile_farming_drops(hostile, shared.resource_names.as_ref())
        .map(|(_, name, _, _)| name)
        .unwrap_or_default();
    let defender_faction = hostile.opponent_faction_tag();
    loot_modifier_applies(
        modifier,
        hostile,
        defender_faction,
        uses_armada_loot_pool,
        &resource_name,
    )
}

/// Resolve the farming loot & cargo profile for one crew candidate against the shared scenario.
/// Returns `None` when the defender is not an NPC hostile or has no positive catalog drops.
pub(crate) fn resolve_crew_loot_profile(
    shared: &SharedScenarioData,
    candidate: &CrewCandidate,
) -> Option<CrewLootProfile> {
    if !shared.defender_opponent.defender_is_npc_hostile() {
        return None;
    }
    let hostile = shared.hostile_rec.as_ref()?;
    let (resource_id, resource_name, primary_base_per_kill, other_base_per_kill) =
        select_hostile_farming_drops(hostile, shared.resource_names.as_ref())?;

    let defender_faction = hostile.opponent_faction_tag();
    let defender_is_armada = shared.defender_ship_type_for_combat() == ShipType::Armada;
    let uses_armada_loot_pool = defender_uses_armada_loot_pool(shared);
    let ship_id = shared
        .ship_rec
        .as_ref()
        .map(|s| s.id.as_str())
        .unwrap_or(shared.ship.as_str());

    let captain_entry = lookup_officer_with_tier(&shared.officer_index, &candidate.captain);
    let bridge_entries: Vec<(&Officer, Option<u8>)> = candidate
        .bridge
        .iter()
        .filter_map(|s| lookup_officer_with_tier(&shared.officer_index, s))
        .collect();
    let bridge_offs: Vec<&Officer> = bridge_entries.iter().map(|(o, _)| *o).collect();
    let below_entries: Vec<(&Officer, Option<u8>)> = candidate
        .below_decks
        .iter()
        .filter_map(|s| lookup_officer_with_tier(&shared.officer_index, s))
        .collect();

    let mut cargo_bonus = 0.0_f64;
    let mut loot_sources = Vec::new();
    let (mut primary_loot_bonus, mut other_loot_bonus) = shared.splicer_bonuses.bonuses(
        hostile,
        resource_id,
        other_base_per_kill,
        &mut loot_sources,
    );
    let (rev_primary, rev_other) = shared.revenant_loot_bonuses.bonuses(
        hostile,
        resource_id,
        other_base_per_kill,
        &mut loot_sources,
    );
    primary_loot_bonus += rev_primary;
    other_loot_bonus += rev_other;
    let (primary, other) = super::transogen::loot_bonuses(
        shared.black_flag_bonus,
        hostile,
        resource_id,
        other_base_per_kill,
        &mut loot_sources,
    );
    primary_loot_bonus += primary;
    other_loot_bonus += other;
    if uses_armada_loot_pool && shared.armada_pillager_bonus > 0.0 {
        primary_loot_bonus += shared.armada_pillager_bonus;
        other_loot_bonus += shared.armada_pillager_bonus;
        loot_sources.push(format!(
            "Armada Pillager (+{}% armada loot)",
            (shared.armada_pillager_bonus * 100.0).round() as i64
        ));
    }

    // Helper to evaluate one seated officer's abilities for its active slot(s).
    let mut eval_officer =
        |off: &Officer, explicit_tier: Option<u8>, active_slots: &[&str], is_captain_seat: bool| {
            for ab in &off.abilities {
                let slot = ab.slot.as_str();
                if !active_slots.contains(&slot) {
                    continue;
                }
                let Some(modifier) = ab.modifier.as_deref() else {
                    continue;
                };
                if !loot_ability_conditions_match(&ab.conditions, ship_id, true, defender_is_armada)
                {
                    continue;
                }
                let val = if slot == "captain" && is_captain_seat {
                    captain_synergy_value(shared, off, &bridge_offs, ab)
                } else {
                    rank_scaled_value(off, explicit_tier, ab, &shared.resolve_options)
                };
                let Some(val) = val.filter(|&v| v.is_finite() && v > 0.0) else {
                    continue;
                };

                if modifier == "CargoCapacity" {
                    cargo_bonus += val;
                    loot_sources.push(format!(
                        "{} (+{}% cargo)",
                        off.name,
                        (val * 100.0).round() as i64
                    ));
                    continue;
                }

                if loot_modifier_applies(
                    modifier,
                    hostile,
                    defender_faction,
                    uses_armada_loot_pool,
                    &resource_name,
                ) {
                    primary_loot_bonus += val;
                    // General/faction loot multipliers also amplify secondary drops from the same hostile.
                    if !matches!(
                        modifier,
                        "BrokenShipPartsLoot"
                            | "CombatParsteelReward"
                            | "CombatTritaniumReward"
                            | "CombatDilithiumReward"
                            | "PveChestLootMultiplierLimitedResources"
                    ) {
                        other_loot_bonus += val;
                    }
                    loot_sources.push(format!(
                        "{} (+{}% loot)",
                        off.name,
                        (val * 100.0).round() as i64
                    ));
                }
            }
        };

    // Captain uses both captain maneuver (`captain`) and officer ability (`officer`).
    if let Some((cap, tier)) = captain_entry {
        eval_officer(cap, tier, &["captain", "officer"], true);
    }
    for &(br, tier) in &bridge_entries {
        eval_officer(br, tier, &["officer"], false);
    }
    for &(bd, tier) in &below_entries {
        eval_officer(bd, tier, &["below_decks"], false);
    }

    let base_cargo_capacity = shared.cargo_hold.map(|hold| hold.capacity(0.0));
    let effective_cargo_capacity = shared.cargo_hold.map(|hold| {
        if hold.account_bonus > 0.0 {
            loot_sources.push(format!(
                "Account (+{:.2}% cargo)",
                100.0 * hold.account_bonus
            ));
        }
        hold.capacity(cargo_bonus.max(0.0))
    });

    Some(CrewLootProfile {
        resource_id,
        resource_name,
        has_catalog_drop: true,
        primary_base_per_kill,
        other_base_per_kill,
        primary_loot_multiplier: 1.0 + primary_loot_bonus.max(0.0),
        other_loot_multiplier: 1.0 + other_loot_bonus.max(0.0),
        base_cargo_capacity,
        effective_cargo_capacity,
        loot_sources,
    })
}

/// Resolve a [`CrewLootProfile`] for the single-fight loot objectives.
///
/// Uses [`resolve_crew_loot_profile`] when the hostile has positive catalog drops; otherwise falls
/// back to a unit-drop (`1.0` per kill) profile that still evaluates applicable NPC hostile loot
/// modifiers (`CombatPveRewards`, `HostileLoot`, faction-specific loot) when available.
pub(crate) fn resolve_crew_loot_profile_for_objective(
    shared: &SharedScenarioData,
    candidate: &CrewCandidate,
) -> CrewLootProfile {
    if let Some(profile) = resolve_crew_loot_profile(shared, candidate) {
        return profile;
    }

    let mut primary_loot_bonus = 0.0_f64;
    let mut loot_sources: Vec<String> = Vec::new();

    if shared.defender_opponent.defender_is_npc_hostile() {
        let defender_is_armada = shared.defender_ship_type_for_combat() == ShipType::Armada;
        let uses_armada_loot_pool = defender_uses_armada_loot_pool(shared);
        if uses_armada_loot_pool && shared.armada_pillager_bonus > 0.0 {
            primary_loot_bonus += shared.armada_pillager_bonus;
            loot_sources.push(format!(
                "Armada Pillager (+{}% armada loot)",
                (shared.armada_pillager_bonus * 100.0).round() as i64
            ));
        }
        let defender_faction = shared.defender_faction_for_combat();
        let ship_id = shared
            .ship_rec
            .as_ref()
            .map(|s| s.id.as_str())
            .unwrap_or(shared.ship.as_str());

        let captain_entry = lookup_officer_with_tier(&shared.officer_index, &candidate.captain);
        let bridge_entries: Vec<(&Officer, Option<u8>)> = candidate
            .bridge
            .iter()
            .filter_map(|s| lookup_officer_with_tier(&shared.officer_index, s))
            .collect();
        let bridge_offs: Vec<&Officer> = bridge_entries.iter().map(|(o, _)| *o).collect();
        let below_entries: Vec<(&Officer, Option<u8>)> = candidate
            .below_decks
            .iter()
            .filter_map(|s| lookup_officer_with_tier(&shared.officer_index, s))
            .collect();

        let mut eval_officer = |off: &Officer,
                                explicit_tier: Option<u8>,
                                active_slots: &[&str],
                                is_captain_seat: bool| {
            for ab in &off.abilities {
                let slot = ab.slot.as_str();
                if !active_slots.contains(&slot) {
                    continue;
                }
                let Some(modifier) = ab.modifier.as_deref() else {
                    continue;
                };
                if !loot_ability_conditions_match(&ab.conditions, ship_id, true, defender_is_armada)
                {
                    continue;
                }
                let applies = match shared.hostile_rec.as_ref() {
                    Some(hostile) => loot_modifier_applies(
                        modifier,
                        hostile,
                        defender_faction,
                        uses_armada_loot_pool,
                        "",
                    ),
                    None => {
                        matches!(modifier, "CombatPveRewards")
                            || (modifier == "HostileLoot" && !uses_armada_loot_pool)
                            || (modifier == "ArmadaLoot" && uses_armada_loot_pool)
                    }
                };
                if !applies {
                    continue;
                }
                let val = if slot == "captain" && is_captain_seat {
                    captain_synergy_value(shared, off, &bridge_offs, ab)
                } else {
                    rank_scaled_value(off, explicit_tier, ab, &shared.resolve_options)
                };
                let Some(val) = val.filter(|&v| v.is_finite() && v > 0.0) else {
                    continue;
                };
                primary_loot_bonus += val;
                loot_sources.push(format!(
                    "{} (+{}% loot)",
                    off.name,
                    (val * 100.0).round() as i64
                ));
            }
        };

        if let Some((cap, tier)) = captain_entry {
            eval_officer(cap, tier, &["captain", "officer"], true);
        }
        for &(br, tier) in &bridge_entries {
            eval_officer(br, tier, &["officer"], false);
        }
        for &(bd, tier) in &below_entries {
            eval_officer(bd, tier, &["below_decks"], false);
        }
    }

    CrewLootProfile {
        resource_id: 0,
        resource_name: String::new(),
        has_catalog_drop: false,
        primary_base_per_kill: 1.0,
        other_base_per_kill: 0.0,
        primary_loot_multiplier: 1.0 + primary_loot_bonus.max(0.0),
        other_loot_multiplier: 1.0,
        base_cargo_capacity: None,
        effective_cargo_capacity: None,
        loot_sources,
    }
}

/// Evaluate single-fight effective loot per trip/hull and 95% confidence bounds from Monte Carlo
/// sufficient statistics (`win_rate`, `avg_hull_remaining`, and their intervals).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_loot_per_hull(
    lp: &CrewLootProfile,
    trials_run: usize,
    win_rate: f64,
    win_rate_ci_low: f64,
    win_rate_ci_high: f64,
    avg_hull_remaining: f64,
    avg_hull_remaining_ci_low: f64,
    avg_hull_remaining_ci_high: f64,
) -> LootPerHullSummary {
    let primary_per_kill = (lp.primary_base_per_kill * lp.primary_loot_multiplier).max(0.0);
    let other_per_kill = (lp.other_base_per_kill * lp.other_loot_multiplier).max(0.0);
    let total_per_kill = primary_per_kill + other_per_kill;
    let c_eff = lp
        .effective_cargo_capacity
        .filter(|&c| c.is_finite() && c > 0.0)
        .and_then(|cap| {
            if total_per_kill > 0.0 && primary_per_kill > 0.0 {
                Some(cap * (primary_per_kill / total_per_kill))
            } else {
                None
            }
        });
    let c_base = lp.base_cargo_capacity.filter(|&c| c.is_finite() && c > 0.0);

    let resource_id = lp.has_catalog_drop.then_some(lp.resource_id);
    let resource_name =
        (lp.has_catalog_drop && !lp.resource_name.is_empty()).then(|| lp.resource_name.clone());

    if trials_run == 0 {
        return LootPerHullSummary {
            resource_id,
            resource_name,
            expected_loot_per_hull: 0.0,
            expected_loot_per_hull_ci_low: 0.0,
            expected_loot_per_hull_ci_high: 0.0,
            normalized_score: 0.0,
            normalized_score_ci_low: 0.0,
            normalized_score_ci_high: 1.0,
            expected_kills_per_hull: 0.0,
            base_drop_per_kill: lp.primary_base_per_kill,
            loot_multiplier: lp.primary_loot_multiplier,
            cargo_capacity: lp.effective_cargo_capacity,
            cargo_capped: false,
            loot_sources: lp.loot_sources.clone(),
        };
    }

    let point_loot = |p: f64, h: f64| -> f64 {
        let p = p.clamp(0.0, 1.0);
        let h = h.clamp(0.0, 1.0);
        if p <= 0.0 || primary_per_kill <= 0.0 {
            return 0.0;
        }
        let hull_lost = (1.0 - h).max(0.0);
        match c_eff {
            Some(cap) => {
                if hull_lost <= 1e-12 {
                    cap
                } else {
                    let uncapped = (p * primary_per_kill) / hull_lost;
                    let z = cap / uncapped;
                    if !z.is_finite() || z >= 700.0 {
                        uncapped
                    } else {
                        uncapped * (-(-z).exp_m1())
                    }
                }
            }
            None => (p * primary_per_kill) / (hull_lost + LOOT_PER_HULL_REPAIR_EPS),
        }
    };

    let normalize = |v: f64| -> f64 {
        if !v.is_finite() || v <= 0.0 {
            return 0.0;
        }
        match c_base {
            Some(base_cap) => v / base_cap,
            None => {
                let scale = (lp.primary_base_per_kill * 10.0).max(1.0);
                v / (v + scale)
            }
        }
    };

    let p = win_rate.clamp(0.0, 1.0);
    let h = avg_hull_remaining.clamp(0.0, p);
    let p_lo = win_rate_ci_low.clamp(0.0, p);
    let p_hi = win_rate_ci_high.clamp(p, 1.0);
    let h_lo = avg_hull_remaining_ci_low.clamp(0.0, h).min(p_lo);
    let h_hi = avg_hull_remaining_ci_high.clamp(h, 1.0).min(p_hi);

    let v = point_loot(p, h);
    let v_lo = point_loot(p_lo, h_lo).min(v);
    let v_hi = point_loot(p_hi, h_hi).max(v);

    let hull_lost = (1.0 - h).max(0.0);
    let expected_kills_per_hull = if p <= 0.0 {
        0.0
    } else if hull_lost <= LOOT_PER_HULL_REPAIR_EPS {
        (p / (hull_lost + LOOT_PER_HULL_REPAIR_EPS)).min(MAX_REPORTED_KILLS_PER_HULL)
    } else {
        p / hull_lost
    };
    let cargo_capped = c_eff.is_some_and(|cap| {
        p > 0.0 && (hull_lost <= 1e-12 || (p * primary_per_kill) / hull_lost >= cap - 1e-6)
    });

    let norm = normalize(v);
    let norm_lo = normalize(v_lo).min(norm);
    let norm_hi = normalize(v_hi).max(norm);

    LootPerHullSummary {
        resource_id,
        resource_name,
        expected_loot_per_hull: v,
        expected_loot_per_hull_ci_low: v_lo,
        expected_loot_per_hull_ci_high: v_hi,
        normalized_score: norm,
        normalized_score_ci_low: norm_lo,
        normalized_score_ci_high: norm_hi,
        expected_kills_per_hull,
        base_drop_per_kill: lp.primary_base_per_kill,
        loot_multiplier: lp.primary_loot_multiplier,
        cargo_capacity: lp.effective_cargo_capacity,
        cargo_capped,
        loot_sources: lp.loot_sources.clone(),
    }
}

/// Fallback normalized `(value, low, high)` estimate for `OptimizationObjective::LootPerHull`
/// when a synthetic/mock row carries no resolved [`LootPerHullSummary`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn fallback_unit_loot_per_hull_estimate(
    trials_run: usize,
    win_rate: f64,
    win_rate_ci_low: f64,
    win_rate_ci_high: f64,
    avg_hull_remaining: f64,
    avg_hull_remaining_ci_low: f64,
    avg_hull_remaining_ci_high: f64,
) -> (f64, f64, f64) {
    let unit = CrewLootProfile {
        resource_id: 0,
        resource_name: String::new(),
        has_catalog_drop: false,
        primary_base_per_kill: 1.0,
        other_base_per_kill: 0.0,
        primary_loot_multiplier: 1.0,
        other_loot_multiplier: 1.0,
        base_cargo_capacity: None,
        effective_cargo_capacity: None,
        loot_sources: Vec::new(),
    };
    let s = evaluate_loot_per_hull(
        &unit,
        trials_run,
        win_rate,
        win_rate_ci_low,
        win_rate_ci_high,
        avg_hull_remaining,
        avg_hull_remaining_ci_low,
        avg_hull_remaining_ci_high,
    );
    (
        s.normalized_score,
        s.normalized_score_ci_low,
        s.normalized_score_ci_high,
    )
}

/// The sustain beam compares base reward fractions directly. Cargo expansion
/// is useful for full holds, but does not increase rewards on an empty ship.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SeatLoot {
    pub reward: f64,
    pub synergy: [f64; 3],
    pub tactical_bonus: f64,
}

pub(crate) fn officer_seat_loot(
    officer: &Officer,
    active_slots: &[&str],
    shared: &SharedScenarioData,
) -> SeatLoot {
    let mut loot = SeatLoot::default();
    for ab in &officer.abilities {
        let slot = ab.slot.as_str();
        if !active_slots.contains(&slot) || !ability_applies_to_scenario_loot(ab, shared) {
            continue;
        }
        let val = if slot == "captain" {
            ab.value_by_rank
                .first()
                .copied()
                .filter(|v| v.is_finite() && *v > 0.0)
        } else {
            rank_scaled_value(officer, None, ab, &shared.resolve_options)
        };
        let Some(val) = val else { continue };
        if ab.modifier.as_deref() == Some("CargoCapacity") {
            loot.tactical_bonus += val.min(2.0) * 1.4;
        } else {
            loot.tactical_bonus += val.min(3.5) * 2.5;
            loot.reward += val;
            if slot == "captain" {
                for (i, &increment) in ab.value_by_rank.iter().take(3).enumerate().skip(1) {
                    if increment.is_finite() && increment > 0.0 {
                        loot.synergy[i] += increment;
                    }
                }
            }
        }
    }
    loot
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::hostile::{HostileFactionRef, HostileResourceDrop};

    #[test]
    fn reliant_payoff_and_mark_stack_with_native_loot_synergy() {
        use crate::data::{data_registry::DataRegistry, import::ResearchEntry};
        use crate::optimizer::monte_carlo::scenario::{
            build_shared_scenario_data_from_registry, DefenderOpponent,
        };
        let registry = DataRegistry::load().unwrap();
        let mut shared = build_shared_scenario_data_from_registry(
            &registry,
            "uss_reliant",
            "3059053872",
            Some(8),
            Some(40),
            Some("demo"),
            Default::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        let research = [ResearchEntry {
            rid: 2_637_597_410,
            level: 5,
        }];
        shared.splicer_bonuses = SplicerBonuses::resolve(
            shared.hostile_rec.as_ref(),
            shared.ship_rec.as_ref(),
            Some(40),
            &research,
            &[],
            0,
        );
        let mut crew = CrewCandidate {
            captain: "Ent-E Picard".into(),
            bridge: vec!["Ent-E Data".into(), "Five Of Eleven (T5)".into()],
            below_decks: vec!["The Doctor (T3)".into()],
        };
        let profile = resolve_crew_loot_profile(&shared, &crew).unwrap();
        // Base 100% + ship 600% + research 100% + captain (60+40)% + Five 100% + Doctor 30%.
        assert!((profile.primary_loot_multiplier - 10.3).abs() < 1e-10);
        assert!((profile.other_loot_multiplier - 10.3).abs() < 1e-10);
        assert!((profile.primary_loot_for_kills(5) - 664_350.0).abs() < 1e-8);
        assert!(
            (profile
                .per_kill_summary(0.5, 0.4, 0.6)
                .expected_loot_per_attempt
                - 66_435.0)
                .abs()
                < 1e-8
        );
        assert!(profile
            .loot_sources
            .iter()
            .any(|s| s == "Ent-E Picard (+100% loot)"));
        crew.bridge.reverse();
        assert_eq!(
            resolve_crew_loot_profile(&shared, &crew)
                .unwrap()
                .primary_loot_multiplier,
            profile.primary_loot_multiplier
        );

        // With no catalog drops the unit fallback keeps the same native synergy
        // but cannot infer a Splicer payout. Two officers of the same non-captain
        // class get indices 2 and 1. Different non-captain classes get 2 and 2.
        shared.hostile_rec.as_mut().unwrap().resources.clear();
        crew.below_decks.clear();
        for (bridge, expected) in [
            (["Spock", "Kang"], 1.6),
            (["Ent-E Riker", "Kang"], 1.8),
            (["Ent-E Data", "Kang"], 2.0),
            (["Ent-E Data", "Ent-E Troi"], 2.2),
            (["Ent-E Data", "Rachel Garrett (T3)"], 3.2),
        ] {
            crew.bridge = bridge.map(str::to_string).to_vec();
            let unit = resolve_crew_loot_profile_for_objective(&shared, &crew);
            assert!(!unit.has_catalog_drop);
            assert!(
                (unit.primary_loot_multiplier - expected).abs() < 1e-10,
                "{bridge:?} {unit:?}"
            );
        }
    }

    #[test]
    fn revenant_borg_type_03_2_loot_matches_live_battlelog_multiplier() {
        use crate::data::{data_registry::DataRegistry, import::ResearchEntry};
        use crate::optimizer::monte_carlo::scenario::{
            build_shared_scenario_data_from_registry, DefenderOpponent,
        };
        let registry = DataRegistry::load().unwrap();
        let mut shared = build_shared_scenario_data_from_registry(
            &registry,
            "ss_revenant",
            "3760158467",
            Some(10),
            Some(50),
            Some("demo"),
            Default::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        );
        let research = [
            ResearchEntry {
                rid: 3_861_543_327, // El-Aurian Revenge Strategies L11 (+5000%)
                level: 11,
            },
            ResearchEntry {
                rid: 2_567_132_534, // Armada Pillager L1 (+30%)
                level: 1,
            },
        ];
        shared.revenant_loot_bonuses = RevenantLootBonuses::resolve(
            shared.hostile_rec.as_ref(),
            shared.ship_rec.as_ref(),
            Some(50),
            &research,
            &[],
            0,
        );
        shared.armada_pillager_bonus = resolve_armada_pillager_bonus(&research, &[], 0);
        let crew = CrewCandidate {
            captain: "Dajash Tolra (T1)".into(),
            bridge: vec!["Byr Ch'Kelrer (T1)".into(), "Five Of Eleven (T5)".into()],
            below_decks: vec![
                "The Doctor (T3)".into(),
                "B'Elanna Torres (T5)".into(),
                "PIC Hugh (T3)".into(),
                "Neelix (T5)".into(),
                "Harry Kim (T5)".into(),
                "Tom Paris (T4)".into(),
            ],
        };
        let profile = resolve_crew_loot_profile(&shared, &crew).unwrap();
        // Base 100% + El-Aurian L11 5000% + Armada Pillager 30% + Dajash Tolra (60+40)%
        // + Five Of Eleven 100% + The Doctor 30% = 53.6x.
        // Live battlelogs: 65,472 * 53.6 = 3,509,299.2 -> 3,509,299; 65,572 * 53.6 = 3,514,659.2 -> 3,514,659.
        assert_eq!(profile.resource_id, 201_289_239);
        assert!((profile.primary_base_per_kill - 65_000.0).abs() < 1e-10);
        assert!((profile.primary_loot_multiplier - 53.6).abs() < 1e-10);
        assert!((profile.primary_loot_for_kills(1) - 3_484_000.0).abs() < 1e-6);
        assert!(
            profile
                .loot_sources
                .iter()
                .any(|s| s
                    == "El-Aurian Revenge Strategies (+5000% Borg Type 03 Solo Armada Credits)")
        );
        assert!(profile
            .loot_sources
            .iter()
            .any(|s| s == "Armada Pillager (+30% armada loot)"));
    }

    fn yoton_cruiser_stub() -> HostileRecord {
        HostileRecord {
            id: "3919830203".into(),
            hostile_name: "Xindi-Aquatic Cruiser".into(),
            level: 62,
            ship_class: "interceptor".into(),
            armor: 1.0,
            shield_deflection: 1.0,
            dodge: 1.0,
            hull_health: 1000.0,
            shield_health: 0.0,
            shield_mitigation: None,
            apex_barrier: 0.0,
            isolytic_defense: 0.0,
            mitigation_floor: None,
            mitigation_ceiling: None,
            mystery_mitigation_factor: None,
            loca_id: Some(63050),
            faction: Some(HostileFactionRef {
                id: 2_745_774_076,
                loca_id: Some(32),
            }),
            upstream_ship_type: 5,
            hull_type_raw: 0,
            rarity: 1,
            is_scout: false,
            is_outpost: false,
            strength: 0,
            systems: vec![589_242_343],
            xp_amount: 0,
            warp: 1000,
            warp_with_superhighway: 1000,
            stat_health: 0.0,
            stat_defense: 0.0,
            stat_attack: 0.0,
            dpr: 0.0,
            stat_strength: 0.0,
            accuracy: 0.0,
            armor_piercing: 0.0,
            shield_piercing: 0.0,
            crit_chance: 0.0,
            crit_damage: 1.5,
            crit_damage_is_bonus: None,
            hull_grade: None,
            hostile_tags: vec![],
            engagement_enemy_types: None,
            components: vec![],
            ability: vec![],
            resources: vec![
                HostileResourceDrop {
                    resource_id: 103_783_761,
                    min: 1_081_486,
                    max: 1_135_561,
                },
                HostileResourceDrop {
                    resource_id: 2_010_160_465,
                    min: 23_465,
                    max: 29_097,
                },
            ],
        }
    }

    #[test]
    fn primary_drop_selects_tech_module_and_caps_at_cargo_hold() {
        let mut names = HashMap::new();
        names.insert(103_783_761, "Tech Module".to_string());
        names.insert(2_010_160_465, "Xindi Scraps".to_string());

        let hostile = yoton_cruiser_stub();
        let (rid, rname, primary, other) =
            select_hostile_farming_drops(&hostile, &names).expect("drops");
        assert_eq!(rid, 103_783_761);
        assert_eq!(rname, "Tech Module");
        assert!((primary - 1_108_523.5).abs() < 1e-6);
        assert!((other - 26_281.0).abs() < 1e-6);

        // Large cargo hold (not full): Archer (+300% -> 4x) earns 4x Kang's Tech Modules over 4 kills.
        let kang = CrewLootProfile {
            resource_id: rid,
            resource_name: rname.clone(),
            has_catalog_drop: true,
            primary_base_per_kill: primary,
            other_base_per_kill: other,
            primary_loot_multiplier: 1.0,
            other_loot_multiplier: 1.0,
            base_cargo_capacity: Some(25_000_000.0),
            effective_cargo_capacity: Some(25_000_000.0),
            loot_sources: vec![],
        };
        let archer = CrewLootProfile {
            primary_loot_multiplier: 4.0,
            other_loot_multiplier: 4.0,
            ..kang.clone()
        };
        assert!(!kang.is_cargo_capped_at_target(4));
        assert!(!archer.is_cargo_capped_at_target(4));
        assert!(
            archer.primary_loot_for_kills(4) > kang.primary_loot_for_kills(4) * 3.99,
            "uncapped Archer must earn 4x Kang Tech Modules"
        );

        // Tight cargo hold (4,000,000): BOTH crews fill the hold completely and tie on capped payout.
        let kang_tight = CrewLootProfile {
            effective_cargo_capacity: Some(4_000_000.0),
            ..kang
        };
        let archer_tight = CrewLootProfile {
            effective_cargo_capacity: Some(4_000_000.0),
            ..archer
        };
        assert!(kang_tight.is_cargo_capped_at_target(4));
        assert!(archer_tight.is_cargo_capped_at_target(4));
        assert!(
            (archer_tight.primary_loot_for_kills(4) - kang_tight.primary_loot_for_kills(4)).abs()
                < 1e-6,
            "once hold is full for both crews, extra loot multiplier must not exceed hold capacity"
        );
    }

    #[test]
    fn wok_augment_all_loot_rewards_applies_to_augment_exile_faction() {
        let mut exile = yoton_cruiser_stub();
        exile.id = "565037258".to_string();
        exile.hostile_name = "Hijacked D7 Class".to_string();
        exile.faction = Some(crate::data::hostile::HostileFactionRef {
            id: 1_306_860_549,
            loca_id: Some(78_000),
        });
        assert!(loot_modifier_applies(
            "WokAugmentAllLootRewards",
            &exile,
            exile.opponent_faction_tag(),
            false,
            "Common Hijacked Splicer",
        ));

        let mut fed = yoton_cruiser_stub();
        fed.faction = Some(crate::data::hostile::HostileFactionRef {
            id: 2_064_723_306,
            loca_id: Some(1),
        });
        assert!(!loot_modifier_applies(
            "WokAugmentAllLootRewards",
            &fed,
            fed.opponent_faction_tag(),
            false,
            "Common Hijacked Splicer",
        ));
    }

    #[test]
    fn loot_per_hull_weights_by_win_rate_and_handles_zero_hull_loss_cleanly() {
        let profile = CrewLootProfile {
            resource_id: 103_783_761,
            resource_name: "Tech Module".into(),
            has_catalog_drop: true,
            primary_base_per_kill: 1_000_000.0,
            other_base_per_kill: 0.0,
            primary_loot_multiplier: 4.0,
            other_loot_multiplier: 1.0,
            base_cargo_capacity: Some(20_000_000.0),
            effective_cargo_capacity: Some(20_000_000.0),
            loot_sources: vec!["Archer (+300% loot)".into()],
        };

        // 0% win rate suicide loot crew must score 0 (never outrank winning crews).
        let suicide = evaluate_loot_per_hull(&profile, 100, 0.0, 0.0, 0.036, 0.0, 0.0, 0.0);
        assert_eq!(suicide.expected_loot_per_hull, 0.0);
        assert_eq!(suicide.normalized_score, 0.0);
        assert!(suicide.normalized_score_ci_high > 0.0);

        // 100% win rate with 0% hull damage converges smoothly to C_eff (no div-by-zero / Inf).
        let invincible = evaluate_loot_per_hull(&profile, 100, 1.0, 0.96, 1.0, 1.0, 1.0, 1.0);
        assert!((invincible.expected_loot_per_hull - 20_000_000.0).abs() < 1e-6);
        assert!((invincible.normalized_score - 1.0).abs() < 1e-6);
        assert!(invincible.cargo_capped);
        assert!(invincible.expected_loot_per_hull_ci_low <= invincible.expected_loot_per_hull);
        assert!(invincible.expected_loot_per_hull <= invincible.expected_loot_per_hull_ci_high);
    }

    #[test]
    fn loot_per_hull_rewards_cargo_only_when_approaching_cap_and_preserves_survival_gradient() {
        let base_profile = CrewLootProfile {
            resource_id: 103_783_761,
            resource_name: "Tech Module".into(),
            has_catalog_drop: true,
            primary_base_per_kill: 1_000_000.0,
            other_base_per_kill: 0.0,
            primary_loot_multiplier: 2.0,
            other_loot_multiplier: 1.0,
            base_cargo_capacity: Some(10_000_000.0),
            effective_cargo_capacity: Some(10_000_000.0),
            loot_sources: vec![],
        };
        let cargo_profile = CrewLootProfile {
            effective_cargo_capacity: Some(15_000_000.0), // +50% CargoCapacity officer
            ..base_profile.clone()
        };

        // Hard fight (hull-limited: p=0.60, h=0.10 => U = 1.33M << 10M cargo):
        // +50% cargo officer should give almost no gain (<0.1%).
        let hard_base =
            evaluate_loot_per_hull(&base_profile, 200, 0.60, 0.53, 0.67, 0.10, 0.08, 0.12);
        let hard_cargo =
            evaluate_loot_per_hull(&cargo_profile, 200, 0.60, 0.53, 0.67, 0.10, 0.08, 0.12);
        assert!(hard_cargo.normalized_score >= hard_base.normalized_score);
        assert!(
            (hard_cargo.normalized_score - hard_base.normalized_score) / hard_base.normalized_score
                < 0.002,
            "cargo officer should not distort a hull-limited hard fight"
        );

        // Cargo-capped fight (p=1.0, h=0.95 => U = 40M >> 10M cargo):
        // +50% cargo officer should strictly and substantially beat base hold (never penalize!).
        let easy_base =
            evaluate_loot_per_hull(&base_profile, 200, 1.0, 0.98, 1.0, 0.95, 0.94, 0.96);
        let easy_cargo =
            evaluate_loot_per_hull(&cargo_profile, 200, 1.0, 0.98, 1.0, 0.95, 0.94, 0.96);
        assert!(easy_cargo.expected_loot_per_hull > easy_base.expected_loot_per_hull * 1.35);
        assert!(easy_cargo.normalized_score > 1.0);

        // Even among two cargo-capped crews with the same cargo hold, higher surviving hull wins.
        let tankier = evaluate_loot_per_hull(&base_profile, 200, 1.0, 0.98, 1.0, 0.95, 0.94, 0.96);
        let riskier = evaluate_loot_per_hull(&base_profile, 200, 1.0, 0.98, 1.0, 0.80, 0.78, 0.82);
        assert!(tankier.expected_loot_per_hull > riskier.expected_loot_per_hull);
        assert!(tankier.normalized_score > riskier.normalized_score);
    }

    #[test]
    fn loot_per_hull_without_cargo_capacity_uses_regularized_repair_efficiency() {
        let no_cargo = CrewLootProfile {
            resource_id: 0,
            resource_name: String::new(),
            has_catalog_drop: false,
            primary_base_per_kill: 1.0,
            other_base_per_kill: 0.0,
            primary_loot_multiplier: 2.0,
            other_loot_multiplier: 1.0,
            base_cargo_capacity: None,
            effective_cargo_capacity: None,
            loot_sources: vec![],
        };
        let s = evaluate_loot_per_hull(&no_cargo, 100, 0.8, 0.71, 0.87, 0.5, 0.45, 0.55);
        let expected = (0.8 * 2.0) / (0.5 + LOOT_PER_HULL_REPAIR_EPS);
        assert!((s.expected_loot_per_hull - expected).abs() < 1e-9);
        assert!(s.normalized_score > 0.0 && s.normalized_score < 1.0);
        assert!(s.normalized_score_ci_low <= s.normalized_score);
        assert!(s.normalized_score <= s.normalized_score_ci_high);
    }

    #[test]
    fn invading_entities_use_armada_loot_pool_while_staying_non_armada_in_combat() {
        use crate::data::data_registry::DataRegistry;
        use crate::optimizer::monte_carlo::scenario::{
            build_shared_scenario_data_from_registry, DefenderOpponent,
        };
        let registry = DataRegistry::load().unwrap();

        // Both Polaron Solo Squadrons (3798667077) and Krenim Solo Squadrons (2083082037) are
        // `InvadingEntities`: combat class is Survey (non-Armada for TargetNotArmada gates), but
        // loot draws from the armada loot pool (`ArmadaLoot` + `Armada Pillager` apply;
        // `HostileLoot` does not).
        for target_id in ["3798667077", "2083082037"] {
            let shared = build_shared_scenario_data_from_registry(
                &registry,
                "enterprise_nx_01",
                target_id,
                Some(12),
                Some(60),
                Some("demo"),
                Default::default(),
                DefenderOpponent::Hostile,
                None,
                None,
            );
            assert_eq!(
                shared.defender_ship_type_for_combat(),
                ShipType::Survey,
                "{target_id} stays non-Armada in combat"
            );
            assert!(
                shared
                    .engagement_enemy_types
                    .contains(EnemyType::InvadingEntities),
                "{target_id} resolves as InvadingEntities"
            );

            // FCM Data T5 (+1.5 ArmadaLoot) + demo Armada Pillager (+0.3) = 2.8;
            // Rachel Garrett (HostileLoot) and Byr Ch'Kelrer (HostileLoot) must not add loot.
            let crew = CrewCandidate {
                captain: "Kang".into(),
                bridge: vec!["FCM Data (T5)".into(), "Rachel Garrett (T5)".into()],
                below_decks: vec!["Byr Ch'Kelrer (T5)".into()],
            };
            let profile = resolve_crew_loot_profile_for_objective(&shared, &crew);
            assert!(
                (profile.primary_loot_multiplier - 2.8).abs() < 1e-12,
                "{target_id} expected 2.8x (1.0 + 1.5 FCM Data + 0.3 Armada Pillager), got {}: {:?}",
                profile.primary_loot_multiplier,
                profile.loot_sources
            );
        }
    }
}
