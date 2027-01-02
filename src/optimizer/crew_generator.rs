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
use crate::optimizer::beam::rank_officer_seats_from_pools;
use crate::optimizer::constraints::{
    normalize_officer_name, CrewSearchConstraints, OfficerGroupConstraint,
};
use crate::optimizer::crew_draw::{CrewDraw, ReservedSeats};
use crate::optimizer::monte_carlo::scenario::SharedScenarioData;
use crate::optimizer::officer_learning::OfficerPerformanceScores;
use crate::optimizer::refinement::order_pools_by_rank;
use crate::optimizer::time_estimate::{typical_sweep_seconds, TYPICAL_ROUNDS_PER_FIGHT};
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

impl OfficerPools {
    /// Crews that these pools allow. An upper bound: it does not subtract the few that would seat
    /// one officer twice.
    pub fn crew_combinations(&self, below_decks_slots: usize) -> u128 {
        crew_combinations(
            self.captains.len(),
            self.bridge.len(),
            self.below_decks.len(),
            below_decks_slots,
        )
    }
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

/// Sort below-decks pool names, most promising first.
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
    officers: &[&Officer],
    lcars_by_id: &HashMap<&str, &LcarsOfficer>,
    mode: BelowDecksPoolMode,
) {
    if below_decks.len() <= 1 {
        return;
    }
    let officer_by_norm: HashMap<String, &Officer> = officers
        .iter()
        .copied()
        .map(|o| (pool_display_name_norm(&o.name), o))
        .collect();
    // Curated priority: float community-proven below-decks officers to the front (in list order),
    // where the proven warm-start crew takes its officers from. Officers absent from the curated
    // list keep today's combat-relevance/power ordering. See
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
    // Compute combat relevance and LCARS power once per officer.
    below_decks.sort_by_cached_key(|name| (key(name), name.clone()));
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
    let roster_path = roster_import_json_path_for_profile(profile_id);
    let officers = roster_officers(registry.officers(), &roster_path);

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

/// Take the officers whose seat the request names out of the pools, and give them that seat.
///
/// [`narrow_officer_pools_for_constraints`] has already turned down requests for officers who are
/// missing from the pool of their seat.
fn reserve_seats(
    pools: &mut OfficerPools,
    constraints: Option<&CrewSearchConstraints>,
) -> ReservedSeats {
    let Some(constraints) = constraints else {
        return ReservedSeats::default();
    };
    let mut reserved_norms = HashSet::new();
    let mut reserve = |names: &[String], pool: &[String]| -> Vec<String> {
        let mut seats = Vec::new();
        for norm in names.iter().map(|name| pool_display_name_norm(name)) {
            // The pools spell the name like the catalog does.
            let name = pool.iter().find(|n| pool_display_name_norm(n) == norm);
            if let Some(name) = name.filter(|_| reserved_norms.insert(norm)) {
                seats.push(name.clone());
            }
        }
        seats
    };
    let reserved = ReservedSeats {
        bridge: reserve(&constraints.bridge_must_include, &pools.bridge),
        below_decks: reserve(&constraints.below_decks_must_include, &pools.below_decks),
    };
    for pool in [
        &mut pools.captains,
        &mut pools.bridge,
        &mut pools.below_decks,
    ] {
        pool.retain(|name| !reserved_norms.contains(&pool_display_name_norm(name)));
    }
    reserved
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
    shared: &SharedScenarioData,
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

/// The officers that [`filter_officer_pools_for_scenario`] leaves, those who suit the fight best first.
pub(crate) fn rank_officer_pools_for_scenario(
    registry: &DataRegistry,
    shared: &SharedScenarioData,
    pools: OfficerPools,
    below_decks_pool_mode: BelowDecksPoolMode,
    below_decks_slots: usize,
    loot_objective_active: bool,
    constraints: Option<&CrewSearchConstraints>,
) -> OfficerPools {
    let pools = filter_officer_pools_for_scenario(
        registry,
        shared,
        pools,
        below_decks_pool_mode,
        below_decks_slots,
        loot_objective_active,
        constraints,
    );
    let ranked = rank_officer_seats_from_pools(registry, shared, &pools, loot_objective_active);
    order_pools_by_rank(&pools, &ranked)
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

fn roster_officers<'a>(catalog: &'a [Officer], path: &str) -> Vec<&'a Officer> {
    let ids = load_imported_roster_ids_unlocked_only(path);
    catalog
        .iter()
        .filter(|o| !o.name.trim().is_empty())
        .filter(|o| ids.as_ref().is_none_or(|ids| ids.contains(&o.id)))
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
    let loaded;
    let catalog = match registry {
        Some(registry) => registry.officers(),
        None => {
            loaded = load_canonical_officers(DEFAULT_CANONICAL_OFFICERS_PATH).ok()?;
            &loaded
        }
    };
    let roster_path = roster_import_json_path_for_profile(roster_profile_id);
    let officers = roster_officers(catalog, &roster_path);

    if officers.is_empty() {
        return None;
    }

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

    // Borrow LCARS from the registry when it built the officer model; otherwise fall back to a
    // process-wide OnceLock cache so the model is built at most once per process instead of
    // once per GA invocation.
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
            let officer_index = officers
                .into_iter()
                .map(|o| (officer_lookup_key(&o.name), o.clone()))
                .collect();
            narrow_officer_pools_for_constraints(&officer_index, pools, c, below_decks_slots)
        }
        _ => Some(pools),
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct CrewCandidate {
    pub captain: String,
    pub bridge: Vec<String>,
    pub below_decks: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CandidateStrategy {
    /// Crews to generate at most. `None` means [`UNCAPPED_CANDIDATE_SAFETY_LIMIT`].
    pub max_candidates: Option<usize>,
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
    /// When set, officer pools are narrowed (exclude, seat eligibility) and every crew follows
    /// the rules.
    pub constraints: Option<CrewSearchConstraints>,
    /// Profile id whose `roster.imported.json` restricts officer pools (`None` = API default profile).
    /// Unit tests may set a synthetic id with no roster file to use the full canonical officer list.
    pub roster_profile_id: Option<String>,
    /// Optional per-officer performance scores (learning-based warm start). In a fight that has
    /// some, most crews get their below-decks officers by these scores.
    pub learned_officer_scores: Option<OfficerPerformanceScores>,
    /// The search looks for loot, so officers who only bring loot stay in the pools of its fight.
    pub loot_objective_active: bool,
}

impl Default for CandidateStrategy {
    fn default() -> Self {
        Self {
            max_candidates: Some(128),
            below_decks_pool_mode: BelowDecksPoolMode::default(),
            pvp_mode: false,
            enemy_type: EnemyType::RedMovingSpace,
            engagement_enemy_types: None,
            below_decks_slots: DEFAULT_BELOW_DECKS_SLOTS,
            constraints: None,
            roster_profile_id: None,
            learned_officer_scores: None,
            loot_objective_active: false,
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

    /// Crews from all eligible officers, each of them equally likely.
    pub fn generate_candidates(&self, ship: &str, hostile: &str, seed: u64) -> Vec<CrewCandidate> {
        self.get_or_build_pools(false, None, None)
            .map_or_else(Vec::new, |pools| {
                self.draw_crews(pools, false, ship, hostile, seed)
            })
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
        self.get_or_build_pools(true, Some(registry), profile_id)
            .map_or_else(Vec::new, |pools| {
                self.draw_crews(pools, false, ship, hostile, seed)
            })
    }

    /// The crews that a search of the fight tests. Officers who cannot help in it are left out, and
    /// those who suit it best are in more crews than the others.
    pub(crate) fn generate_candidates_for_fight(
        &self,
        registry: &DataRegistry,
        shared: &SharedScenarioData,
        seed: u64,
        profile_id: Option<&str>,
    ) -> Vec<CrewCandidate> {
        self.pools_for_fight(registry, shared, profile_id)
            .map_or_else(Vec::new, |pools| {
                self.draw_crews(pools, true, &shared.ship, &shared.hostile, seed)
            })
    }

    /// How many crews [`Self::generate_candidates_for_fight`] finds. It can find fewer if the
    /// request asks for officers without naming their seat.
    pub(crate) fn count_candidates_for_fight(
        &self,
        registry: &DataRegistry,
        shared: &SharedScenarioData,
        profile_id: Option<&str>,
    ) -> usize {
        self.pools_for_fight(registry, shared, profile_id)
            .map_or(0, |mut pools| {
                let reserved = reserve_seats(&mut pools, self.strategy.constraints.as_ref());
                CrewDraw {
                    pools: &pools,
                    reserved: &reserved,
                    below_decks_slots: self.strategy.below_decks_slots,
                    ranked: true,
                    constraints: None,
                    learned: None,
                    seed: 0,
                }
                .count(self.limit())
            })
    }

    fn pools_for_fight(
        &self,
        registry: &DataRegistry,
        shared: &SharedScenarioData,
        profile_id: Option<&str>,
    ) -> Option<OfficerPools> {
        let pools = self.get_or_build_pools(true, Some(registry), profile_id)?;
        Some(rank_officer_pools_for_scenario(
            registry,
            shared,
            pools,
            self.strategy.below_decks_pool_mode,
            self.strategy.below_decks_slots,
            self.strategy.loot_objective_active,
            self.strategy.constraints.as_ref(),
        ))
    }

    fn limit(&self) -> usize {
        self.strategy
            .max_candidates
            .unwrap_or(UNCAPPED_CANDIDATE_SAFETY_LIMIT)
    }

    fn draw_crews(
        &self,
        mut pools: OfficerPools,
        ranked: bool,
        ship: &str,
        hostile: &str,
        seed: u64,
    ) -> Vec<CrewCandidate> {
        let t0 = perf_log::perf_start();
        let constraints = self.strategy.constraints.as_ref().filter(|c| !c.is_empty());
        let reserved = reserve_seats(&mut pools, constraints);
        // Other officers that the request asks for can take several seats, so draw them most often.
        let pinned = constraint_pinned_officer_norms(constraints);
        for pool in [
            &mut pools.captains,
            &mut pools.bridge,
            &mut pools.below_decks,
        ] {
            pool.sort_by_cached_key(|name| !pinned.contains(&pool_display_name_norm(name)));
        }
        let crews = CrewDraw {
            pools: &pools,
            reserved: &reserved,
            below_decks_slots: self.strategy.below_decks_slots,
            ranked,
            constraints,
            learned: self
                .strategy
                .learned_officer_scores
                .as_ref()
                .and_then(|scores| scores.choice(&pools.below_decks, hostile, ship)),
            seed: mix_seed(seed, ship, hostile),
        }
        .crews(self.limit());
        perf_log::log_duration("crew_generator.draw_crews", t0);
        crews
    }
}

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
        typical_sweep_seconds(
            self.final_stage().candidates,
            sims as usize,
            rayon::current_num_threads(),
        )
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
    let _ = writeln!(
        out,
        "Below-decks slots: {} · pool mode: {} · exhaustive runtime @ {sims} sims/crew \
         ({TYPICAL_ROUNDS_PER_FIGHT} rounds per fight, {} threads).\n",
        first.below_decks_slots,
        first.pool_mode,
        rayon::current_num_threads()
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
        CrewCandidate, CrewGenerator, CrewSlotUnlock, MAX_BELOW_DECKS_SLOTS,
    };
    use crate::data::data_registry::DataRegistry;
    use crate::data::heuristics::{
        below_decks_combat_relevance_rank, has_loot_below_decks_slot_ability,
        has_pvp_below_decks_slot_ability, BelowDecksCombatRelevanceRank,
    };
    use crate::data::profile_index::DEMO_PROFILE_ID;
    use crate::data::support_buffs::SupportBuffScenarioRequest;
    use crate::optimizer::constraints::{CrewSearchConstraints, OfficerGroupConstraint};
    use crate::optimizer::monte_carlo::scenario::{
        build_shared_scenario_data_from_registry, DefenderOpponent, SharedScenarioData,
    };
    use crate::optimizer::officer_learning::OfficerPerformanceScores;
    use crate::optimizer::ranking::rank_results_by_expected_damage;
    use std::collections::HashSet;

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
    fn omitted_max_candidates_has_a_bounded_generation_ceiling() {
        let generator = CrewGenerator::with_strategy(CandidateStrategy {
            max_candidates: None,
            roster_profile_id: Some(super::NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS.into()),
            ..CandidateStrategy::default()
        });
        assert_eq!(
            generator
                .generate_candidates("defiant", "romulan", 11)
                .len(),
            super::UNCAPPED_CANDIDATE_SAFETY_LIMIT
        );
    }

    const FIGHT_SHIP: &str = "uss_kelvin";
    const FIGHT_HOSTILE: &str = "4129778299";

    fn shared_data_of_the_fight(registry: &DataRegistry) -> SharedScenarioData {
        build_shared_scenario_data_from_registry(
            registry,
            FIGHT_SHIP,
            FIGHT_HOSTILE,
            Some(10),
            Some(44),
            Some(DEMO_PROFILE_ID),
            SupportBuffScenarioRequest::default(),
            DefenderOpponent::Hostile,
            None,
            None,
        )
    }

    fn generator_for_the_fight(
        max_candidates: usize,
        constraints: Option<CrewSearchConstraints>,
        learned_officer_scores: Option<OfficerPerformanceScores>,
    ) -> CrewGenerator {
        CrewGenerator::with_strategy(CandidateStrategy {
            max_candidates: Some(max_candidates),
            constraints,
            learned_officer_scores,
            roster_profile_id: Some(DEMO_PROFILE_ID.into()),
            ..CandidateStrategy::default()
        })
    }

    #[test]
    fn crews_for_a_fight_use_every_officer_who_can_help() {
        let registry = DataRegistry::load().expect("registry");
        let shared = shared_data_of_the_fight(&registry);
        let generator = generator_for_the_fight(4_096, None, None);
        let pools = generator
            .pools_for_fight(&registry, &shared, Some(DEMO_PROFILE_ID))
            .expect("pools");
        assert!(pools.captains.len() > 40 && pools.bridge.len() > 80);

        let crews =
            generator.generate_candidates_for_fight(&registry, &shared, 0, Some(DEMO_PROFILE_ID));
        assert_eq!(crews.len(), 4_096);
        let seated = |officers: fn(&CrewCandidate) -> &[String]| -> HashSet<String> {
            crews.iter().flat_map(officers).cloned().collect()
        };
        let as_set = |pool: Vec<String>| -> HashSet<String> { pool.into_iter().collect() };
        assert_eq!(
            seated(|crew| std::slice::from_ref(&crew.captain)),
            as_set(pools.captains)
        );
        assert_eq!(seated(|crew| &crew.bridge), as_set(pools.bridge));
        assert_eq!(seated(|crew| &crew.below_decks), as_set(pools.below_decks));
    }

    #[test]
    fn crews_for_a_fight_have_the_officers_that_the_request_asks_for() {
        let registry = DataRegistry::load().expect("registry");
        let shared = shared_data_of_the_fight(&registry);
        let pools = generator_for_the_fight(1, None, None)
            .pools_for_fight(&registry, &shared, Some(DEMO_PROFILE_ID))
            .expect("pools");
        let last_few = |pool: &[String], count| pool[pool.len() - count..].to_vec();
        let last = |pool: &[String]| last_few(pool, 1);
        for constraints in [
            CrewSearchConstraints {
                bridge_must_include: last_few(&pools.bridge, 2),
                ..Default::default()
            },
            // These also rank high as captains, where they would be in the wrong seat.
            CrewSearchConstraints {
                bridge_must_include: pools
                    .captains
                    .iter()
                    .filter(|name| pools.bridge.contains(name))
                    .take(2)
                    .cloned()
                    .collect(),
                ..Default::default()
            },
            CrewSearchConstraints {
                bridge_must_include: last_few(&pools.bridge, 2),
                below_decks_must_include: last_few(&pools.below_decks, 2),
                ..Default::default()
            },
            CrewSearchConstraints {
                bridge_must_include: last(&pools.bridge),
                ..Default::default()
            },
            CrewSearchConstraints {
                captain_must_be: last(&pools.captains),
                below_decks_must_include: last(&pools.below_decks),
                ..Default::default()
            },
        ] {
            let generator = generator_for_the_fight(4_096, Some(constraints.clone()), None);
            let crews = generator.generate_candidates_for_fight(
                &registry,
                &shared,
                0,
                Some(DEMO_PROFILE_ID),
            );
            // One seat is free if the request fills the bridge and two of three below-decks seats.
            let expected = if constraints.below_decks_must_include.len() == 2 {
                let asked_for = |name: &&String| {
                    constraints.bridge_must_include.contains(name)
                        || constraints.below_decks_must_include.contains(name)
                };
                let captains = pools.captains.iter().filter(|n| !asked_for(n));
                captains
                    .map(|captain| {
                        let free = |n: &&String| !asked_for(n) && *n != captain;
                        pools.below_decks.iter().filter(free).count()
                    })
                    .sum()
            } else {
                4_096
            };
            assert_eq!(crews.len(), expected, "{constraints:?}");
            assert_eq!(
                generator.count_candidates_for_fight(&registry, &shared, Some(DEMO_PROFILE_ID)),
                expected
            );
            assert!(crews.iter().all(|crew| constraints.satisfies(crew)));
        }
    }

    #[test]
    fn learned_scores_steer_only_the_fight_that_they_come_from() {
        let registry = DataRegistry::load().expect("registry");
        let shared = shared_data_of_the_fight(&registry);
        let crews = |scores| {
            generator_for_the_fight(200, None, scores).generate_candidates_for_fight(
                &registry,
                &shared,
                0,
                Some(DEMO_PROFILE_ID),
            )
        };
        let unsteered = crews(None);
        let scores_from = |hostile| {
            let mut scores = OfficerPerformanceScores::new();
            let results = rank_results_by_expected_damage(vec![(unsteered[0].clone(), 1.0)]);
            scores.update_from_results(&results, hostile, FIGHT_SHIP);
            Some(scores)
        };
        assert_eq!(crews(scores_from("2918121098")), unsteered);
        assert_ne!(crews(scores_from(FIGHT_HOSTILE)), unsteered);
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
