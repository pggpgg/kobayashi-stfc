use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::num::NonZeroUsize;
use std::sync::{Mutex, OnceLock};

use lru::LruCache;

use crate::combat::EnemyType;
use crate::data::data_registry::DataRegistry;
use crate::data::heuristics::{
    below_decks_combat_relevance_rank, is_below_decks_eligible_for_optimization,
    BelowDecksCombatRelevanceRank, BelowDecksPoolMode,
};
use crate::data::import::load_imported_roster_ids_unlocked_only;
use crate::data::loader::ship_tiers_levels_and_crew_slots;
use crate::data::officer::{load_canonical_officers, Officer, DEFAULT_CANONICAL_OFFICERS_PATH};
use crate::data::officer_eligibility::{
    is_eligible_for_optimization_for_tags, EligibilityScenario,
};
use crate::data::profile_index::{profile_path, resolve_profile_id_for_api, ROSTER_IMPORTED};
use crate::data::ship::CrewSlotUnlock;
use crate::lcars::LcarsOfficer;
use crate::optimizer::constraints::{
    normalize_officer_name, CrewSearchConstraints, OfficerGroupConstraint,
};
use crate::optimizer::officer_learning::OfficerPerformanceScores;
use crate::perf_log;

/// Profile id with no `profiles/<id>/roster.imported.json` in the repo: roster import filter is
/// skipped so tests and tools see the full canonical officer catalog (see unit tests using this id).
pub const NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS: &str =
    "__kobayashi_test_profile_without_roster_dir__";

/// Process-wide LCARS officer cache used by [`build_officer_pools_inner`] when no registry-backed
/// cache is available. Without this, every GA invocation re-parses every `*.lcars.yaml` file —
/// 22 % of GA wall time per [`docs/PERFORMANCE.md`] profiling. The data is read-only and never
/// invalidated for the lifetime of the process; restart to pick up edits on disk.
static LCARS_POOL_CACHE: OnceLock<Vec<LcarsOfficer>> = OnceLock::new();

fn lcars_pool_cache() -> &'static [LcarsOfficer] {
    LCARS_POOL_CACHE
        .get_or_init(|| crate::lcars::build_officer_model_default().unwrap_or_default())
        .as_slice()
}

/// Path to `roster.imported.json` for the given API profile id (or default profile when `None`).
pub fn roster_import_json_path_for_profile(profile_id: Option<&str>) -> String {
    let pid = profile_id
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| resolve_profile_id_for_api(None));
    profile_path(&pid, ROSTER_IMPORTED)
        .to_string_lossy()
        .into_owned()
}

/// Number of bridge officer slots (in addition to captain). Players typically crew 1 captain + 2 bridge.
pub const BRIDGE_SLOTS: usize = 2;
/// Default below-decks slots when not overridden (matches mid/high-tier STFC ships).
pub const DEFAULT_BELOW_DECKS_SLOTS: usize = 3;
/// Backwards-compatible alias for [`DEFAULT_BELOW_DECKS_SLOTS`].
pub const BELOW_DECKS_SLOTS: usize = DEFAULT_BELOW_DECKS_SLOTS;
/// Minimum explicit/resolvable below-decks slots (early-game ships may have zero unlocked).
pub const MIN_BELOW_DECKS_SLOTS: usize = 0;
/// STFC currently exposes up to seven below-decks slots on player ships.
pub const MAX_BELOW_DECKS_SLOTS: usize = 7;
/// Safety ceiling when an optimize request omits `max_candidates`. Explicit caps retain
/// their existing semantics; omission must not allocate the full combinatorial crew space.
pub const UNCAPPED_CANDIDATE_SAFETY_LIMIT: usize = 10_000;

/// LCARS directory used when building pools without a [`DataRegistry`] (CLI / genetic path).
pub const DEFAULT_LCARS_OFFICERS_DIR_STANDALONE: &str = "data/officers";

/// Tier-aware default when ship JSON has no `crew_slots` schedule (legacy heuristic).
pub fn default_below_decks_slots_for_tier(ship_tier: Option<u32>) -> usize {
    match ship_tier {
        Some(1) => 2,
        _ => DEFAULT_BELOW_DECKS_SLOTS,
    }
}

/// Resolve slot count: explicit API override, else unlock schedule + ship level, else tier default.
pub fn resolve_below_decks_slots(
    ship_tier: Option<u32>,
    ship_level: Option<u32>,
    crew_slots: Option<&[CrewSlotUnlock]>,
    explicit: Option<u32>,
) -> usize {
    if let Some(n) = explicit {
        let n = n as usize;
        return n.clamp(MIN_BELOW_DECKS_SLOTS, MAX_BELOW_DECKS_SLOTS);
    }
    let level = ship_level.unwrap_or(1).max(1);
    if let Some(schedule) = crew_slots {
        if !schedule.is_empty() {
            return schedule
                .iter()
                .filter(|s| s.unlock_level <= level)
                .count()
                .clamp(MIN_BELOW_DECKS_SLOTS, MAX_BELOW_DECKS_SLOTS);
        }
    }
    default_below_decks_slots_for_tier(ship_tier)
}

/// Resolve below-decks slots using `data/ships_extended` crew schedule when present.
pub fn resolve_below_decks_slots_for_ship(
    ship: &str,
    ship_tier: Option<u32>,
    ship_level: Option<u32>,
    explicit: Option<u32>,
) -> usize {
    let schedule = ship_tiers_levels_and_crew_slots(ship.trim())
        .map(|(_, _, cs)| cs)
        .filter(|cs| !cs.is_empty());
    resolve_below_decks_slots(ship_tier, ship_level, schedule.as_deref(), explicit)
}

/// Officer pools by slot, as names. Shared by crew generator and genetic optimizer.
#[derive(Debug, Clone)]
pub struct OfficerPools {
    pub captains: Vec<String>,
    pub bridge: Vec<String>,
    pub below_decks: Vec<String>,
}

/// True if the officer has at least one ability with slot "below_decks".
fn has_below_decks_ability(officer: &Officer) -> bool {
    officer
        .abilities
        .iter()
        .any(|a| a.slot.eq_ignore_ascii_case("below_decks"))
}

/// True iff `officer` should be included in the below-decks pool under `mode`.
/// - `Strict`: same membership as `Scored` (any below-decks-slot ability); ordering prefers known
///   combat modifiers, then officer power — see [`sort_below_decks_by_rank_and_power`].
/// - `Scored`: any below-decks-slot ability (including unannotated and economy-only).
/// - `Relaxed`: any officer that can occupy a below-decks seat (no ability filter).
fn keep_below_decks_for_mode(officer: &Officer, mode: BelowDecksPoolMode) -> bool {
    match mode {
        BelowDecksPoolMode::Strict | BelowDecksPoolMode::Scored => has_below_decks_ability(officer),
        BelowDecksPoolMode::Relaxed => true,
    }
}

fn keep_below_decks_for_scenario(officer: &Officer, pvp_mode: Option<bool>) -> bool {
    pvp_mode.is_none_or(|is_pvp| is_below_decks_eligible_for_optimization(officer, is_pvp))
}

/// True when an officer has one or more bridge-slot (`officer`) abilities and every one of them
/// is a pure loot/drop modifier (kept pruned from combat bridge pools when farming loot is off).
fn officer_bridge_slot_is_loot_only(officer: &Officer) -> bool {
    let slot_abilities: Vec<&crate::data::officer::OfficerAbility> = officer
        .abilities
        .iter()
        .filter(|a| a.slot.eq_ignore_ascii_case("officer"))
        .collect();
    !slot_abilities.is_empty()
        && slot_abilities.iter().all(|a| {
            a.modifier
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_some_and(crate::data::heuristics::is_loot_officer_modifier)
        })
}

/// Officer power proxy: sum of LCARS Attack+Defense+Health at the officer's max-known level.
/// Used as a tiebreaker when ranking below-decks officers; defaults to 0.0 when LCARS data is absent
/// (in tests or for officers without per-level stats yet).
fn officer_lcars_power_for_default_level(
    lcars_by_id: &HashMap<&str, &LcarsOfficer>,
    officer: &Officer,
) -> f64 {
    let Some(lo) = lcars_by_id.get(officer.id.as_str()) else {
        return 0.0;
    };
    let level: u32 = lo.resolve_level(None, None).unwrap_or(1);
    lo.stats_at_level(level)
        .map(|s| s.attack + s.defense + s.health)
        .unwrap_or(0.0)
}

/// Sort below-decks pool names for optimizer enumeration priority.
///
/// The top tier is the curated priority list (`data/optimizer/below_decks_priority.txt`, in list
/// order); officers not on it fall back to the mode-specific ordering below:
/// - **`Strict`:** tier 0 = known combat below-decks modifier, tier 1 = ambiguous or economy-only;
///   within each tier, descending LCARS attack+defense+health then name.
/// - **`Scored`:** ascending combat relevance rank (combat → ambiguous → economy-only), then power, then name.
/// - **`Relaxed`:** power descending, then name.
///
/// Names missing from `officers` sort last within their curated tier (`tier=u8::MAX`, power 0).
fn sort_below_decks_by_rank_and_power(
    below_decks: &mut [String],
    officers: &[Officer],
    lcars_by_id: &HashMap<&str, &LcarsOfficer>,
    mode: BelowDecksPoolMode,
) {
    if below_decks.len() <= 1 {
        return;
    }
    let officer_by_norm: HashMap<String, &Officer> = officers
        .iter()
        .map(|o| (pool_display_name_norm(&o.name), o))
        .collect();
    // Curated priority: float community-proven below-decks officers to the front (in list order)
    // so a limited `max_candidates` over a many-slot ship still reaches a strong lineup. Officers
    // absent from the curated list keep today's combat-relevance/power ordering. See
    // `data/optimizer/below_decks_priority.txt`.
    let curated_rank: HashMap<String, u32> =
        crate::data::below_decks_priority::curated_below_decks_priority()
            .iter()
            .enumerate()
            .map(|(i, name)| (pool_display_name_norm(name), i as u32))
            .collect();
    let key = |name: &str| -> (u32, u8, std::cmp::Reverse<i64>) {
        let norm = pool_display_name_norm(name);
        let curated = curated_rank.get(&norm).copied().unwrap_or(u32::MAX);
        let Some(off) = officer_by_norm.get(&norm) else {
            return (curated, u8::MAX, std::cmp::Reverse(0));
        };
        let primary_rank = match mode {
            BelowDecksPoolMode::Strict => {
                if below_decks_combat_relevance_rank(off) == BelowDecksCombatRelevanceRank::Combat {
                    0
                } else {
                    1
                }
            }
            BelowDecksPoolMode::Scored => below_decks_combat_relevance_rank(off) as u8,
            // Relaxed: single bucket before power tiebreak.
            BelowDecksPoolMode::Relaxed => 0,
        };
        let power = officer_lcars_power_for_default_level(lcars_by_id, off);
        // Map power into integer for stable Ord; 1e-3 resolution keeps officers distinguishable.
        let power_int = (power * 1000.0).round() as i64;
        (curated, primary_rank, std::cmp::Reverse(power_int))
    };
    below_decks.sort_by(|a, b| key(a).cmp(&key(b)).then_with(|| a.cmp(b)));
}

fn lcars_by_id_from_registry(registry: Option<&DataRegistry>) -> HashMap<&str, &LcarsOfficer> {
    let mut map: HashMap<&str, &LcarsOfficer> = HashMap::new();
    let Some(registry) = registry else {
        return map;
    };
    let Some(slice) = registry.lcars_officers() else {
        return map;
    };
    for o in slice {
        map.entry(o.id.as_str()).or_insert(o);
    }
    map
}

/// Builds officer pools from registry (no officer reload). Still loads roster for filter.
///
/// When `roster.imported.json` exists and parses, **unlocked** roster ids always restrict the
/// officer list (even if fewer than needed to fill a legal crew), so discovery does not silently
/// expand to the full canonical catalog.
pub fn build_officer_pools_from_registry(
    registry: &DataRegistry,
    below_decks_pool_mode: BelowDecksPoolMode,
    enemy_type: Option<EnemyType>,
    profile_id: Option<&str>,
    below_decks_slots: usize,
    constraints: Option<&CrewSearchConstraints>,
) -> Option<OfficerPools> {
    build_officer_pools_from_registry_for_tags(
        registry,
        below_decks_pool_mode,
        enemy_type.as_ref().map(std::slice::from_ref),
        profile_id,
        below_decks_slots,
        constraints,
    )
}

/// Multi-tag variant of [`build_officer_pools_from_registry`]: an officer is eligible if its seat
/// ability works for ANY active tag in `enemy_types` (e.g. `[GroupArmadas, Waves]` retains both
/// armada and wave-defense officers). `None` skips scenario eligibility filtering.
pub fn build_officer_pools_from_registry_for_tags(
    registry: &DataRegistry,
    below_decks_pool_mode: BelowDecksPoolMode,
    enemy_types: Option<&[EnemyType]>,
    profile_id: Option<&str>,
    below_decks_slots: usize,
    constraints: Option<&CrewSearchConstraints>,
) -> Option<OfficerPools> {
    let officers: Vec<Officer> = registry
        .officers()
        .iter()
        .filter(|o| !o.name.trim().is_empty())
        .cloned()
        .collect();

    let mut officers = officers;
    let roster_path = roster_import_json_path_for_profile(profile_id);
    if let Some(roster_ids) = load_imported_roster_ids_unlocked_only(&roster_path) {
        officers.retain(|officer| roster_ids.contains(&officer.id));
    }

    if officers.is_empty() {
        tracing::warn!(
            profile_id = profile_id.unwrap_or("<default>"),
            roster_path = %roster_path,
            "optimizer officer pool is empty after roster filtering"
        );
        return None;
    }

    // Scenario eligibility: prune officers whose seat ability does-not-work across every active
    // tag in `enemy_types`. `None` skips filtering. Coverage gaps fall back to the legacy
    // heuristic inside `is_eligible_for_optimization_for_tags`.
    let eligibility_matrix = registry.eligibility_matrix().map(|m| m.as_ref());
    let pvp_mode = enemy_types.is_some_and(|tags| {
        tags.iter()
            .any(|e| matches!(e, EnemyType::PvpSpace | EnemyType::PvpStation))
    });
    let scenario_eligible = |officer: &Officer, slot: &str| -> bool {
        enemy_types.is_none_or(|tags| {
            is_eligible_for_optimization_for_tags(officer, slot, tags, eligibility_matrix, pvp_mode)
        })
    };

    let lcars_by_id = lcars_by_id_from_registry(Some(registry));
    let eligible_captain_synergy_groups: HashSet<u64> = officers
        .iter()
        .filter(|officer| is_captain_eligible(officer) && scenario_eligible(officer, "captain"))
        .filter_map(|officer| {
            lcars_by_id
                .get(officer.id.as_str())
                .and_then(|lo| lo.native_synergy.as_ref())
                .map(|ns| ns.identity.group_id)
        })
        .collect();

    let captains: Vec<String> = officers
        .iter()
        .filter(|officer| is_captain_eligible(officer) && scenario_eligible(officer, "captain"))
        .map(|o| o.name.clone())
        .collect();
    let bridge: Vec<String> = officers
        .iter()
        .filter(|officer| {
            can_fill_position(officer, Position::Bridge)
                && (scenario_eligible(officer, "officer")
                    || (!crate::data::officer_ban::is_banned(&officer.id, "officer", pvp_mode)
                        && !officer_bridge_slot_is_loot_only(officer)
                        && lcars_by_id
                            .get(officer.id.as_str())
                            .and_then(|lo| lo.native_synergy.as_ref())
                            .is_some_and(|ns| {
                                eligible_captain_synergy_groups.contains(&ns.identity.group_id)
                            })))
        })
        .map(|o| o.name.clone())
        .collect();
    let mut below_decks: Vec<String> = officers
        .iter()
        .filter(|officer| {
            can_fill_position(officer, Position::BelowDecks)
                && keep_below_decks_for_mode(officer, below_decks_pool_mode)
                && scenario_eligible(officer, "below_decks")
        })
        .map(|o| o.name.clone())
        .collect();

    sort_below_decks_by_rank_and_power(
        &mut below_decks,
        &officers,
        &lcars_by_id,
        below_decks_pool_mode,
    );

    if captains.is_empty() || bridge.len() < BRIDGE_SLOTS || below_decks.len() < below_decks_slots {
        tracing::warn!(
            profile_id = profile_id.unwrap_or("<default>"),
            roster_path = %roster_path,
            captains = captains.len(),
            bridge = bridge.len(),
            below_decks = below_decks.len(),
            required_bridge = BRIDGE_SLOTS,
            required_below_decks = below_decks_slots,
            "optimizer officer pools cannot fill a legal crew"
        );
        return None;
    }

    let pools = OfficerPools {
        captains,
        bridge,
        below_decks,
    };
    match constraints {
        Some(c) if !c.is_empty() => narrow_officer_pools_for_constraints(
            registry.officer_index(),
            pools,
            c,
            below_decks_slots,
        ),
        _ => Some(pools),
    }
}

/// Collect normalized officer names explicitly referenced as required/pinned in search constraints
/// so scenario-level pruning never drops a user-requested officer.
fn constraint_pinned_officer_norms(constraints: Option<&CrewSearchConstraints>) -> HashSet<String> {
    let mut pinned = HashSet::new();
    let Some(c) = constraints else {
        return pinned;
    };
    let mut insert = |name: &str| {
        let norm = pool_display_name_norm(name);
        if !norm.is_empty() {
            pinned.insert(norm);
        }
    };
    for n in &c.must_include {
        insert(n);
    }
    for n in &c.captain_must_be {
        insert(n);
    }
    for n in &c.bridge_must_include {
        insert(n);
    }
    for n in &c.below_decks_must_include {
        insert(n);
    }
    for g in &c.groups {
        for n in &g.officers {
            insert(n);
        }
    }
    pinned
}

/// Refine scenario-eligible [`OfficerPools`] against a concrete combat matchup (`SharedScenarioData`).
///
/// Drops officers from a seat when:
/// 1. Every canonical ability in that seat is a pure non-combat / economy / loot modifier
///    ([`crate::data::heuristics::is_non_combat_officer_modifier`]) and either loot optimization
///    (`max_expected_loot`) is inactive or none of those loot/cargo modifiers applies to this
///    specific hostile and ship (e.g. Gorn-only `SNW Nurse Chapel` bridge, Broken-Parts-only
///    `PIC Beverly Crusher` below decks, or Hirogen/8472-only `Trip Tucker` below decks against
///    a Mirror Universe Survey).
/// 2. Every compiled LCARS ability in that seat statically folds to `FoldedCondition::AlwaysFalse`
///    against the scenario's invariant context — e.g. wrong defender hull class (`Zeph`
///    `EnemyInterceptor`, `Alok Sahar` `EnemyExplorer`, `Rachel Garrett` `EnemyBattleship` against
///    a `Survey`), wrong player ship class/hull, or wrong hostile faction.
///
/// Officers explicitly referenced in `constraints` are never pruned. Under
/// [`BelowDecksPoolMode::Relaxed`], the below-decks pool is preserved so stat-stick exploration
/// remains available. Each seat falls back to its unfiltered list if pruning would leave fewer
/// officers than required to form a legal crew.
pub(crate) fn filter_officer_pools_for_scenario(
    registry: &DataRegistry,
    shared: &crate::optimizer::monte_carlo::scenario::SharedScenarioData,
    pools: OfficerPools,
    below_decks_pool_mode: BelowDecksPoolMode,
    below_decks_slots: usize,
    loot_objective_active: bool,
    constraints: Option<&CrewSearchConstraints>,
) -> OfficerPools {
    use crate::combat::condition::{fold_static_condition, FoldedCondition};
    use crate::combat::{AbilityClass, CrewSeat, NO_EXPLICIT_CONTRIBUTION_BATCH};
    use crate::data::heuristics::is_non_combat_officer_modifier;
    use crate::lcars::resolve_officer_ability;
    use crate::optimizer::beam::static_context_from_shared;
    use crate::optimizer::loot::ability_applies_to_scenario_loot;

    let pinned = constraint_pinned_officer_norms(constraints);
    let static_ctx = static_context_from_shared(shared);
    let officer_index = registry.officer_index();

    let mut lcars_by_norm: HashMap<String, &LcarsOfficer> = HashMap::new();
    if let Some(lcars) = registry.lcars_officers() {
        for officer in lcars {
            let key = pool_display_name_norm(&officer.name);
            if !key.is_empty() {
                lcars_by_norm.insert(key, officer);
            }
        }
    }

    let seat_relevant = |name: &str, seat: CrewSeat, slot_str: &str| -> bool {
        let norm = pool_display_name_norm(name);
        if pinned.contains(&norm) {
            return true;
        }
        // 1. Canonical non-combat / loot modifier gate.
        if let Some(off) = officer_index.get(&officer_lookup_key(name)) {
            let slot_abilities: Vec<&crate::data::officer::OfficerAbility> = off
                .abilities
                .iter()
                .filter(|a| a.slot.eq_ignore_ascii_case(slot_str))
                .collect();
            if !slot_abilities.is_empty()
                && slot_abilities.iter().all(|a| {
                    a.modifier
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .is_some_and(is_non_combat_officer_modifier)
                })
            {
                if loot_objective_active {
                    return slot_abilities
                        .iter()
                        .any(|a| ability_applies_to_scenario_loot(a, shared));
                }
                return false;
            }
        }
        // 2. Compiled LCARS static condition gate (hull class, faction, ship id, engagement, etc.).
        if let Some(lcars_off) = lcars_by_norm.get(&norm) {
            let (lcars_ab, class) = match seat {
                CrewSeat::Captain => (
                    lcars_off.captain_ability.as_ref(),
                    AbilityClass::CaptainManeuver,
                ),
                CrewSeat::Bridge => (
                    lcars_off.bridge_ability.as_ref(),
                    AbilityClass::BridgeAbility,
                ),
                CrewSeat::BelowDeck => (
                    lcars_off.below_decks_ability.as_ref(),
                    AbilityClass::BelowDeck,
                ),
                CrewSeat::Ship => (None, AbilityClass::ShipAbility),
            };
            if let Some(ab) = lcars_ab {
                let compiled = resolve_officer_ability(
                    lcars_off,
                    ab,
                    seat,
                    class,
                    &shared.resolve_options,
                    NO_EXPLICIT_CONTRIBUTION_BATCH,
                );
                if !compiled.is_empty()
                    && compiled.iter().all(|sc| {
                        sc.ability.condition.as_ref().is_some_and(|c| {
                            matches!(
                                fold_static_condition(c, &static_ctx),
                                FoldedCondition::AlwaysFalse
                            )
                        })
                    })
                {
                    return false;
                }
            }
        }
        true
    };

    let filtered_captains: Vec<String> = pools
        .captains
        .iter()
        .filter(|n| seat_relevant(n, CrewSeat::Captain, "captain"))
        .cloned()
        .collect();
    let active_captains = if filtered_captains.is_empty() {
        &pools.captains
    } else {
        &filtered_captains
    };
    let eligible_captain_synergy_groups: HashSet<u64> = active_captains
        .iter()
        .filter_map(|n| {
            lcars_by_norm
                .get(&pool_display_name_norm(n))
                .and_then(|o| o.native_synergy.as_ref())
                .map(|ns| ns.identity.group_id)
        })
        .collect();
    let bridge_slot_is_loot_only = |name: &str| -> bool {
        officer_index
            .get(&officer_lookup_key(name))
            .is_some_and(officer_bridge_slot_is_loot_only)
    };
    let is_eligible_non_loot_synergy_partner = |name: &str| -> bool {
        !bridge_slot_is_loot_only(name)
            && lcars_by_norm
                .get(&pool_display_name_norm(name))
                .and_then(|o| o.native_synergy.as_ref())
                .is_some_and(|ns| eligible_captain_synergy_groups.contains(&ns.identity.group_id))
    };
    let filtered_bridge: Vec<String> = pools
        .bridge
        .iter()
        .filter(|n| {
            seat_relevant(n, CrewSeat::Bridge, "officer") || is_eligible_non_loot_synergy_partner(n)
        })
        .cloned()
        .collect();
    let filtered_below: Vec<String> = if below_decks_pool_mode == BelowDecksPoolMode::Relaxed {
        pools.below_decks.clone()
    } else {
        pools
            .below_decks
            .iter()
            .filter(|n| seat_relevant(n, CrewSeat::BelowDeck, "below_decks"))
            .cloned()
            .collect()
    };

    OfficerPools {
        captains: if filtered_captains.is_empty() {
            pools.captains
        } else {
            filtered_captains
        },
        bridge: if filtered_bridge.len() < BRIDGE_SLOTS {
            pools.bridge
        } else {
            filtered_bridge
        },
        below_decks: if filtered_below.len() < below_decks_slots {
            pools.below_decks
        } else {
            filtered_below
        },
    }
}

/// Registry officer name key (alphanumeric only, lowercase) — matches [`DataRegistry::officer_index`].
/// See note in `crate::data::officer::normalize_officer_lookup_key` about the four duplicate copies.
#[inline]
fn officer_lookup_key(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

fn pool_display_name_norm(name: &str) -> String {
    normalize_officer_name(name)
}

fn officer_index_from_officers(officers: &[Officer]) -> HashMap<String, Officer> {
    officers
        .iter()
        .map(|o| (officer_lookup_key(&o.name), o.clone()))
        .collect()
}

/// Maximum cardinality bipartite matching; `adj[i]` lists right-node indices incident to left `i`.
fn bipartite_max_matching(adj: &[Vec<usize>], n_right: usize) -> usize {
    let n_left = adj.len();
    let mut match_r: Vec<Option<usize>> = vec![None; n_right];

    fn dfs(v: usize, adj: &[Vec<usize>], match_r: &mut [Option<usize>], seen: &mut [bool]) -> bool {
        for &u in &adj[v] {
            if u >= seen.len() || seen[u] {
                continue;
            }
            seen[u] = true;
            if match_r[u].is_none()
                || dfs(match_r[u].expect("set when recursive"), adj, match_r, seen)
            {
                match_r[u] = Some(v);
                return true;
            }
        }
        false
    }

    let mut seen = vec![false; n_right];
    let mut size = 0_usize;
    for v in 0..n_left {
        seen.fill(false);
        if dfs(v, adj, &mut match_r, &mut seen) {
            size += 1;
        }
    }
    size
}

/// True if each officer in `keys` can be assigned to a distinct slot (1 captain, 2 bridge, k below).
fn officer_keys_simultaneously_placeable(
    index: &HashMap<String, Officer>,
    pools: &OfficerPools,
    keys: &[&str],
    below_decks_slots: usize,
) -> bool {
    if keys.is_empty() {
        return true;
    }
    let n_slots = 1 + 2 + below_decks_slots;
    if keys.len() > n_slots {
        return false;
    }
    let mut adj: Vec<Vec<usize>> = Vec::with_capacity(keys.len());
    for lk in keys {
        let Some(off) = index.get(*lk) else {
            return false;
        };
        let want = pool_display_name_norm(&off.name);
        let mut edges = Vec::new();
        if pools
            .captains
            .iter()
            .any(|n| pool_display_name_norm(n) == want)
            && is_captain_eligible(off)
        {
            edges.push(0);
        }
        if pools
            .bridge
            .iter()
            .any(|n| pool_display_name_norm(n) == want)
            && can_fill_position(off, Position::Bridge)
        {
            edges.push(1);
            edges.push(2);
        }
        if pools
            .below_decks
            .iter()
            .any(|n| pool_display_name_norm(n) == want)
            && can_fill_position(off, Position::BelowDecks)
        {
            for s in 3..n_slots {
                edges.push(s);
            }
        }
        if edges.is_empty() {
            return false;
        }
        adj.push(edges);
    }
    bipartite_max_matching(&adj, n_slots) == keys.len()
}

/// Maximum score achievable for `group` with [`CrewSearchConstraints::satisfies`] counting rules
/// (duplicate names in the group list each contribute if that officer appears on the crew).
fn max_achievable_group_coverage(
    index: &HashMap<String, Officer>,
    pools: &OfficerPools,
    group: &OfficerGroupConstraint,
    below_decks_slots: usize,
) -> u32 {
    let mut weight_by_lookup_key: HashMap<String, u32> = HashMap::new();
    for entry in &group.officers {
        let lk = officer_lookup_key(entry);
        if lk.is_empty() {
            continue;
        }
        *weight_by_lookup_key.entry(lk).or_insert(0) += 1;
    }
    if weight_by_lookup_key.is_empty() {
        return 0;
    }
    let lookup_keys: Vec<String> = weight_by_lookup_key.keys().cloned().collect();
    let u = lookup_keys.len();
    // Subset enumeration stays cheap; very large groups skip early infeasibility detection here
    // (post-generation [`filter_candidates`] remains authoritative — avoids false negatives).
    const MAX_EXACT_UNIQUE: usize = 16;
    if u > MAX_EXACT_UNIQUE {
        return u32::MAX;
    }

    let mut best = 0_u32;
    for mask in 0..(1_u32 << u) {
        let mut subset: Vec<&str> = Vec::new();
        let mut score = 0_u32;
        for i in 0..u {
            if (mask & (1 << i)) != 0 {
                subset.push(&lookup_keys[i]);
                score = score.saturating_add(weight_by_lookup_key[&lookup_keys[i]]);
            }
        }
        if officer_keys_simultaneously_placeable(index, pools, &subset, below_decks_slots) {
            best = best.max(score);
        }
    }
    best
}

/// Tightens captain/bridge/below pools using search constraints so the generator
/// does not enumerate crews that can never satisfy them. Group rules use a
/// simultaneous-placement check aligned with [`CrewSearchConstraints::satisfies`]; post-generation
/// [`crate::optimizer::constraints::filter_candidates`] remains the source of truth.
pub fn narrow_officer_pools_for_constraints(
    officer_index: &HashMap<String, Officer>,
    mut pools: OfficerPools,
    constraints: &CrewSearchConstraints,
    below_decks_slots: usize,
) -> Option<OfficerPools> {
    if constraints.is_empty() {
        return Some(pools);
    }
    let index = officer_index;

    let exclude_set: HashSet<String> = constraints
        .exclude
        .iter()
        .map(|s| pool_display_name_norm(s))
        .filter(|s| !s.is_empty())
        .collect();

    let strip_excluded = |pool: Vec<String>| -> Vec<String> {
        pool.into_iter()
            .filter(|n| !exclude_set.contains(&pool_display_name_norm(n)))
            .collect()
    };
    pools.captains = strip_excluded(pools.captains);
    pools.bridge = strip_excluded(pools.bridge);
    pools.below_decks = strip_excluded(pools.below_decks);

    if !constraints.captain_must_be.is_empty() {
        let wants: HashSet<String> = constraints
            .captain_must_be
            .iter()
            .map(|s| pool_display_name_norm(s))
            .filter(|s| !s.is_empty())
            .collect();
        pools
            .captains
            .retain(|n| wants.contains(&pool_display_name_norm(n)));
    }

    for b in &constraints.bridge_must_include {
        let want = pool_display_name_norm(b);
        if want.is_empty() {
            continue;
        }
        let off = index.get(&officer_lookup_key(b))?;
        if !can_fill_position(off, Position::Bridge) {
            return None;
        }
        if !pools
            .bridge
            .iter()
            .any(|n| pool_display_name_norm(n) == want)
        {
            return None;
        }
    }

    for b in &constraints.below_decks_must_include {
        let want = pool_display_name_norm(b);
        if want.is_empty() {
            continue;
        }
        let off = index.get(&officer_lookup_key(b))?;
        if !can_fill_position(off, Position::BelowDecks) {
            return None;
        }
        if !pools
            .below_decks
            .iter()
            .any(|n| pool_display_name_norm(n) == want)
        {
            return None;
        }
    }

    pools.captains.retain(|n| {
        index
            .get(&officer_lookup_key(n))
            .map(is_captain_eligible)
            .unwrap_or(false)
    });
    pools.bridge.retain(|n| {
        index
            .get(&officer_lookup_key(n))
            .map(|o| can_fill_position(o, Position::Bridge))
            .unwrap_or(false)
    });
    pools.below_decks.retain(|n| {
        index
            .get(&officer_lookup_key(n))
            .map(|o| can_fill_position(o, Position::BelowDecks))
            .unwrap_or(false)
    });

    for req in &constraints.must_include {
        let want = pool_display_name_norm(req);
        if want.is_empty() {
            continue;
        }
        let off = index.get(&officer_lookup_key(req))?;
        let on_cap = pools
            .captains
            .iter()
            .any(|n| pool_display_name_norm(n) == want);
        let on_bridge = pools
            .bridge
            .iter()
            .any(|n| pool_display_name_norm(n) == want);
        let on_bd = pools
            .below_decks
            .iter()
            .any(|n| pool_display_name_norm(n) == want);
        let placeable = (is_captain_eligible(off) && on_cap)
            || (can_fill_position(off, Position::Bridge) && on_bridge)
            || (can_fill_position(off, Position::BelowDecks) && on_bd);
        if !placeable {
            return None;
        }
    }

    for g in &constraints.groups {
        if max_achievable_group_coverage(index, &pools, g, below_decks_slots) < g.min_count {
            return None;
        }
    }

    if pools.captains.is_empty()
        || pools.bridge.len() < BRIDGE_SLOTS
        || pools.below_decks.len() < below_decks_slots
    {
        return None;
    }

    Some(pools)
}

/// Builds captain, bridge, and below-decks pools from loaded officers and roster filter.
/// `below_decks_pool_mode` controls below-decks pool sizing: see [`BelowDecksPoolMode`].
///
/// Roster: when `roster.imported.json` exists and parses, unlocked ids always apply (even if the
/// set is smaller than a full crew). There is no fallback that assigns officers to seats they
/// cannot legally fill.
/// Returns `None` if there are not enough officers to form any valid crew.
pub fn build_officer_pools(
    below_decks_pool_mode: BelowDecksPoolMode,
    pvp_mode: bool,
    below_decks_slots: usize,
    roster_profile_id: Option<&str>,
) -> Option<OfficerPools> {
    build_officer_pools_with_constraints(
        below_decks_pool_mode,
        pvp_mode,
        below_decks_slots,
        roster_profile_id,
        None,
    )
}

/// Like [`build_officer_pools`], but applies [`narrow_officer_pools_for_constraints`] when
/// `constraints` is non-empty (same registry-free officer load path).
///
/// Below-decks ordering follows [`sort_below_decks_by_rank_and_power`]. LCARS is loaded from
/// [`DEFAULT_LCARS_OFFICERS_DIR_STANDALONE`] so power tiebreaks match the registry optimize path;
/// if loading fails or an officer has no LCARS row, power sorts as 0.
pub fn build_officer_pools_with_constraints(
    below_decks_pool_mode: BelowDecksPoolMode,
    pvp_mode: bool,
    below_decks_slots: usize,
    roster_profile_id: Option<&str>,
    constraints: Option<&CrewSearchConstraints>,
) -> Option<OfficerPools> {
    build_officer_pools_inner(
        None,
        below_decks_pool_mode,
        Some(pvp_mode),
        below_decks_slots,
        roster_profile_id,
        constraints,
    )
}

/// Like [`build_officer_pools_with_constraints`] but reuses a caller-provided [`DataRegistry`] for
/// the canonical-officer list and LCARS rows, avoiding the per-call disk-read + YAML-parse cost.
/// Called from the genetic optimizer when a registry is plumbed through.
pub fn build_officer_pools_with_constraints_from_registry(
    registry: &DataRegistry,
    below_decks_pool_mode: BelowDecksPoolMode,
    pvp_mode: bool,
    below_decks_slots: usize,
    roster_profile_id: Option<&str>,
    constraints: Option<&CrewSearchConstraints>,
) -> Option<OfficerPools> {
    build_officer_pools_inner(
        Some(registry),
        below_decks_pool_mode,
        Some(pvp_mode),
        below_decks_slots,
        roster_profile_id,
        constraints,
    )
}

fn build_officer_pools_inner(
    registry: Option<&DataRegistry>,
    below_decks_pool_mode: BelowDecksPoolMode,
    pvp_mode: Option<bool>,
    below_decks_slots: usize,
    roster_profile_id: Option<&str>,
    constraints: Option<&CrewSearchConstraints>,
) -> Option<OfficerPools> {
    let mut officers = match registry {
        Some(reg) => reg
            .officers()
            .iter()
            .filter(|officer| !officer.name.trim().is_empty())
            .cloned()
            .collect::<Vec<_>>(),
        None => load_canonical_officers(DEFAULT_CANONICAL_OFFICERS_PATH)
            .map(|loaded| {
                loaded
                    .into_iter()
                    .filter(|officer| !officer.name.trim().is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default(),
    };

    let roster_path = roster_import_json_path_for_profile(roster_profile_id);
    if let Some(roster_ids) = load_imported_roster_ids_unlocked_only(&roster_path) {
        officers.retain(|officer| roster_ids.contains(&officer.id));
    }

    if officers.is_empty() {
        return None;
    }

    let officer_index = officer_index_from_officers(&officers);

    let captains: Vec<String> = officers
        .iter()
        .filter(|officer| is_captain_eligible(officer))
        .map(|o| o.name.clone())
        .collect();
    let bridge: Vec<String> = officers
        .iter()
        .filter(|officer| can_fill_position(officer, Position::Bridge))
        .map(|o| o.name.clone())
        .collect();
    let mut below_decks: Vec<String> = officers
        .iter()
        .filter(|officer| {
            can_fill_position(officer, Position::BelowDecks)
                && keep_below_decks_for_mode(officer, below_decks_pool_mode)
                && keep_below_decks_for_scenario(officer, pvp_mode)
        })
        .map(|o| o.name.clone())
        .collect();

    // Borrow LCARS from the registry when its KOBAYASHI_OFFICER_SOURCE-gated cache is populated;
    // otherwise fall back to a process-wide OnceLock cache so the *.lcars.yaml files are parsed
    // at most once per process instead of once per GA invocation.
    let lcars_slice: &[LcarsOfficer] = match registry.and_then(|r| r.lcars_officers()) {
        Some(slice) => slice,
        None => lcars_pool_cache(),
    };
    let mut lcars_by_id: HashMap<&str, &LcarsOfficer> = HashMap::new();
    for lo in lcars_slice {
        lcars_by_id.entry(lo.id.as_str()).or_insert(lo);
    }
    sort_below_decks_by_rank_and_power(
        &mut below_decks,
        &officers,
        &lcars_by_id,
        below_decks_pool_mode,
    );

    if captains.is_empty() || bridge.len() < BRIDGE_SLOTS || below_decks.len() < below_decks_slots {
        return None;
    }

    let pools = OfficerPools {
        captains,
        bridge,
        below_decks,
    };
    match constraints {
        Some(c) if !c.is_empty() => {
            narrow_officer_pools_for_constraints(&officer_index, pools, c, below_decks_slots)
        }
        _ => Some(pools),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CrewCandidate {
    pub captain: String,
    pub bridge: Vec<String>,
    pub below_decks: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CandidateStrategy {
    pub exhaustive_pool_threshold: usize,
    /// When Some(n), generation stops after n candidates. When None, all combinations are generated.
    pub max_candidates: Option<usize>,
    pub large_pool_captain_limit: usize,
    pub large_pool_bridge_limit: usize,
    pub use_seeded_shuffle: bool,
    /// Below-decks pool sizing strategy. See [`BelowDecksPoolMode`].
    pub below_decks_pool_mode: BelowDecksPoolMode,
    /// True only when optimizing combat against a player ship.
    pub pvp_mode: bool,
    /// Resolved combat scenario for all-seats eligibility pool pruning. Defaults to
    /// [`EnemyType::RedMovingSpace`] (generic hostiles).
    pub enemy_type: EnemyType,
    /// Optional full engagement tag set (e.g. `[RedMovingSpace, Waves]` for Wave Defense).
    /// When `None`, falls back to `[enemy_type]`.
    pub engagement_enemy_types: Option<Vec<EnemyType>>,
    /// Number of below-decks slots per generated crew (2–5).
    pub below_decks_slots: usize,
    /// When set, officer pools are narrowed before enumeration (exclude, seat eligibility).
    pub constraints: Option<CrewSearchConstraints>,
    /// Profile id whose `roster.imported.json` restricts officer pools (`None` = API default profile).
    /// Unit tests may set a synthetic id with no roster file to use the full canonical officer list.
    pub roster_profile_id: Option<String>,
    /// Optional per-officer performance scores for weighted below-decks officer sampling
    /// (learning-based warm start). When set, `sampled_candidates` uses epsilon-greedy
    /// weighted sampling instead of stride-based sampling for below-decks officers.
    pub learned_officer_scores: Option<OfficerPerformanceScores>,
}

impl Default for CandidateStrategy {
    fn default() -> Self {
        Self {
            exhaustive_pool_threshold: 12,
            max_candidates: Some(128),
            large_pool_captain_limit: 10,
            large_pool_bridge_limit: 12,
            use_seeded_shuffle: true,
            below_decks_pool_mode: BelowDecksPoolMode::default(),
            pvp_mode: false,
            enemy_type: EnemyType::RedMovingSpace,
            engagement_enemy_types: None,
            below_decks_slots: DEFAULT_BELOW_DECKS_SLOTS,
            constraints: None,
            roster_profile_id: None,
            learned_officer_scores: None,
        }
    }
}

/// Cache key for officer pools. Captures every input that affects pool construction + narrowing
/// so repeated calls with the same strategy, roster, and constraints skip rebuild.
#[derive(Hash, Eq, PartialEq, Clone, Debug)]
struct OfficerPoolCacheKey {
    /// Encoded `BelowDecksPoolMode::as_api_str` so the key remains hashable.
    below_decks_pool_mode: &'static str,
    pvp_mode: bool,
    engagement_enemy_types: Vec<EnemyType>,
    below_decks_slots: usize,
    roster_profile_id: String,
    constraints_fingerprint: u64,
    from_registry: bool,
}

/// Deterministic 64-bit fingerprint of constraint state so the cache key stays small and cheap to compare.
fn constraints_fingerprint(constraints: Option<&CrewSearchConstraints>) -> u64 {
    let mut hasher = DefaultHasher::new();
    if let Some(c) = constraints {
        c.must_include.hash(&mut hasher);
        c.exclude.hash(&mut hasher);
        for g in &c.groups {
            g.officers.hash(&mut hasher);
            g.min_count.hash(&mut hasher);
        }
        c.captain_must_be.hash(&mut hasher);
        c.bridge_must_include.hash(&mut hasher);
        c.below_decks_must_include.hash(&mut hasher);
    } else {
        false.hash(&mut hasher);
    }
    hasher.finish()
}

/// Default cache capacity — comfortably holds entries for dozens of (ship, hostile, strategy)
/// combinations without noticeable memory pressure.
const POOL_CACHE_CAPACITY: usize = 64;

pub struct CrewGenerator {
    strategy: CandidateStrategy,
    /// Caches narrowed [`OfficerPools`] so repeated calls with the same strategy,
    /// roster, and constraints avoid re-loading officers from disk and re-filtering.
    pool_cache: Mutex<LruCache<OfficerPoolCacheKey, Option<OfficerPools>>>,
}

impl Clone for CrewGenerator {
    fn clone(&self) -> Self {
        Self {
            strategy: self.strategy.clone(),
            pool_cache: Mutex::new(LruCache::new(
                NonZeroUsize::new(POOL_CACHE_CAPACITY).expect("64 > 0"),
            )),
        }
    }
}

impl std::fmt::Debug for CrewGenerator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CrewGenerator")
            .field("strategy", &self.strategy)
            .field("pool_cache", &"<LRU cache>")
            .finish()
    }
}

impl Default for CrewGenerator {
    fn default() -> Self {
        Self::new()
    }
}

impl CrewGenerator {
    pub fn new() -> Self {
        Self {
            strategy: CandidateStrategy::default(),
            pool_cache: Mutex::new(LruCache::new(
                NonZeroUsize::new(POOL_CACHE_CAPACITY).expect("64 > 0"),
            )),
        }
    }

    pub fn with_strategy(strategy: CandidateStrategy) -> Self {
        Self {
            strategy,
            pool_cache: Mutex::new(LruCache::new(
                NonZeroUsize::new(POOL_CACHE_CAPACITY).expect("64 > 0"),
            )),
        }
    }

    /// Retrieve narrowed pools from the cache, or build + cache them when this is the first call
    /// with the current strategy/roster/constraint combination.
    fn get_or_build_pools(
        &self,
        from_registry: bool,
        registry: Option<&DataRegistry>,
        profile_id: Option<&str>,
    ) -> Option<OfficerPools> {
        let mut effective_tags = self
            .strategy
            .engagement_enemy_types
            .clone()
            .filter(|tags| !tags.is_empty())
            .unwrap_or_else(|| vec![self.strategy.enemy_type]);
        effective_tags.sort_by_key(|t| crate::combat::enemy_type_to_key(*t));
        effective_tags.dedup();
        let cache_key = OfficerPoolCacheKey {
            below_decks_pool_mode: self.strategy.below_decks_pool_mode.as_api_str(),
            pvp_mode: self.strategy.pvp_mode,
            engagement_enemy_types: effective_tags.clone(),
            below_decks_slots: self.strategy.below_decks_slots,
            roster_profile_id: self.strategy.roster_profile_id.clone().unwrap_or_default(),
            constraints_fingerprint: constraints_fingerprint(self.strategy.constraints.as_ref()),
            from_registry,
        };

        // Fast path: cache hit — clone unshuffled pools.
        {
            let mut cache = self.pool_cache.lock().unwrap();
            if let Some(cached) = cache.get(&cache_key) {
                return cached.clone();
            }
        }

        // Slow path: build pools outside the lock (avoids holding lock across disk I/O).
        let result = if from_registry {
            build_officer_pools_from_registry_for_tags(
                registry?,
                self.strategy.below_decks_pool_mode,
                Some(&effective_tags),
                profile_id,
                self.strategy.below_decks_slots,
                self.strategy.constraints.as_ref(),
            )
        } else {
            build_officer_pools_with_constraints(
                self.strategy.below_decks_pool_mode,
                self.strategy.pvp_mode,
                self.strategy.below_decks_slots,
                self.strategy.roster_profile_id.as_deref(),
                self.strategy.constraints.as_ref(),
            )
        };

        self.pool_cache
            .lock()
            .unwrap()
            .put(cache_key, result.clone());
        result
    }

    pub fn generate_candidates(&self, ship: &str, hostile: &str, seed: u64) -> Vec<CrewCandidate> {
        let mut pools = match self.get_or_build_pools(false, None, None) {
            Some(p) => p,
            None => return Vec::new(),
        };
        self.generate_candidates_from_pools(&mut pools, ship, hostile, seed)
    }

    /// Like [generate_candidates] but uses registry for officers (no reload).
    pub fn generate_candidates_from_registry(
        &self,
        registry: &DataRegistry,
        ship: &str,
        hostile: &str,
        seed: u64,
        profile_id: Option<&str>,
    ) -> Vec<CrewCandidate> {
        let mut pools = match self.get_or_build_pools(true, Some(registry), profile_id) {
            Some(p) => p,
            None => return Vec::new(),
        };
        self.generate_candidates_from_pools(&mut pools, ship, hostile, seed)
    }

    fn generate_candidates_from_pools(
        &self,
        pools: &mut OfficerPools,
        ship: &str,
        hostile: &str,
        seed: u64,
    ) -> Vec<CrewCandidate> {
        let t0 = perf_log::perf_start();
        if self.strategy.use_seeded_shuffle {
            let base_seed = mix_seed(seed, ship, hostile);
            deterministic_shuffle(&mut pools.captains, base_seed);
            deterministic_shuffle(&mut pools.bridge, base_seed ^ 0x9E37_79B9_7F4A_7C15);
            deterministic_shuffle(&mut pools.below_decks, base_seed ^ 0x517C_C1B7_2722_0A95);
        }

        let min_pool = pools
            .captains
            .len()
            .min(pools.bridge.len())
            .min(pools.below_decks.len());
        let k = self.strategy.below_decks_slots;
        let out = if min_pool <= self.strategy.exhaustive_pool_threshold {
            exhaustive_candidates(
                &pools.captains,
                &pools.bridge,
                &pools.below_decks,
                self.strategy.max_candidates,
                k,
            )
        } else {
            sampled_candidates(
                &pools.captains,
                &pools.bridge,
                &pools.below_decks,
                &self.strategy,
                mix_seed(seed ^ 0xA5A5_A5A5_A5A5_A5A5, ship, hostile),
                k,
                hostile,
                ship,
            )
        };
        perf_log::log_duration("crew_generator.generate_candidates_from_pools", t0);
        out
    }

    /// Returns the number of crew combinations without allocating candidates.
    /// Used for estimate when no cap is set. Uses same exhaustive/sampled branch as generate_candidates.
    pub fn count_candidates(&self, ship: &str, hostile: &str, seed: u64) -> usize {
        let mut pools = match self.get_or_build_pools(false, None, None) {
            Some(p) => p,
            None => return 0,
        };
        self.count_candidates_from_pools(&mut pools, ship, hostile, seed)
    }

    /// Like [count_candidates] but uses registry for officers (no reload).
    pub fn count_candidates_from_registry(
        &self,
        registry: &DataRegistry,
        ship: &str,
        hostile: &str,
        seed: u64,
        profile_id: Option<&str>,
    ) -> usize {
        let mut pools = match self.get_or_build_pools(true, Some(registry), profile_id) {
            Some(p) => p,
            None => return 0,
        };
        self.count_candidates_from_pools(&mut pools, ship, hostile, seed)
    }

    /// How many candidates [`Self::generate_candidates_from_registry`] would produce for this
    /// strategy (including `max_candidates` early-stop). Used for optimize auto-routing.
    pub fn effective_run_candidate_count_from_registry(
        &self,
        registry: &DataRegistry,
        ship: &str,
        hostile: &str,
        seed: u64,
        profile_id: Option<&str>,
    ) -> usize {
        let mut pools = match self.get_or_build_pools(true, Some(registry), profile_id) {
            Some(p) => p,
            None => return 0,
        };
        self.effective_run_candidate_count_from_pools(&mut pools, ship, hostile, seed)
    }

    fn effective_run_candidate_count_from_pools(
        &self,
        pools: &mut OfficerPools,
        ship: &str,
        hostile: &str,
        seed: u64,
    ) -> usize {
        if self.strategy.use_seeded_shuffle {
            let base_seed = mix_seed(seed, ship, hostile);
            deterministic_shuffle(&mut pools.captains, base_seed);
            deterministic_shuffle(&mut pools.bridge, base_seed ^ 0x9E37_79B9_7F4A_7C15);
            deterministic_shuffle(&mut pools.below_decks, base_seed ^ 0x517C_C1B7_2722_0A95);
        }

        let min_pool = pools
            .captains
            .len()
            .min(pools.bridge.len())
            .min(pools.below_decks.len());
        let k = self.strategy.below_decks_slots;
        let max_c = Some(
            self.strategy
                .max_candidates
                .unwrap_or(UNCAPPED_CANDIDATE_SAFETY_LIMIT),
        );
        if min_pool <= self.strategy.exhaustive_pool_threshold {
            exhaustive_count(&pools.captains, &pools.bridge, &pools.below_decks, max_c, k)
        } else {
            sampled_count(
                &pools.captains,
                &pools.bridge,
                &pools.below_decks,
                &self.strategy,
                mix_seed(seed ^ 0xA5A5_A5A5_A5A5_A5A5, ship, hostile),
                max_c,
                k,
            )
        }
    }

    fn count_candidates_from_pools(
        &self,
        pools: &mut OfficerPools,
        ship: &str,
        hostile: &str,
        seed: u64,
    ) -> usize {
        if self.strategy.use_seeded_shuffle {
            let base_seed = mix_seed(seed, ship, hostile);
            deterministic_shuffle(&mut pools.captains, base_seed);
            deterministic_shuffle(&mut pools.bridge, base_seed ^ 0x9E37_79B9_7F4A_7C15);
            deterministic_shuffle(&mut pools.below_decks, base_seed ^ 0x517C_C1B7_2722_0A95);
        }

        let min_pool = pools
            .captains
            .len()
            .min(pools.bridge.len())
            .min(pools.below_decks.len());
        let k = self.strategy.below_decks_slots;
        if min_pool <= self.strategy.exhaustive_pool_threshold {
            exhaustive_count(&pools.captains, &pools.bridge, &pools.below_decks, None, k)
        } else {
            sampled_count(
                &pools.captains,
                &pools.bridge,
                &pools.below_decks,
                &self.strategy,
                mix_seed(seed ^ 0xA5A5_A5A5_A5A5_A5A5, ship, hostile),
                None,
                k,
            )
        }
    }
}

/// Projected wall-clock seconds per (candidate × simulation) for an exhaustive sweep. Single
/// source of truth for the optimize/estimate cost model and the search-space report; mirrors the
/// `/api/optimize/estimate` projection.
pub const EXHAUSTIVE_SEC_PER_CANDIDATE_SIM: f64 = 4e-9;

/// Exact binomial coefficient C(n, k) in `u128`. Computed incrementally so partial products stay
/// integer-valued and small (no overflow for the few-hundred-officer pools we report on).
fn binomial(n: usize, k: usize) -> u128 {
    if k > n {
        return 0;
    }
    let k = k.min(n - k);
    let mut acc: u128 = 1;
    for i in 0..k {
        acc = acc * (n - i) as u128 / (i as u128 + 1);
    }
    acc
}

/// Legal crew combinations for the given pool sizes: `captains × C(bridge, 2) × C(below, slots)`.
/// This is an upper bound on distinct crews — it ignores the small loss from crews that would
/// reuse the same officer across seats (the optimizer's exact enumerator prunes those). It never
/// saturates, so it stays comparable across stages even when the raw space is astronomically large
/// (unlike the 2M-capped exact counter used by the estimate endpoint).
fn crew_combinations(captains: usize, bridge: usize, below_decks: usize, slots: usize) -> u128 {
    (captains as u128) * binomial(bridge, 2) * binomial(below_decks, slots)
}

/// One progressive filter stage in a [`SearchSpaceReport`].
#[derive(Debug, Clone, serde::Serialize)]
pub struct SearchSpaceStage {
    /// Human-readable stage label (e.g. `"raw (legality only)"`).
    pub label: String,
    /// Captain-pool size after this stage's filters.
    pub captains: usize,
    /// Bridge-pool size after this stage's filters.
    pub bridge: usize,
    /// Below-decks-pool size after this stage's filters.
    pub below_decks: usize,
    /// Legal crew combinations at this stage (see [`crew_combinations`]).
    pub candidates: u128,
}

/// Crew-search-space reduction for one combat scenario: officer-pool sizes and the resulting legal
/// crew count at each progressive optimizer filter — raw legality, then the curation ban list, then
/// the functional eligibility matrix (with its below-decks heuristic fallback). The stages are
/// monotonic (each pool ⊆ the previous), so adjacent differences are the marginal effect of that
/// reduction. Used by the `search-space-report` CLI and documented in
/// `docs/PVE_CREW_SEARCH_SPACE_REDUCTION.md`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct SearchSpaceReport {
    /// Scenario key (snake_case `EnemyType`, e.g. `"red_moving_space"`).
    pub enemy_type: String,
    /// Below-decks slots assumed for the crew-count combinatorics.
    pub below_decks_slots: usize,
    /// Below-decks pool mode used for membership (`strict` is the API default).
    pub pool_mode: String,
    /// `[raw, + ban list, + eligibility]`, in reduction order.
    pub stages: Vec<SearchSpaceStage>,
}

impl SearchSpaceReport {
    /// First (raw) stage.
    pub fn raw(&self) -> &SearchSpaceStage {
        &self.stages[0]
    }

    /// Last (fully filtered, production) stage.
    pub fn final_stage(&self) -> &SearchSpaceStage {
        &self.stages[self.stages.len() - 1]
    }

    /// Projected wall-clock seconds for an exhaustive sweep of the final stage at `sims` per crew.
    pub fn projected_exhaustive_seconds(&self, sims: u32) -> f64 {
        (self.final_stage().candidates as f64) * (sims as f64) * EXHAUSTIVE_SEC_PER_CANDIDATE_SIM
    }
}

/// Compute the [`SearchSpaceReport`] for one scenario from the live registry, applying exactly the
/// same per-seat predicates the optimizer's pool builder uses ([`build_officer_pools_from_registry`]):
/// seat legality, the ban list, and the eligibility matrix. No roster filter is applied, so this
/// reports the full-catalog space (the per-profile owned-roster narrowing is a separate reducer).
pub fn search_space_reduction_report(
    registry: &DataRegistry,
    enemy: EnemyType,
    mode: BelowDecksPoolMode,
    below_decks_slots: usize,
) -> SearchSpaceReport {
    search_space_reduction_report_for_tags(registry, &[enemy], mode, below_decks_slots)
}

/// Multi-tag variant of [`search_space_reduction_report`] for additive modes (e.g. `[GroupArmadas, Waves]`).
pub fn search_space_reduction_report_for_tags(
    registry: &DataRegistry,
    enemies: &[EnemyType],
    mode: BelowDecksPoolMode,
    below_decks_slots: usize,
) -> SearchSpaceReport {
    let fallback = [EnemyType::RedMovingSpace];
    let tags = if enemies.is_empty() {
        &fallback[..]
    } else {
        enemies
    };
    let primary = tags[0];
    let officers: Vec<&Officer> = registry
        .officers()
        .iter()
        .filter(|o| !o.name.trim().is_empty())
        .collect();

    let pvp_mode = tags
        .iter()
        .any(|e| matches!(e, EnemyType::PvpSpace | EnemyType::PvpStation));
    let matrix = registry.eligibility_matrix().map(|m| m.as_ref());

    let raw_captain = |o: &Officer| officer_has_captain_ability(o);
    let raw_bridge = |o: &Officer| can_fill_position(o, Position::Bridge);
    let raw_below = |o: &Officer| {
        can_fill_position(o, Position::BelowDecks) && keep_below_decks_for_mode(o, mode)
    };

    let count = |pred: &dyn Fn(&Officer) -> bool| officers.iter().filter(|o| pred(o)).count();

    let stage = |label: &str,
                 cap: &dyn Fn(&Officer) -> bool,
                 brg: &dyn Fn(&Officer) -> bool,
                 bd: &dyn Fn(&Officer) -> bool|
     -> SearchSpaceStage {
        let captains = count(cap);
        let bridge = count(brg);
        let below_decks = count(bd);
        SearchSpaceStage {
            label: label.to_string(),
            captains,
            bridge,
            below_decks,
            candidates: crew_combinations(captains, bridge, below_decks, below_decks_slots),
        }
    };

    // Stage 1 — raw legality only (no bans, no eligibility).
    let raw = stage("raw (legality only)", &raw_captain, &raw_bridge, &raw_below);

    // Stage 2 — + curation ban list, per seat and mode (data/optimizer/officer_ban_list.csv).
    let banned = |slot: &'static str| {
        move |o: &Officer| !crate::data::officer_ban::is_banned(&o.id, slot, pvp_mode)
    };
    let bans = stage(
        "+ ban list",
        &|o| raw_captain(o) && banned("captain")(o),
        &|o| raw_bridge(o) && banned("officer")(o),
        &|o| raw_below(o) && banned("below_decks")(o),
    );

    // Stage 3 — + functional eligibility (matrix verdict + below-decks heuristic fallback). This is
    // the production pool. `is_eligible_for_optimization_for_tags` also re-applies the ban check.
    let eligible = |o: &Officer, slot: &str| {
        is_eligible_for_optimization_for_tags(o, slot, tags, matrix, pvp_mode)
    };
    let eligibility = stage(
        "+ eligibility (matrix + heuristic)",
        &|o| raw_captain(o) && eligible(o, "captain"),
        &|o| raw_bridge(o) && eligible(o, "officer"),
        &|o| raw_below(o) && eligible(o, "below_decks"),
    );

    SearchSpaceReport {
        enemy_type: EligibilityScenario::from_enemy_type(primary)
            .as_key()
            .to_string(),
        below_decks_slots,
        pool_mode: format!("{mode:?}").to_lowercase(),
        stages: vec![raw, bans, eligibility],
    }
}

/// Abbreviate a large count with a magnitude suffix (K/M/B/T/Q); exact below 1,000.
fn abbrev_count(n: u128) -> String {
    let f = n as f64;
    let (div, suffix) = if f >= 1e15 {
        (1e15, "Q")
    } else if f >= 1e12 {
        (1e12, "T")
    } else if f >= 1e9 {
        (1e9, "B")
    } else if f >= 1e6 {
        (1e6, "M")
    } else if f >= 1e3 {
        (1e3, "K")
    } else {
        return n.to_string();
    };
    format!("{:.2} {suffix}", f / div)
}

/// Human-readable wall-clock duration from seconds (s → min → h → days → years).
fn human_duration(seconds: f64) -> String {
    if seconds < 90.0 {
        format!("{seconds:.1} s")
    } else if seconds < 5_400.0 {
        format!("{:.1} min", seconds / 60.0)
    } else if seconds < 172_800.0 {
        format!("{:.1} h", seconds / 3_600.0)
    } else if seconds < 63_072_000.0 {
        format!("{:.1} days", seconds / 86_400.0)
    } else {
        format!("{:.1} years", seconds / 31_536_000.0)
    }
}

/// Render per-scenario [`SearchSpaceReport`]s as a Markdown fragment: a header line, a legal-crews
/// table (raw → ban list → eligibility, with the reduction factor and projected exhaustive runtime
/// at `sims` per crew), and an officer-pool table (raw → final per seat). Shared by the
/// `search-space-report` CLI so the committed measurement doc is reproducible from one command.
pub fn render_search_space_report_markdown(reports: &[SearchSpaceReport], sims: u32) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    let Some(first) = reports.first() else {
        return "_(no scenarios)_\n".to_string();
    };
    let per_candidate_sim = EXHAUSTIVE_SEC_PER_CANDIDATE_SIM;
    let _ = writeln!(
        out,
        "Below-decks slots: {} · pool mode: {} · exhaustive runtime @ {sims} sims/crew \
         ({per_candidate_sim:e} s per candidate-sim).\n",
        first.below_decks_slots, first.pool_mode
    );

    let _ = writeln!(out, "### Legal crews per stage\n");
    let _ = writeln!(
        out,
        "| Scenario | Raw | + ban list | + eligibility | Reduction | Exhaustive time |"
    );
    let _ = writeln!(out, "|---|--:|--:|--:|--:|--:|");
    for r in reports {
        let raw = r.raw().candidates;
        let banned = r.stages[1].candidates;
        let final_c = r.final_stage().candidates;
        let reduction = if final_c == 0 {
            "—".to_string()
        } else {
            format!("{:.1}×", raw as f64 / final_c as f64)
        };
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} |",
            r.enemy_type,
            abbrev_count(raw),
            abbrev_count(banned),
            abbrev_count(final_c),
            reduction,
            human_duration(r.projected_exhaustive_seconds(sims)),
        );
    }

    let _ = writeln!(out, "\n### Officer-pool sizes (raw → final)\n");
    let _ = writeln!(out, "| Scenario | Captains | Bridge | Below-decks |");
    let _ = writeln!(out, "|---|--:|--:|--:|");
    for r in reports {
        let raw = r.raw();
        let fin = r.final_stage();
        let _ = writeln!(
            out,
            "| {} | {} → {} | {} → {} | {} → {} |",
            r.enemy_type,
            raw.captains,
            fin.captains,
            raw.bridge,
            fin.bridge,
            raw.below_decks,
            fin.below_decks,
        );
    }

    out
}

#[derive(Copy, Clone)]
enum Position {
    Bridge,
    BelowDecks,
}

/// True if the officer has at least one captain-slot ability (raw legality; ignores bans).
fn officer_has_captain_ability(officer: &Officer) -> bool {
    officer
        .abilities
        .iter()
        .any(|ability| ability.slot == "captain")
}

fn is_captain_eligible(officer: &Officer) -> bool {
    officer_has_captain_ability(officer)
        && !crate::data::officer_ban::is_captain_banned_any_mode(&officer.id)
}

/// True if `name` equals captain or any bridge officer (distinct-officer checks).
#[inline]
fn name_conflicts_bridge_captain(name: &str, captain: &str, b1: &str, b2: &str) -> bool {
    name == captain || name == b1 || name == b2
}

#[inline]
fn below_selection_ok<'a>(
    names: impl IntoIterator<Item = &'a str>,
    captain: &str,
    b1: &str,
    b2: &str,
) -> bool {
    // Below-decks tuples are tiny (at most seven slots). Keep seen names on the stack so candidate
    // generation and count-only estimates perform no per-combination allocation or hashing.
    let mut seen = [""; MAX_BELOW_DECKS_SLOTS];
    for (seen_len, n) in names.into_iter().enumerate() {
        if seen_len >= seen.len() {
            return false;
        }
        if name_conflicts_bridge_captain(n, captain, b1, b2) || seen[..seen_len].contains(&n) {
            return false;
        }
        seen[seen_len] = n;
    }
    true
}

/// Index pairs over `0..n` in colexicographic order: (0,1), (0,2), (1,2), (0,3), (1,3), (2,3), …
///
/// Colex grows both indices together, so any prefix of the sequence covers a balanced prefix of
/// the pool. Lexicographic order pins `i = 0` for the first `n - 1` pairs, which would re-create
/// for bridge slot 1 the single-officer bias that cell round-robin exists to remove.
fn colex_pairs(n: usize) -> impl Iterator<Item = (usize, usize)> {
    (1..n).flat_map(|j| (0..j).map(move |i| (i, j)))
}

/// The `rank`-th k-combination of `0..m`, in lexicographic order. Inverse of the position a
/// combination holds in [`for_each_combination_indices`]. `rank` must be below `C(m, k)`.
fn unrank_combination(mut rank: u128, m: usize, k: usize) -> Vec<usize> {
    let mut out = Vec::with_capacity(k);
    let mut remaining = k;
    let mut x = 0_usize;
    while remaining > 0 && x < m {
        // Combinations whose smallest unused element is exactly `x`.
        let c = binomial(m - x - 1, remaining - 1);
        if rank < c {
            out.push(x);
            remaining -= 1;
        } else {
            rank -= c;
        }
        x += 1;
    }
    out
}

/// Odd 64-bit constant near 2^64/φ. Multiplying a cell ordinal by it and reducing modulo the
/// cell's combination count gives a low-discrepancy start rank — successive cells land far
/// apart in combination space.
const CELL_RANK_STEP: u128 = 0x9E37_79B9_7F4A_7C15;

/// One (captain, bridge pair) cell of the candidate space, with a cursor over the cell's
/// below-decks combinations.
struct CandidateCell {
    captain: usize,
    b1: usize,
    b2: usize,
    /// Below-decks pool indices legal for this cell, in pool order.
    available: Vec<usize>,
    /// Number of k-combinations over `available`.
    total: u128,
    /// Rank of the next combination to try; wraps at `total`.
    next_rank: u128,
    /// Combinations this cell has already offered, legal or not.
    tried: u128,
}

impl CandidateCell {
    fn new(
        captain: usize,
        b1: usize,
        b2: usize,
        available: Vec<usize>,
        k: usize,
        ordinal: u64,
        prefer_first_combination: bool,
    ) -> Self {
        let total = binomial(available.len(), k);
        // Stagger the starting combination per cell. Without this, a pass that takes one crew per
        // cell hands every cell its lowest-index below-decks tuple, so a budget spread across
        // captains would collapse below-decks variety instead.
        let next_rank = if total == 0 || prefer_first_combination {
            0
        } else {
            (u128::from(ordinal).wrapping_mul(CELL_RANK_STEP)) % total
        };
        Self {
            captain,
            b1,
            b2,
            available,
            total,
            next_rank,
            tried: 0,
        }
    }

    /// The cell's next legal crew, or `None` once every combination has been offered.
    fn next_crew(
        &mut self,
        captains: &[String],
        bridge: &[String],
        below_decks: &[String],
        k: usize,
    ) -> Option<CrewCandidate> {
        let m = self.available.len();
        while self.tried < self.total {
            let positions = unrank_combination(self.next_rank, m, k);
            self.next_rank = (self.next_rank + 1) % self.total;
            self.tried += 1;

            let captain = &captains[self.captain];
            let b1 = &bridge[self.b1];
            let b2 = &bridge[self.b2];
            if !below_selection_ok(
                positions
                    .iter()
                    .map(|&p| below_decks[self.available[p]].as_str()),
                captain,
                b1,
                b2,
            ) {
                continue;
            }
            let bd: Vec<String> = positions
                .iter()
                .map(|&p| below_decks[self.available[p]].clone())
                .collect();
            return Some(CrewCandidate {
                captain: captain.clone(),
                bridge: vec![b1.clone(), b2.clone()],
                below_decks: bd,
            });
        }
        None
    }
}

/// Fill a capped candidate budget by visiting (captain, bridge pair) cells round-robin.
///
/// Cells are ordered bridge-pair-major and captain-minor, and each pass takes at most one crew
/// per cell, so a budget of N reaches `min(N, cells)` distinct (captain, bridge pair) cells
/// before any cell contributes a second crew.
///
/// The nested captain-major walk this replaces spent the whole budget inside the first cell
/// whenever that cell had more below-decks combinations than the budget — the normal case, since
/// one cell over a 51-officer below-decks pool offers thousands of combinations against a default
/// budget of 128. The optimizer therefore proposed crews for exactly one captain, which is why
/// the stratified-random control beat tiered on the method benchmark. See
/// `docs/CREW_OPTIMIZATION_METHODS.md`.
///
/// `bd_for_cell` supplies the below-decks pool indices legal for a cell, letting the exhaustive,
/// stride-sampled, and learned-sampling callers share this ordering.
fn round_robin_candidates(
    captains: &[String],
    bridge: &[String],
    below_decks: &[String],
    below_decks_slots: usize,
    max_candidates: usize,
    prefer_first_combination: bool,
    bd_for_cell: &mut dyn FnMut(&str, &str, &str) -> Vec<usize>,
) -> Vec<CrewCandidate> {
    let mut out = Vec::with_capacity(max_candidates.min(4096));
    if max_candidates == 0 || captains.is_empty() || bridge.len() < 2 {
        return out;
    }
    let k = below_decks_slots;

    // Pass 1 builds each cell and takes its first crew. Only cells that produced one are kept, so
    // live cells never outnumber the budget and barren cells are never revisited.
    let mut live: Vec<CandidateCell> = Vec::new();
    let mut ordinal: u64 = 0;
    'pass1: for (i, j) in colex_pairs(bridge.len()) {
        let (b1, b2) = (&bridge[i], &bridge[j]);
        if b1 == b2 {
            continue;
        }
        for (ci, captain) in captains.iter().enumerate() {
            if b1 == captain || b2 == captain {
                continue;
            }
            let available = bd_for_cell(captain.as_str(), b1.as_str(), b2.as_str());
            if available.len() < k {
                continue;
            }
            let mut cell =
                CandidateCell::new(ci, i, j, available, k, ordinal, prefer_first_combination);
            ordinal += 1;
            if let Some(crew) = cell.next_crew(captains, bridge, below_decks, k) {
                out.push(crew);
                live.push(cell);
                if out.len() >= max_candidates {
                    break 'pass1;
                }
            }
        }
    }

    // Later passes take one more crew per still-productive cell, in the same cell order.
    while out.len() < max_candidates && !live.is_empty() {
        let mut progressed = false;
        live.retain_mut(|cell| {
            if out.len() >= max_candidates {
                return true;
            }
            match cell.next_crew(captains, bridge, below_decks, k) {
                Some(crew) => {
                    out.push(crew);
                    progressed = true;
                    true
                }
                None => false,
            }
        });
        if !progressed {
            break;
        }
    }

    out
}

#[cfg(test)]
thread_local! {
    static COMBINATION_LEAVES_VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// All k-combinations of indices in `0..n` (strictly increasing index tuples).
#[cfg(test)]
fn for_each_combination_indices(n: usize, k: usize, mut visit: impl FnMut(&[usize])) {
    for_each_combination_indices_while(n, k, |indices| {
        visit(indices);
        true
    });
}

/// Return early when the visitor declines further combinations.
fn for_each_combination_indices_while(
    n: usize,
    k: usize,
    mut visit: impl FnMut(&[usize]) -> bool,
) -> bool {
    if k == 0 {
        return visit(&[]);
    }
    if k > n || k > MAX_BELOW_DECKS_SLOTS {
        return true;
    }
    let mut cur = [0usize; MAX_BELOW_DECKS_SLOTS];
    fn rec(
        n: usize,
        k: usize,
        start: usize,
        depth: usize,
        cur: &mut [usize; MAX_BELOW_DECKS_SLOTS],
        visit: &mut impl FnMut(&[usize]) -> bool,
    ) -> bool {
        if depth == k {
            #[cfg(test)]
            COMBINATION_LEAVES_VISITED.with(|visits| visits.set(visits.get() + 1));
            return visit(&cur[..k]);
        }
        // Leave enough remaining values to fill the suffix.
        let remaining = k - depth;
        for i in start..=n - remaining {
            cur[depth] = i;
            if !rec(n, k, i + 1, depth + 1, cur, visit) {
                return false;
            }
        }
        true
    }
    rec(n, k, 0, 0, &mut cur, &mut visit)
}

fn can_fill_position(officer: &Officer, position: Position) -> bool {
    let Some(slot) = officer.slot.as_deref() else {
        return true;
    };

    match slot.to_ascii_lowercase().as_str() {
        "captain" => matches!(position, Position::Bridge),
        "bridge" | "officer" => matches!(position, Position::Bridge),
        "below_decks" => matches!(position, Position::BelowDecks),
        _ => true,
    }
}

fn exhaustive_candidates(
    captains: &[String],
    bridge: &[String],
    below_decks: &[String],
    max_candidates: Option<usize>,
    below_decks_slots: usize,
) -> Vec<CrewCandidate> {
    let n_bd = below_decks.len();
    if below_decks_slots > n_bd {
        return Vec::new();
    }
    // Spread both explicit and implicit budgets across cells. An omitted maximum has a
    // finite ceiling, so a large roster cannot materialize its entire combination space.
    let max = max_candidates.unwrap_or(UNCAPPED_CANDIDATE_SAFETY_LIMIT);
    let mut bd_for_cell = |captain: &str, b1: &str, b2: &str| -> Vec<usize> {
        (0..n_bd)
            .filter(|&i| !name_conflicts_bridge_captain(below_decks[i].as_str(), captain, b1, b2))
            .collect()
    };
    round_robin_candidates(
        captains,
        bridge,
        below_decks,
        below_decks_slots,
        max,
        false,
        &mut bd_for_cell,
    )
}

fn exhaustive_count(
    captains: &[String],
    bridge: &[String],
    below_decks: &[String],
    max_count: Option<usize>,
    below_decks_slots: usize,
) -> usize {
    const ESTIMATE_CAP: usize = 2_000_000;
    if max_count == Some(0) {
        return 0;
    }
    let mut count = 0_usize;
    let n_bd = below_decks.len();
    if below_decks_slots > n_bd {
        return 0;
    }

    for captain in captains {
        for (i, b1) in bridge.iter().enumerate() {
            if b1 == captain {
                continue;
            }
            for b2 in bridge.iter().skip(i + 1) {
                if b2 == captain || b2 == b1 {
                    continue;
                }
                // The cap is enforced inside the combination walk, not after it. Checking only at
                // the cell boundary overshot to the end of the current (captain, bridge pair) —
                // `Some(1)` reported a whole cell — and the optimize auto-router reads this count.
                let hit_cap =
                    !for_each_combination_indices_while(n_bd, below_decks_slots, |idxs| {
                        if !below_selection_ok(
                            idxs.iter().map(|&i| below_decks[i].as_str()),
                            captain,
                            b1,
                            b2,
                        ) {
                            return true;
                        }
                        count += 1;
                        max_count.is_none_or(|cap| count < cap)
                    });
                if hit_cap {
                    return count;
                }
                if count >= ESTIMATE_CAP {
                    return ESTIMATE_CAP;
                }
            }
        }
    }

    count
}

#[allow(clippy::too_many_arguments)]
fn sampled_candidates(
    captains: &[String],
    bridge: &[String],
    below_decks: &[String],
    strategy: &CandidateStrategy,
    seed: u64,
    below_decks_slots: usize,
    hostile: &str,
    ship: &str,
) -> Vec<CrewCandidate> {
    use crate::optimizer::officer_learning::RngExt as LearningRngExt;

    let captain_limit = strategy.large_pool_captain_limit.max(1).min(captains.len());
    let bridge_limit = strategy.large_pool_bridge_limit.max(2).min(bridge.len());

    // RNG adapter for officer_learning::RngExt
    struct CgRng {
        state: u64,
    }
    impl LearningRngExt for CgRng {
        fn index(&mut self, n: usize) -> usize {
            if n == 0 {
                return 0;
            }
            self.state = self
                .state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.state as usize) % n
        }
        fn next_f64(&mut self) -> f64 {
            self.state = self
                .state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.state >> 11) as f64 / (u64::MAX as f64 + 1.0)
        }
    }
    let mut rng = CgRng { state: seed };

    let use_learning = strategy.learned_officer_scores.is_some();
    let stride = ((seed as usize) % 5) + 1;

    // Both explicit and implicit budgets are spread across cells. A learned sample is the
    // first combination in its cell, followed by other legal combinations if budget remains.
    let max = strategy
        .max_candidates
        .unwrap_or(UNCAPPED_CANDIDATE_SAFETY_LIMIT);
    let mut bd_for_cell = |captain: &str, b1: &str, b2: &str| -> Vec<usize> {
        if !use_learning {
            return (0..below_decks.len())
                .step_by(stride)
                .filter(|&i| {
                    !name_conflicts_bridge_captain(below_decks[i].as_str(), captain, b1, b2)
                })
                .collect();
        }
        let mut available_idx: Vec<usize> = Vec::new();
        let mut available_names: Vec<String> = Vec::new();
        for (i, name) in below_decks.iter().enumerate() {
            if !name_conflicts_bridge_captain(name.as_str(), captain, b1, b2) {
                available_idx.push(i);
                available_names.push(name.clone());
            }
        }
        if available_idx.len() < below_decks_slots {
            return Vec::new();
        }
        let mut selected: Vec<usize> = strategy
            .learned_officer_scores
            .as_ref()
            .expect("scores set when use_learning is true")
            .epsilon_greedy_sample(&available_names, below_decks_slots, hostile, ship, &mut rng)
            .iter()
            .map(|&si| available_idx[si])
            .collect();
        // Keep the learned choice first, then make the rest of the legal pool available
        // for later round-robin passes instead of limiting the cell to one crew.
        selected.sort_unstable();
        let selected_set: HashSet<usize> = selected.iter().copied().collect();
        selected.extend(
            available_idx
                .into_iter()
                .filter(|i| !selected_set.contains(i)),
        );
        selected
    };
    round_robin_candidates(
        &captains[..captain_limit],
        &bridge[..bridge_limit],
        below_decks,
        below_decks_slots,
        max,
        use_learning,
        &mut bd_for_cell,
    )
}

fn sampled_count(
    captains: &[String],
    bridge: &[String],
    below_decks: &[String],
    strategy: &CandidateStrategy,
    seed: u64,
    max_count: Option<usize>,
    below_decks_slots: usize,
) -> usize {
    if max_count == Some(0) {
        return 0;
    }
    let captain_limit = strategy.large_pool_captain_limit.max(1).min(captains.len());
    let bridge_limit = strategy.large_pool_bridge_limit.max(2).min(bridge.len());
    let mut count = 0_usize;
    // Learned sampling makes the full legal pool available after its preferred first
    // combination; count that same space instead of the legacy stride subset.
    let stride = if strategy.learned_officer_scores.is_some() {
        1
    } else {
        ((seed as usize) % 5) + 1
    };
    const ESTIMATE_CAP: usize = 2_000_000;

    for captain in captains.iter().take(captain_limit) {
        for (bi, b1) in bridge.iter().take(bridge_limit).enumerate() {
            if b1 == captain {
                continue;
            }
            for b2 in bridge.iter().take(bridge_limit).skip(bi + 1) {
                if b2 == captain || b2 == b1 {
                    continue;
                }
                let below_indices: Vec<usize> = (0..below_decks.len())
                    .step_by(stride)
                    .filter(|&i| {
                        !name_conflicts_bridge_captain(below_decks[i].as_str(), captain, b1, b2)
                    })
                    .collect();
                let m = below_indices.len();
                if below_decks_slots > m {
                    continue;
                }
                for_each_combination_indices_while(m, below_decks_slots, |pos| {
                    if !below_selection_ok(
                        pos.iter()
                            .map(|&pi| below_decks[below_indices[pi]].as_str()),
                        captain,
                        b1,
                        b2,
                    ) {
                        return true;
                    }
                    count += 1;
                    max_count.is_none_or(|cap| count < cap)
                });
                if let Some(cap) = max_count {
                    if count >= cap {
                        return cap;
                    }
                }
                if count >= ESTIMATE_CAP {
                    return ESTIMATE_CAP;
                }
            }
        }
    }

    count
}

fn deterministic_shuffle<T>(items: &mut [T], seed: u64) {
    if items.len() < 2 {
        return;
    }

    let mut state = seed;
    for index in (1..items.len()).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let swap_index = (state as usize) % (index + 1);
        items.swap(index, swap_index);
    }
}

fn mix_seed(seed: u64, ship: &str, hostile: &str) -> u64 {
    let mut value = seed ^ 0x9E37_79B9_7F4A_7C15;
    for byte in ship.bytes().chain(hostile.bytes()) {
        value ^= u64::from(byte)
            .wrapping_add(0x9E37_79B9)
            .wrapping_add(value << 6)
            .wrapping_add(value >> 2);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::{
        build_officer_pools_from_registry, narrow_officer_pools_for_constraints,
        pool_display_name_norm, resolve_below_decks_slots, BelowDecksPoolMode, CandidateStrategy,
        CrewGenerator, CrewSlotUnlock, MAX_BELOW_DECKS_SLOTS,
    };
    use crate::data::data_registry::DataRegistry;
    use crate::data::heuristics::{
        below_decks_combat_relevance_rank, has_loot_below_decks_slot_ability,
        has_pvp_below_decks_slot_ability, BelowDecksCombatRelevanceRank,
    };
    use crate::optimizer::constraints::{CrewSearchConstraints, OfficerGroupConstraint};

    #[test]
    fn binomial_matches_known_values() {
        assert_eq!(super::binomial(5, 0), 1);
        assert_eq!(super::binomial(5, 5), 1);
        assert_eq!(super::binomial(5, 2), 10);
        assert_eq!(super::binomial(10, 3), 120);
        assert_eq!(super::binomial(242, 2), 29_161);
        // k > n is empty.
        assert_eq!(super::binomial(3, 5), 0);
        // Symmetry C(n,k) == C(n,n-k).
        assert_eq!(super::binomial(50, 3), super::binomial(50, 47));
    }

    /// Named pools big enough that a capped budget cannot cover the space.
    fn synthetic_pools(
        captains: usize,
        bridge: usize,
        below: usize,
    ) -> (Vec<String>, Vec<String>, Vec<String>) {
        (
            (0..captains).map(|i| format!("cap{i}")).collect(),
            (0..bridge).map(|i| format!("br{i}")).collect(),
            (0..below).map(|i| format!("bd{i}")).collect(),
        )
    }

    #[test]
    fn omitted_max_candidates_has_a_bounded_generation_ceiling() {
        // 2 captains × C(5,2) bridge pairs × C(16,3) below-decks sets = 11,200.
        // This scaled fixture reproduces the unbounded path without allocating a large roster.
        let (captains, bridge, below) = synthetic_pools(2, 5, 16);
        let crews = super::exhaustive_candidates(&captains, &bridge, &below, None, 3);
        assert_eq!(crews.len(), 10_000);
    }

    #[test]
    fn capped_exhaustive_count_stops_visiting_combinations_at_the_cap() {
        let (captains, bridge, below) = synthetic_pools(1, 2, 20);
        super::COMBINATION_LEAVES_VISITED.with(|visits| visits.set(0));
        assert_eq!(
            super::exhaustive_count(&captains, &bridge, &below, Some(10), 6),
            10
        );
        super::COMBINATION_LEAVES_VISITED.with(|visits| {
            assert_eq!(
                visits.get(),
                10,
                "the cap must stop traversal, not only counting"
            )
        });
    }

    #[test]
    fn capped_sampled_count_stops_visiting_combinations_at_the_cap() {
        let (captains, bridge, below) = synthetic_pools(1, 2, 20);
        let strategy = CandidateStrategy::default();
        super::COMBINATION_LEAVES_VISITED.with(|visits| visits.set(0));
        assert_eq!(
            super::sampled_count(&captains, &bridge, &below, &strategy, 0, Some(10), 6),
            10
        );
        super::COMBINATION_LEAVES_VISITED.with(|visits| {
            assert_eq!(
                visits.get(),
                10,
                "the cap must stop traversal, not only counting"
            )
        });
    }

    #[test]
    fn learned_sampling_can_fill_beyond_one_crew_per_cell() {
        let (captains, bridge, below) = synthetic_pools(2, 4, 6);
        let strategy = CandidateStrategy {
            max_candidates: Some(20),
            learned_officer_scores: Some(
                crate::optimizer::officer_learning::OfficerPerformanceScores::new(),
            ),
            ..CandidateStrategy::default()
        };
        let crews = super::sampled_candidates(
            &captains, &bridge, &below, &strategy, 7, 2, "hostile", "ship",
        );
        assert_eq!(crews.len(), 20);
        let unique: std::collections::HashSet<_> = crews
            .iter()
            .map(crate::optimizer::monte_carlo::crew_candidate_stable_hash)
            .collect();
        assert_eq!(unique.len(), crews.len());
        assert_eq!(
            super::sampled_count(&captains, &bridge, &below, &strategy, 7, Some(20), 2),
            crews.len(),
            "auto-routing must count the same learned candidate space"
        );
    }

    #[test]
    fn unrank_combination_walks_the_same_order_as_enumeration() {
        for (m, k) in [(6_usize, 3_usize), (7, 2), (5, 5), (9, 1), (4, 0)] {
            let mut enumerated: Vec<Vec<usize>> = Vec::new();
            super::for_each_combination_indices(m, k, |idx| enumerated.push(idx.to_vec()));
            assert_eq!(
                enumerated.len() as u128,
                super::binomial(m, k),
                "C({m},{k}) should match the enumeration length"
            );
            for (rank, expected) in enumerated.iter().enumerate() {
                assert_eq!(
                    &super::unrank_combination(rank as u128, m, k),
                    expected,
                    "rank {rank} of C({m},{k})"
                );
            }
        }
    }

    #[test]
    fn colex_pairs_cover_every_pair_once_and_grow_both_indices() {
        let pairs: Vec<(usize, usize)> = super::colex_pairs(6).collect();
        assert_eq!(pairs.len(), super::binomial(6, 2) as usize);
        let unique: std::collections::HashSet<(usize, usize)> = pairs.iter().copied().collect();
        assert_eq!(unique.len(), pairs.len(), "no pair repeats");
        assert!(pairs.iter().all(|&(i, j)| i < j));
        // A prefix uses a balanced prefix of the pool: the first three pairs touch officers 0..2,
        // where lexicographic order would have pinned i = 0 across all of them.
        assert_eq!(&pairs[..3], &[(0, 1), (0, 2), (1, 2)]);
    }

    /// Regression for the truncation bias: a capped budget must span the captain pool rather than
    /// exhaust the first captain's below-decks combinations. Before stratified truncation this
    /// returned crews for exactly one captain.
    #[test]
    fn capped_budget_spreads_across_captains_and_bridge() {
        let (captains, bridge, below) = synthetic_pools(8, 10, 20);
        let max = 64;
        let crews = super::exhaustive_candidates(&captains, &bridge, &below, Some(max), 3);
        assert_eq!(crews.len(), max, "budget should be filled");

        let seen_captains: std::collections::BTreeSet<&str> =
            crews.iter().map(|c| c.captain.as_str()).collect();
        assert_eq!(
            seen_captains.len(),
            captains.len(),
            "a budget of {max} over {} captains should reach every captain, saw {seen_captains:?}",
            captains.len()
        );

        let seen_bridge: std::collections::BTreeSet<&str> = crews
            .iter()
            .flat_map(|c| c.bridge.iter().map(|s| s.as_str()))
            .collect();
        assert!(
            seen_bridge.len() >= 4,
            "bridge slots should vary, saw {seen_bridge:?}"
        );

        // Staggered start ranks keep below-decks variety: every cell handing back its lowest-index
        // tuple would collapse this to exactly the slot count.
        let seen_below: std::collections::BTreeSet<&str> = crews
            .iter()
            .flat_map(|c| c.below_decks.iter().map(|s| s.as_str()))
            .collect();
        assert!(
            seen_below.len() > 3,
            "below-decks officers should vary beyond one tuple, saw {seen_below:?}"
        );
    }

    #[test]
    fn capped_candidates_are_legal_and_distinct() {
        let (captains, bridge, below) = synthetic_pools(6, 8, 12);
        let crews = super::exhaustive_candidates(&captains, &bridge, &below, Some(200), 3);
        let mut seen = std::collections::HashSet::new();
        for crew in &crews {
            assert_eq!(crew.bridge.len(), 2);
            assert_eq!(crew.below_decks.len(), 3);
            let mut all: Vec<&str> = vec![crew.captain.as_str()];
            all.extend(crew.bridge.iter().map(|s| s.as_str()));
            all.extend(crew.below_decks.iter().map(|s| s.as_str()));
            let unique: std::collections::HashSet<&&str> = all.iter().collect();
            assert_eq!(unique.len(), all.len(), "no officer twice in {crew:?}");
            // Below-decks indices are strictly increasing, so the tuple is canonical and the whole
            // crew should appear at most once.
            let mut key = all.clone();
            key.sort_unstable();
            assert!(seen.insert(key), "duplicate crew {crew:?}");
        }
    }

    #[test]
    fn capped_generation_is_deterministic_and_counts_match_the_cap() {
        let (captains, bridge, below) = synthetic_pools(5, 7, 9);
        for max in [1_usize, 17, 128] {
            let a = super::exhaustive_candidates(&captains, &bridge, &below, Some(max), 3);
            let b = super::exhaustive_candidates(&captains, &bridge, &below, Some(max), 3);
            assert_eq!(a, b, "same inputs should give the same order");
            assert_eq!(
                a.len(),
                super::exhaustive_count(&captains, &bridge, &below, Some(max), 3),
                "generated count should match the counter at cap {max}"
            );
        }
    }

    /// A budget past the size of the space must still return the whole space, exactly once each.
    #[test]
    fn capped_budget_beyond_the_space_returns_every_crew() {
        let (captains, bridge, below) = synthetic_pools(3, 4, 5);
        let uncapped = super::exhaustive_candidates(&captains, &bridge, &below, None, 3);
        let capped =
            super::exhaustive_candidates(&captains, &bridge, &below, Some(uncapped.len() * 4), 3);
        assert_eq!(capped.len(), uncapped.len());

        let key = |c: &super::CrewCandidate| {
            let mut k = vec![c.captain.clone()];
            k.extend(c.bridge.iter().cloned());
            k.extend(c.below_decks.iter().cloned());
            k.sort();
            k
        };
        let left: std::collections::BTreeSet<Vec<String>> = uncapped.iter().map(key).collect();
        let right: std::collections::BTreeSet<Vec<String>> = capped.iter().map(key).collect();
        assert_eq!(left, right, "same crews, only the order differs");
    }

    #[test]
    fn crew_combinations_is_product_of_seat_choices() {
        // captains × C(bridge,2) × C(below,slots)
        assert_eq!(super::crew_combinations(10, 10, 10, 3), 10 * 45 * 120);
        // Too few below-decks officers for the slots → zero legal crews.
        assert_eq!(super::crew_combinations(10, 10, 2, 3), 0);
    }

    #[test]
    fn search_space_report_stages_are_monotonic_and_reduce() {
        let registry = DataRegistry::load().expect("registry");
        let report = super::search_space_reduction_report(
            &registry,
            crate::combat::EnemyType::RedMovingSpace,
            BelowDecksPoolMode::Strict,
            3,
        );
        assert_eq!(report.stages.len(), 3, "raw, +bans, +eligibility");
        assert_eq!(report.enemy_type, "red_moving_space");

        // Each filter stage is a subset of the previous: pool sizes and crew counts never grow.
        for win in report.stages.windows(2) {
            let (prev, next) = (&win[0], &win[1]);
            assert!(next.captains <= prev.captains, "captains monotonic");
            assert!(next.bridge <= prev.bridge, "bridge monotonic");
            assert!(
                next.below_decks <= prev.below_decks,
                "below-decks monotonic"
            );
            assert!(next.candidates <= prev.candidates, "crew count monotonic");
        }

        // The ban list removes at least the known PvE captain bans (Quark, Airiam), so the captain
        // pool strictly shrinks from raw → after-bans; the final space stays non-empty and smaller.
        assert!(
            report.stages[1].captains < report.raw().captains,
            "ban list trims the captain pool"
        );
        assert!(report.final_stage().candidates > 0, "final space non-empty");
        assert!(
            report.final_stage().candidates < report.raw().candidates,
            "filters reduce the overall search space"
        );
    }

    #[test]
    fn formatting_helpers_are_human_readable() {
        assert_eq!(super::abbrev_count(999), "999");
        assert_eq!(super::abbrev_count(1_500), "1.50 K");
        assert_eq!(super::abbrev_count(15_000_000_000_000), "15.00 T");
        assert_eq!(super::human_duration(30.0), "30.0 s");
        assert_eq!(super::human_duration(259_200.0), "3.0 days");
        assert!(super::human_duration(2.0e9).ends_with("years"));
    }

    #[test]
    fn render_markdown_has_tables_and_per_seat_transition() {
        let stage = |captains, bridge, below| super::SearchSpaceStage {
            label: String::new(),
            captains,
            bridge,
            below_decks: below,
            candidates: super::crew_combinations(captains, bridge, below, 3),
        };
        let report = super::SearchSpaceReport {
            enemy_type: "red_moving_space".to_string(),
            below_decks_slots: 3,
            pool_mode: "strict".to_string(),
            stages: vec![
                stage(100, 200, 150),
                stage(98, 198, 120),
                stage(90, 150, 60),
            ],
        };
        let md = super::render_search_space_report_markdown(&[report], 50);
        assert!(md.contains("### Legal crews per stage"));
        assert!(md.contains("### Officer-pool sizes"));
        assert!(md.contains("red_moving_space"));
        assert!(
            md.contains("100 → 90"),
            "captain raw→final transition shown"
        );
        assert!(
            md.contains("150 → 60"),
            "below-decks raw→final transition shown"
        );
    }

    #[test]
    fn strict_below_decks_orders_combat_before_other_ranks() {
        let registry = DataRegistry::load().expect("registry");
        let pools = build_officer_pools_from_registry(
            &registry,
            BelowDecksPoolMode::Strict,
            None,
            Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
            3,
            None,
        )
        .expect("pools");

        let by_norm: std::collections::HashMap<String, &crate::data::officer::Officer> = registry
            .officers()
            .iter()
            .map(|o| (pool_display_name_norm(&o.name), o))
            .collect();

        // Curated-priority officers are floated to the very top regardless of combat-relevance
        // tier, so the combat-before-other invariant only applies among non-curated officers.
        let curated: std::collections::HashSet<String> =
            crate::data::below_decks_priority::curated_below_decks_priority()
                .iter()
                .map(|n| pool_display_name_norm(n))
                .collect();
        let mut seen_non_combat_tier = false;
        for name in &pools.below_decks {
            let norm = pool_display_name_norm(name);
            if curated.contains(&norm) {
                continue;
            }
            let off = by_norm.get(&norm).expect("below-decks pool name resolves");
            let rank = below_decks_combat_relevance_rank(off);
            if rank == BelowDecksCombatRelevanceRank::Combat {
                assert!(
                    !seen_non_combat_tier,
                    "strict pool: combat-ranked officer must appear before ambiguous/economy-only"
                );
            } else {
                seen_non_combat_tier = true;
            }
        }
    }

    #[test]
    fn curated_below_decks_officers_float_to_front_in_priority_order() {
        let registry = DataRegistry::load().expect("registry");
        let pools = build_officer_pools_from_registry(
            &registry,
            BelowDecksPoolMode::Strict,
            None,
            Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
            3,
            None,
        )
        .expect("pools");

        let curated_order: Vec<String> =
            crate::data::below_decks_priority::curated_below_decks_priority()
                .iter()
                .map(|n| pool_display_name_norm(n))
                .collect();
        assert!(!curated_order.is_empty(), "curated list should load");

        // The curated officers present in the pool must form a prefix, in curated order, before
        // any non-curated officer.
        let pool_norm: Vec<String> = pools
            .below_decks
            .iter()
            .map(|n| pool_display_name_norm(n))
            .collect();
        let present_curated: Vec<String> = curated_order
            .iter()
            .filter(|c| pool_norm.contains(c))
            .cloned()
            .collect();
        assert!(
            !present_curated.is_empty(),
            "at least one curated below-decks officer should be in the catalog pool"
        );
        let prefix: Vec<String> = pool_norm
            .iter()
            .take(present_curated.len())
            .cloned()
            .collect();
        assert_eq!(
            prefix, present_curated,
            "curated below-decks officers must lead the pool in curated order"
        );
        // First non-curated officer must come after every curated one.
        let first_noncurated = pool_norm
            .iter()
            .position(|n| !curated_order.contains(n))
            .expect("pool has non-curated officers");
        assert_eq!(
            first_noncurated,
            present_curated.len(),
            "no curated officer may appear after a non-curated one"
        );
    }

    #[test]
    fn scenario_filters_exclude_pvp_officers_from_pve_and_loot_officers_from_pvp() {
        let registry = DataRegistry::load().expect("registry");
        let profile = Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS);
        let pve = build_officer_pools_from_registry(
            &registry,
            BelowDecksPoolMode::Relaxed,
            Some(crate::combat::EnemyType::RedMovingSpace),
            profile,
            1,
            None,
        )
        .expect("PvE pools");
        let pvp = build_officer_pools_from_registry(
            &registry,
            BelowDecksPoolMode::Relaxed,
            Some(crate::combat::EnemyType::PvpSpace),
            profile,
            1,
            None,
        )
        .expect("PvP pools");

        let contains = |pool: &[String], name: &str| {
            pool.iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(name))
        };

        assert!(!contains(&pve.below_decks, "Academy Doctor"));
        assert!(contains(&pvp.below_decks, "Academy Doctor"));
        assert!(contains(&pve.below_decks, "The Doctor"));
        assert!(!contains(&pvp.below_decks, "The Doctor"));

        let mut pvp_specific_count = 0;
        let mut loot_count = 0;
        for officer in registry.officers() {
            if has_pvp_below_decks_slot_ability(officer) {
                pvp_specific_count += 1;
                assert!(!contains(&pve.below_decks, &officer.name));
            }
            if has_loot_below_decks_slot_ability(officer) {
                loot_count += 1;
                assert!(!contains(&pvp.below_decks, &officer.name));
            }
        }
        assert!(pvp_specific_count > 0);
        assert!(loot_count > 0);
    }

    #[test]
    fn narrow_pools_returns_none_for_unknown_captain_must_be() {
        let registry = DataRegistry::load().expect("registry");
        let pools = build_officer_pools_from_registry(
            &registry,
            BelowDecksPoolMode::Relaxed,
            None,
            Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
            3,
            None,
        )
        .expect("pools");
        let c = CrewSearchConstraints {
            captain_must_be: vec!["NotARealCaptainNameForKobayashiTest".into()],
            ..Default::default()
        };
        assert!(
            narrow_officer_pools_for_constraints(registry.officer_index(), pools, &c, 3).is_none()
        );
    }

    #[test]
    fn narrow_pools_returns_none_when_group_min_count_unreachable() {
        let registry = DataRegistry::load().expect("registry");
        let pools = build_officer_pools_from_registry(
            &registry,
            BelowDecksPoolMode::Relaxed,
            None,
            Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
            3,
            None,
        )
        .expect("pools");
        let one_officer = registry.officers()[0].name.clone();
        let c = CrewSearchConstraints {
            groups: vec![OfficerGroupConstraint {
                officers: vec![one_officer],
                min_count: 99,
            }],
            ..Default::default()
        };
        assert!(
            narrow_officer_pools_for_constraints(registry.officer_index(), pools, &c, 3).is_none()
        );
    }

    #[test]
    fn resolve_below_decks_uses_explicit_or_tier_default() {
        assert_eq!(resolve_below_decks_slots(None, None, None, Some(4)), 4);
        assert_eq!(resolve_below_decks_slots(Some(1), None, None, None), 2);
        assert_eq!(resolve_below_decks_slots(Some(2), None, None, None), 3);
        assert_eq!(resolve_below_decks_slots(None, None, None, None), 3);
        assert_eq!(
            resolve_below_decks_slots(None, None, None, Some(99)),
            MAX_BELOW_DECKS_SLOTS
        );
        assert_eq!(resolve_below_decks_slots(None, None, None, Some(0)), 0);
        assert_eq!(resolve_below_decks_slots(None, None, None, Some(1)), 1);
    }

    #[test]
    fn resolve_below_decks_uses_crew_slot_schedule_and_level() {
        let sched = [
            CrewSlotUnlock {
                slots: Some("1".into()),
                unlock_level: 5,
            },
            CrewSlotUnlock {
                slots: Some("2".into()),
                unlock_level: 10,
            },
            CrewSlotUnlock {
                slots: Some("3".into()),
                unlock_level: 20,
            },
            CrewSlotUnlock {
                slots: Some("4".into()),
                unlock_level: 30,
            },
        ];
        assert_eq!(
            resolve_below_decks_slots(None, Some(4), Some(&sched), None),
            0
        );
        assert_eq!(
            resolve_below_decks_slots(None, Some(5), Some(&sched), None),
            1
        );
        assert_eq!(
            resolve_below_decks_slots(None, Some(30), Some(&sched), None),
            4
        );
    }

    #[test]
    fn generation_is_deterministic_for_same_seed() {
        let generator = CrewGenerator::with_strategy(CandidateStrategy {
            max_candidates: Some(32),
            roster_profile_id: Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS.into()),
            ..CandidateStrategy::default()
        });

        let first = generator.generate_candidates("enterprise", "swarm", 7);
        let second = generator.generate_candidates("enterprise", "swarm", 7);

        assert_eq!(first, second);
    }

    #[test]
    fn generation_produces_minimum_candidate_breadth() {
        let generator = CrewGenerator::with_strategy(CandidateStrategy {
            exhaustive_pool_threshold: 8,
            max_candidates: Some(24),
            large_pool_captain_limit: 5,
            large_pool_bridge_limit: 6,
            roster_profile_id: Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS.into()),
            ..CandidateStrategy::default()
        });

        let candidates = generator.generate_candidates("defiant", "romulan", 11);
        assert!(
            candidates.len() >= 10,
            "expected at least 10 candidates, got {}",
            candidates.len()
        );
    }

    #[test]
    fn quark_excluded_from_captain_pool() {
        let registry = DataRegistry::load().expect("registry");
        let pools = build_officer_pools_from_registry(
            &registry,
            BelowDecksPoolMode::Relaxed,
            None,
            Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
            3,
            None,
        )
        .expect("pools");

        assert!(
            !pools
                .captains
                .iter()
                .any(|n| pool_display_name_norm(n) == "quark"),
            "Quark must not appear in captain pool (captain ban list)"
        );

        let quark = registry
            .officers()
            .iter()
            .find(|o| o.id == "quark-2fd57b")
            .expect("Quark in catalog");
        assert!(
            quark.abilities.iter().any(|a| a.slot == "captain"),
            "fixture: Quark has a captain-slot ability"
        );
        assert!(
            !super::is_captain_eligible(quark),
            "captain ban applies even when officer has captain ability"
        );

        let generator = CrewGenerator::with_strategy(CandidateStrategy {
            max_candidates: Some(64),
            roster_profile_id: Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS.into()),
            ..CandidateStrategy::default()
        });
        let candidates = generator.generate_candidates("enterprise", "swarm", 42);
        assert!(
            !candidates
                .iter()
                .any(|c| pool_display_name_norm(&c.captain) == "quark"),
            "generated optimize candidates must not use Quark as captain"
        );
    }

    #[test]
    fn airiam_excluded_from_captain_pool() {
        let registry = DataRegistry::load().expect("registry");
        let pools = build_officer_pools_from_registry(
            &registry,
            BelowDecksPoolMode::Relaxed,
            None,
            Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
            3,
            None,
        )
        .expect("pools");

        assert!(
            !pools
                .captains
                .iter()
                .any(|n| pool_display_name_norm(n) == "airiam"),
            "Airiam must not appear in captain pool (captain ban list)"
        );
    }

    #[test]
    fn generation_respects_below_decks_slot_count() {
        let generator = CrewGenerator::with_strategy(CandidateStrategy {
            below_decks_slots: 2,
            max_candidates: Some(24),
            roster_profile_id: Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS.into()),
            ..CandidateStrategy::default()
        });
        let candidates = generator.generate_candidates("defiant", "romulan", 11);
        assert!(!candidates.is_empty());
        for c in &candidates {
            assert_eq!(c.below_decks.len(), 2, "{c:?}");
        }
    }

    #[test]
    fn scenario_pool_filter_prunes_irrelevant_loot_and_wrong_class_vs_mu_survey() {
        use crate::combat::EnemyType;
        use crate::optimizer::monte_carlo::scenario::{
            build_shared_scenario_data_from_registry_with_context, DefenderOpponent,
            ScenarioEngagementOverride,
        };

        let registry = DataRegistry::load().expect("registry");
        let profile = Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS);
        let shared = build_shared_scenario_data_from_registry_with_context(
            &registry,
            "uss_dauntless",
            "1381341814", // L65 Imperial Starfleet Planet Harvester (Survey, Mirror Universe)
            Some(6),
            Some(30),
            profile,
            Default::default(),
            DefenderOpponent::Hostile,
            None,
            None,
            ScenarioEngagementOverride::default(),
        );
        let raw_pools = build_officer_pools_from_registry(
            &registry,
            BelowDecksPoolMode::Strict,
            Some(EnemyType::RedMovingSpace),
            profile,
            4,
            None,
        )
        .expect("raw pools");

        let contains = |pool: &[String], name: &str| {
            pool.iter()
                .any(|c| pool_display_name_norm(c) == pool_display_name_norm(name))
        };

        // Survival / combat optimization (`loot_objective_active = false`):
        let combat_pools = super::filter_officer_pools_for_scenario(
            &registry,
            &shared,
            raw_pools.clone(),
            BelowDecksPoolMode::Strict,
            4,
            false,
            None,
        );
        // SNW Nurse Chapel: Gorn-only loot on bridge -> pruned from bridge, kept below decks (IsolyticCascadeDamage).
        assert!(
            !contains(&combat_pools.bridge, "SNW Nurse Chapel"),
            "SNW Nurse Chapel (Gorn-only bridge loot) must be pruned from bridge in combat optimization"
        );
        assert!(
            contains(&combat_pools.below_decks, "SNW Nurse Chapel"),
            "SNW Nurse Chapel (combat IsolyticCascadeDamage BD) must remain in below_decks"
        );
        // PIC Beverly Crusher & Trip Tucker: loot-only below decks -> pruned from below_decks, kept on bridge.
        assert!(
            !contains(&combat_pools.below_decks, "PIC Beverly Crusher"),
            "PIC Beverly Crusher (BrokenShipPartsLoot BD) must be pruned from combat below_decks"
        );
        assert!(
            !contains(&combat_pools.below_decks, "Trip Tucker"),
            "Trip Tucker (Hirogen/8472 loot BD) must be pruned from combat below_decks"
        );
        assert!(
            !contains(&combat_pools.below_decks, "The Doctor"),
            "The Doctor (CombatPveRewards BD) must be pruned from non-loot combat below_decks"
        );
        // Zeph (EnemyInterceptor), Alok Sahar (EnemyExplorer), Rachel Garrett (EnemyBattleship) vs Survey -> pruned!
        assert!(
            !contains(&combat_pools.below_decks, "Zeph"),
            "Zeph (EnemyInterceptor BD) must be pruned against a Survey hostile"
        );
        assert!(
            !contains(&combat_pools.below_decks, "Alok Sahar"),
            "Alok Sahar (EnemyExplorer BD) must be pruned against a Survey hostile"
        );
        assert!(
            !contains(&combat_pools.below_decks, "Rachel Garrett"),
            "Rachel Garrett (EnemyBattleship BD) must be pruned against a Survey hostile"
        );
        // Genuine combat matches stay in their active seats:
        assert!(contains(&combat_pools.captains, "SNW Pike"));
        assert!(contains(&combat_pools.bridge, "SNW Hemmer"));
        assert!(contains(&combat_pools.below_decks, "Tom Paris"));

        // Loot optimization (`loot_objective_active = true`) on L65 Harvester:
        // Universal PvE loot officers like The Doctor / Byr Ch'Kelrer stay eligible,
        // while target-mismatched loot (Gorn / Hirogen / Broken Ship Parts) and wrong-class Zeph stay pruned!
        let loot_pools = super::filter_officer_pools_for_scenario(
            &registry,
            &shared,
            raw_pools.clone(),
            BelowDecksPoolMode::Strict,
            4,
            true,
            None,
        );
        assert!(
            contains(&loot_pools.below_decks, "The Doctor"),
            "The Doctor (CombatPveRewards) must stay available in max_expected_loot mode"
        );
        assert!(
            !contains(&loot_pools.bridge, "SNW Nurse Chapel"),
            "Gorn-only loot bridge must stay pruned against Mirror Universe Harvester even in loot mode"
        );
        assert!(
            !contains(&loot_pools.below_decks, "Trip Tucker"),
            "Hirogen/8472-only loot BD must stay pruned against Mirror Universe Harvester even in loot mode"
        );
        assert!(
            !contains(&loot_pools.below_decks, "Zeph"),
            "EnemyInterceptor BD must stay pruned against Survey even in loot mode"
        );

        // Explicit user constraints always override scenario pruning:
        let pinned = CrewSearchConstraints {
            below_decks_must_include: vec!["Zeph".into()],
            ..Default::default()
        };
        let pinned_pools = super::filter_officer_pools_for_scenario(
            &registry,
            &shared,
            raw_pools,
            BelowDecksPoolMode::Strict,
            4,
            false,
            Some(&pinned),
        );
        assert!(
            contains(&pinned_pools.below_decks, "Zeph"),
            "explicit below_decks_must_include constraint must never be pruned"
        );
    }

    #[test]
    fn scenario_pool_filter_preserves_non_loot_synergy_partners_on_bridge() {
        use crate::combat::EnemyType;
        use crate::optimizer::monte_carlo::scenario::{
            build_shared_scenario_data_from_registry_with_context, DefenderOpponent,
            ScenarioEngagementOverride,
        };

        let registry = DataRegistry::load().expect("registry");
        let profile = Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS);
        let shared = build_shared_scenario_data_from_registry_with_context(
            &registry,
            "gorn_eviscerator",
            "3493239177", // L70 Acrocanth (Battleship)
            Some(12),
            Some(56),
            profile,
            Default::default(),
            DefenderOpponent::Hostile,
            None,
            None,
            ScenarioEngagementOverride::default(),
        );
        let raw_pools = build_officer_pools_from_registry(
            &registry,
            BelowDecksPoolMode::Strict,
            Some(EnemyType::RedMovingSpace),
            profile,
            7,
            None,
        )
        .expect("raw pools");

        let contains = |pool: &[String], name: &str| {
            pool.iter()
                .any(|c| pool_display_name_norm(c) == pool_display_name_norm(name))
        };

        assert!(
            contains(&raw_pools.bridge, "SNW Una"),
            "SNW Una must be preserved in registry bridge pool as an eligible captain synergy partner"
        );

        let combat_pools = super::filter_officer_pools_for_scenario(
            &registry,
            &shared,
            raw_pools,
            BelowDecksPoolMode::Strict,
            7,
            false,
            None,
        );

        assert!(contains(&combat_pools.captains, "SNW Pike"));
        assert!(
            contains(&combat_pools.bridge, "SNW Una"),
            "SNW Una (ImpulseSpeed bridge, SNW synergy) must remain in bridge pool for SNW Pike"
        );
        assert!(
            contains(&combat_pools.bridge, "SNW Hemmer"),
            "SNW Hemmer (EnemySurvey bridge, SNW synergy) must remain in bridge pool for SNW Pike"
        );
        assert!(
            !contains(&combat_pools.bridge, "SNW Nurse Chapel"),
            "SNW Nurse Chapel (Gorn loot-only bridge) must still stay pruned when loot objective is off"
        );
        assert!(
            !contains(&combat_pools.bridge, "Helvia"),
            "Non-synergy mining officer (Helvia) must stay pruned when no matching captain is eligible"
        );

        let (legal, summary) =
            crate::optimizer::enforce_candidate_optimization_eligibility_with_registry(
                &registry,
                profile,
                7,
                EnemyType::RedMovingSpace,
                vec![crate::optimizer::CrewCandidate {
                    captain: "SNW Pike".to_string(),
                    bridge: vec!["SNW Una".to_string(), "SNW Uhura".to_string()],
                    below_decks: combat_pools.below_decks.iter().take(7).cloned().collect(),
                }],
            );
        assert_eq!(
            legal.len(),
            1,
            "SNW Pike + SNW Una + SNW Uhura must pass eligibility check: {summary:?}"
        );
    }
}
