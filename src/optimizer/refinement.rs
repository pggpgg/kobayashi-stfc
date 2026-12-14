//! Local refinement and large-neighborhood repair (roadmap §1.1).
//!
//! Hill-climbs around finalist crews produced by tiered/genetic/exhaustive search. The search
//! space of whole crews is astronomically large, but the *neighborhood* of a good crew is small
//! and cheap to enumerate exactly, so a finalist can usually be improved by one or two officer
//! substitutions that no sampled global pass happened to try.
//!
//! Neighborhoods, in the order the roadmap specifies them:
//!
//! - one-slot bridge swaps and one-slot below-decks swaps ([`RefinementKind::LocalSwap`])
//! - captain swaps that preserve the compatible support officers ([`RefinementKind::LocalCaptainSwap`])
//! - destroy-repair neighborhoods that vacate two or three slots and rebuild them from the
//!   ranked pool ([`RefinementKind::LargeNeighborhoodRepair`])
//!
//! Each round scouts at most `max_neighbors_per_round` neighbors, taken round-robin from the four
//! neighborhoods (captain, bridge, below-decks, destroy-repair), so a large pool for one seat can
//! never use up the round. Each neighborhood takes replacements from the front of its pool, so the
//! caller passes pools in ranked order (see [`order_pools_by_rank`]).
//!
//! Budget discipline follows tiered: **scout depth first, then confirm only improvements.** Each
//! round scouts the incumbent alongside its neighbors so the comparison is like-for-like at equal
//! depth, promotes only neighbors that beat the incumbent's scout score, and pays confirmation
//! sims on that shortlist alone. A round that finds no scout-level improvement stops the climb —
//! the incumbent is a local optimum at the depth we can afford.
//!
//! The climb's confirmation numbers are never reported: they are shallower than the caller's
//! finalists and selected (the best of the shortlist), so they overstate the crew. After the climb,
//! each climb's final crew is re-confirmed on an independent seed at the finalists' sims per crew,
//! and only crews that still beat their source finalist are returned, with the re-confirmed result.
//! The intermediate crews of a climb are not returned: each was beaten by the move after it.
//!
//! Refinement and final ranking use the same [objective](OptimizationObjective::rank).
//!
//! Every returned crew records the finalist it came from, the slots that changed, and the measured
//! before/after score, so the UI can explain *how* refinement improved a recommendation instead of
//! silently substituting a different crew.

use std::collections::{HashMap, HashSet};

use super::beam::RankedOfficerSeats;
use super::constraints::{normalize_officer_name, CrewSearchConstraints};
use super::crew_generator::{CrewCandidate, OfficerPools, BRIDGE_SLOTS};
use super::monte_carlo::scenario::SharedScenarioData;
use super::monte_carlo::{
    crew_candidate_stable_hash, run_monte_carlo_confirm_topk_with_shared,
    run_monte_carlo_scout_phase_with_shared, run_monte_carlo_with_shared, SimulationResult,
};
use super::OptimizationObjective;
use crate::optimizer::chain::ChainGrindParams;

/// Which neighborhood produced a refined crew. Derived from the diff against the source finalist
/// rather than from the move that happened to land last, so a crew that took two hops through
/// different neighborhoods is labeled by what actually changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefinementKind {
    /// Exactly one non-captain slot differs from the source crew.
    LocalSwap,
    /// The captain differs (and at most the captain).
    LocalCaptainSwap,
    /// Two or more slots differ.
    LargeNeighborhoodRepair,
}

impl RefinementKind {
    /// Method-provenance label surfaced on API result rows.
    pub fn method_label(self) -> &'static str {
        match self {
            RefinementKind::LocalSwap => "local_swap",
            RefinementKind::LocalCaptainSwap => "local_captain_swap",
            RefinementKind::LargeNeighborhoodRepair => "large_neighborhood_repair",
        }
    }
}

/// Which seat changed. Bridge/below-decks indices are positions in the canonicalized crew.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrewSlot {
    Captain,
    Bridge(usize),
    BelowDecks(usize),
}

impl CrewSlot {
    /// Seat-group label for API payloads.
    pub fn group_label(self) -> &'static str {
        match self {
            CrewSlot::Captain => "captain",
            CrewSlot::Bridge(_) => "bridge",
            CrewSlot::BelowDecks(_) => "below_decks",
        }
    }

    /// Index within the seat group, or `None` for the captain — a group of one, where an index
    /// would be noise rather than information.
    pub fn index(self) -> Option<usize> {
        match self {
            CrewSlot::Captain => None,
            CrewSlot::Bridge(i) | CrewSlot::BelowDecks(i) => Some(i),
        }
    }
}

/// One seat's before/after officer names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlotChange {
    pub slot: CrewSlot,
    pub from: String,
    pub to: String,
}

/// Why a refined crew is in the results, and what it beat.
#[derive(Debug, Clone)]
pub struct RefinementProvenance {
    pub kind: RefinementKind,
    /// The finalist this crew was refined from (canonicalized).
    pub source_crew: CrewCandidate,
    pub changed_slots: Vec<SlotChange>,
    /// Confirmed score of the source finalist.
    pub baseline_score: f64,
    /// Score of the refined crew, re-confirmed on an independent seed at the finalists' depth.
    pub refined_score: f64,
}

impl RefinementProvenance {
    /// Measured gain over the source finalist. Always positive for returned crews.
    pub fn gain(&self) -> f64 {
        self.refined_score - self.baseline_score
    }
}

/// Tuning for a refinement pass. Defaults are deliberately conservative: refinement runs *after*
/// the main search has already spent its budget, so it must be a small marginal cost rather than a
/// second full search.
#[derive(Debug, Clone)]
pub struct LocalRefinementParams {
    /// How many top finalists to hill-climb from.
    pub seed_crews: usize,
    /// Maximum accepted moves per seed crew (each round costs one scout batch + one confirm batch).
    pub max_rounds: usize,
    /// Sims per crew in the scout comparison.
    pub scout_sims: usize,
    /// Sims per crew when confirming promoted neighbors during the climb. These numbers decide
    /// acceptance only; returned crews are re-confirmed at the finalists' depth.
    pub confirm_sims: usize,
    /// Cap on neighbors scouted per round, shared round-robin between captain, bridge,
    /// below-decks and destroy-repair neighbors. Full single-slot enumeration is
    /// `|captains| + 2·|bridge| + k·|below_decks|`, which is large for a full roster.
    pub max_neighbors_per_round: usize,
    /// Neighbors promoted to confirmation per round.
    pub confirm_top_k: usize,
    /// Slots vacated per destroy-repair neighbor. 0 disables the neighborhood.
    pub destroy_repair_slots: usize,
    /// Repair variants generated per vacated slot subset.
    pub destroy_repair_variants: usize,
}

impl Default for LocalRefinementParams {
    fn default() -> Self {
        Self {
            seed_crews: 3,
            max_rounds: 3,
            scout_sims: 60,
            confirm_sims: 400,
            max_neighbors_per_round: 96,
            confirm_top_k: 4,
            destroy_repair_slots: 2,
            destroy_repair_variants: 2,
        }
    }
}

/// Neighbor counts by the seat group that differs from the incumbent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct SeatGroupCounts {
    pub captain: usize,
    pub bridge: usize,
    pub below_decks: usize,
    /// Two or more seats differ (destroy-repair neighbors).
    pub multi_slot: usize,
}

impl SeatGroupCounts {
    fn record(&mut self, incumbent: &CrewCandidate, neighbor: &CrewCandidate) {
        match diff_crews(incumbent, neighbor).as_slice() {
            [one] => match one.slot {
                CrewSlot::Captain => self.captain += 1,
                CrewSlot::Bridge(_) => self.bridge += 1,
                CrewSlot::BelowDecks(_) => self.below_decks += 1,
            },
            _ => self.multi_slot += 1,
        }
    }
}

/// Budget/effect accounting for one refinement pass. Reported so a run can be judged on whether
/// refinement earned the sims it spent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalRefinementStats {
    pub seeds_refined: usize,
    pub rounds_run: usize,
    pub neighbors_generated: usize,
    pub neighbors_scouted: usize,
    pub neighbors_confirmed: usize,
    /// Moves the climb accepted on its own (shallow, selected) confirmation numbers.
    pub improvements_accepted: usize,
    /// Legal neighbors that passed the search constraints, before the per-round cap, summed over
    /// rounds.
    pub neighbors_before_cap_by_seat: SeatGroupCounts,
    /// Neighbors actually scouted, summed over rounds.
    pub neighbors_scouted_by_seat: SeatGroupCounts,
    /// Climbs that moved away from their seed; their final crews are re-confirmed.
    pub refined_crews_reconfirmed: usize,
    /// Re-confirmed crews that still beat their source finalist. Only these are returned.
    pub refined_crews_returned: usize,
    /// Monte Carlo trials run by scouting, confirmation and re-confirmation.
    pub trials_executed: u64,
}

/// Confirmed refined crews plus their provenance, keyed by canonical crew hash.
#[derive(Debug, Clone, Default)]
pub struct LocalRefinementOutcome {
    /// Confirmed simulation results for refined crews, ready to merge into the pipeline's ranking.
    pub results: Vec<SimulationResult>,
    pub provenance: HashMap<u64, RefinementProvenance>,
    pub stats: LocalRefinementStats,
}

/// Sort bridge and below-decks into a canonical order.
///
/// Both are unordered seat groups, so the same crew can arrive with different Vec orders depending
/// on which search path produced it. Sorting keeps refinement's emitted crews deterministic;
/// `crew_candidate_stable_hash` independently treats permutations as one identity.
pub fn canonicalize_crew(crew: &mut CrewCandidate) {
    crew.bridge.sort();
    crew.below_decks.sort();
}

fn canonical(crew: &CrewCandidate) -> CrewCandidate {
    let mut c = crew.clone();
    canonicalize_crew(&mut c);
    c
}

fn canonical_hash(crew: &CrewCandidate) -> u64 {
    crew_candidate_stable_hash(crew)
}

/// Normalized names currently occupying the crew, used to keep an officer off two seats at once.
fn occupied_keys(crew: &CrewCandidate) -> HashSet<String> {
    let mut keys = HashSet::new();
    if !crew.captain.trim().is_empty() {
        keys.insert(normalize_officer_name(&crew.captain));
    }
    for name in crew.bridge.iter().chain(crew.below_decks.iter()) {
        if !name.trim().is_empty() {
            keys.insert(normalize_officer_name(name));
        }
    }
    keys
}

/// Slot count of a crew: captain + bridge + below-decks.
fn total_slots(crew: &CrewCandidate) -> usize {
    1 + BRIDGE_SLOTS + crew.below_decks.len()
}

fn slot_at(index: usize) -> CrewSlot {
    if index == 0 {
        CrewSlot::Captain
    } else if index <= BRIDGE_SLOTS {
        CrewSlot::Bridge(index - 1)
    } else {
        CrewSlot::BelowDecks(index - 1 - BRIDGE_SLOTS)
    }
}

fn set_officer(crew: &mut CrewCandidate, slot: CrewSlot, name: &str) {
    match slot {
        CrewSlot::Captain => crew.captain = name.to_string(),
        CrewSlot::Bridge(i) => {
            if let Some(s) = crew.bridge.get_mut(i) {
                *s = name.to_string();
            }
        }
        CrewSlot::BelowDecks(i) => {
            if let Some(s) = crew.below_decks.get_mut(i) {
                *s = name.to_string();
            }
        }
    }
}

/// The pool a seat draws from.
fn pool_for_slot(pools: &OfficerPools, slot: CrewSlot) -> &[String] {
    match slot {
        CrewSlot::Captain => &pools.captains,
        CrewSlot::Bridge(_) => &pools.bridge,
        CrewSlot::BelowDecks(_) => &pools.below_decks,
    }
}

/// Diff the officers of one unordered seat group.
///
/// Bridge and below-decks are *sets* of seats, not ordered lists, so a positional comparison is
/// meaningless: replacing `Br A` with `Br C` in `[Br A, Br B]` re-sorts to `[Br B, Br C]` and would
/// read as two positional changes when one officer actually changed. Instead, diff as multisets and
/// pair each departing officer with an arriving one. Group sizes are fixed, so the two lists have
/// equal length and the pairing is total.
///
/// The reported index is where the arriving officer sits in the canonicalized refined crew, so it
/// is a real seat rather than an artifact of the pairing order.
fn group_diff(
    from_group: &[String],
    to_group: &[String],
    make_slot: impl Fn(usize) -> CrewSlot,
) -> Vec<SlotChange> {
    let from_keys: Vec<String> = from_group
        .iter()
        .map(|s| normalize_officer_name(s))
        .collect();
    let to_keys: Vec<String> = to_group.iter().map(|s| normalize_officer_name(s)).collect();

    let departed: Vec<&String> = from_group
        .iter()
        .filter(|n| !to_keys.contains(&normalize_officer_name(n)))
        .collect();
    let arrived: Vec<(usize, &String)> = to_group
        .iter()
        .enumerate()
        .filter(|(_, n)| !from_keys.contains(&normalize_officer_name(n)))
        .collect();

    departed
        .into_iter()
        .zip(arrived)
        .map(|(from, (index, to))| SlotChange {
            slot: make_slot(index),
            from: from.clone(),
            to: to.clone(),
        })
        .collect()
}

/// Diff two crews, after canonicalization.
///
/// Canonicalizing first means a pure reordering reads as "no change" rather than as swaps, which is
/// what makes the derived [`RefinementKind`] trustworthy.
pub fn diff_crews(source: &CrewCandidate, refined: &CrewCandidate) -> Vec<SlotChange> {
    let a = canonical(source);
    let b = canonical(refined);
    let mut changes = Vec::new();
    if normalize_officer_name(&a.captain) != normalize_officer_name(&b.captain) {
        changes.push(SlotChange {
            slot: CrewSlot::Captain,
            from: a.captain.clone(),
            to: b.captain.clone(),
        });
    }
    changes.extend(group_diff(&a.bridge, &b.bridge, CrewSlot::Bridge));
    changes.extend(group_diff(
        &a.below_decks,
        &b.below_decks,
        CrewSlot::BelowDecks,
    ));
    changes
}

/// Classify a refinement by what changed relative to the source crew.
pub fn kind_from_changes(changes: &[SlotChange]) -> RefinementKind {
    let captain_changed = changes.iter().any(|c| matches!(c.slot, CrewSlot::Captain));
    match changes.len() {
        0 | 1 if captain_changed => RefinementKind::LocalCaptainSwap,
        0 | 1 => RefinementKind::LocalSwap,
        _ => RefinementKind::LargeNeighborhoodRepair,
    }
}

/// A generated neighbor awaiting evaluation.
#[derive(Debug, Clone)]
struct Neighbor {
    crew: CrewCandidate,
    hash: u64,
}

/// Every legal one-officer substitution of a crew, one list per seat group.
#[derive(Debug, Default)]
struct SingleSlotNeighbors {
    captain: Vec<Neighbor>,
    bridge: Vec<Neighbor>,
    below_decks: Vec<Neighbor>,
}

impl SingleSlotNeighbors {
    #[cfg(test)]
    fn all(&self) -> Vec<Neighbor> {
        self.captain
            .iter()
            .chain(&self.bridge)
            .chain(&self.below_decks)
            .cloned()
            .collect()
    }
}

/// Enumerate every legal one-officer substitution of `crew`, grouped by seat group.
///
/// Deterministic. Each group follows its pool order, and an officer is tried in every seat of the
/// group before the next officer, so the best-ranked replacements reach every seat first (which
/// seat holds the weakest incumbent is unknown). Officers already seated anywhere in the crew are
/// skipped, which keeps every neighbor duplicate-free by construction rather than by later
/// filtering.
fn enumerate_single_slot_neighbors(
    crew: &CrewCandidate,
    pools: &OfficerPools,
    seen: &HashSet<u64>,
) -> SingleSlotNeighbors {
    let base = canonical(crew);
    let occupied = occupied_keys(&base);
    let mut local_seen: HashSet<u64> = HashSet::new();
    let mut group = |pool: &[String], slots: &[CrewSlot]| -> Vec<Neighbor> {
        let mut out = Vec::new();
        for name in pool {
            let key = normalize_officer_name(name);
            if key.is_empty() || occupied.contains(&key) {
                continue;
            }
            for &slot in slots {
                let mut neighbor = base.clone();
                set_officer(&mut neighbor, slot, name);
                canonicalize_crew(&mut neighbor);
                let hash = crew_candidate_stable_hash(&neighbor);
                if seen.contains(&hash) || !local_seen.insert(hash) {
                    continue;
                }
                out.push(Neighbor {
                    crew: neighbor,
                    hash,
                });
            }
        }
        out
    };

    let bridge_slots: Vec<CrewSlot> = (0..base.bridge.len()).map(CrewSlot::Bridge).collect();
    let below_slots: Vec<CrewSlot> = (0..base.below_decks.len())
        .map(CrewSlot::BelowDecks)
        .collect();
    SingleSlotNeighbors {
        captain: group(&pools.captains, &[CrewSlot::Captain]),
        bridge: group(&pools.bridge, &bridge_slots),
        below_decks: group(&pools.below_decks, &below_slots),
    }
}

/// Merge neighbor queues round-robin until `cap` neighbors are taken.
///
/// Takes one neighbor from each non-empty queue in turn, so a cap never starves a queue: a large
/// captain or bridge pool can no longer use up the whole round before below-decks swaps or
/// destroy-repair neighbors get a turn. A queue that runs out leaves its share to the others. A
/// crew that appears in two queues is kept once.
fn take_round_robin(queues: Vec<Vec<Neighbor>>, cap: usize) -> Vec<Neighbor> {
    let mut queues: Vec<std::vec::IntoIter<Neighbor>> =
        queues.into_iter().map(Vec::into_iter).collect();
    let mut seen: HashSet<u64> = HashSet::new();
    let mut out = Vec::new();
    'rounds: while out.len() < cap {
        let mut progressed = false;
        for queue in queues.iter_mut() {
            if out.len() >= cap {
                break 'rounds;
            }
            if let Some(n) = queue.next() {
                progressed = true;
                if seen.insert(n.hash) {
                    out.push(n);
                }
            }
        }
        if !progressed {
            break;
        }
    }
    out
}

/// Reorder each seat pool by `ranked`: officers it ranks come first, in its order, followed by
/// the rest of the pool in the pool's original order. Officers that are not in the pool are
/// ignored, so the result holds exactly the pool's officers.
///
/// The round-robin neighbor cap scouts only the front of each pool. Captain and bridge pools arrive
/// in catalog (alphabetical) order, so without a ranking the front is an arbitrary prefix.
pub(crate) fn order_pools_by_rank(
    pools: &OfficerPools,
    ranked: &RankedOfficerSeats,
) -> OfficerPools {
    fn order_group(pool: &[String], ranked: &[String]) -> Vec<String> {
        let mut by_key: HashMap<String, &String> = HashMap::new();
        for name in pool {
            by_key.entry(normalize_officer_name(name)).or_insert(name);
        }
        let mut placed: HashSet<String> = HashSet::new();
        let mut out = Vec::with_capacity(pool.len());
        for name in ranked {
            let key = normalize_officer_name(name);
            if let Some(pool_name) = by_key.get(&key) {
                if placed.insert(key) {
                    out.push((*pool_name).clone());
                }
            }
        }
        for name in pool {
            if placed.insert(normalize_officer_name(name)) {
                out.push(name.clone());
            }
        }
        out
    }

    OfficerPools {
        captains: order_group(&pools.captains, &ranked.captains),
        bridge: order_group(&pools.bridge, &ranked.bridge),
        below_decks: order_group(&pools.below_decks, &ranked.below_decks),
    }
}

/// Vacate `remove` slots and rebuild them from the ranked pools.
///
/// Deterministic by construction — slot subsets are enumerated in lexicographic index order and
/// each vacated seat is refilled from the front of its pool, offset by the variant number. The
/// pools passed in are ranked ([`order_pools_by_rank`]), so "front of pool" is a meaningful greedy
/// repair rather than an arbitrary pick, so this needs no RNG and stays reproducible across runs.
fn enumerate_destroy_repair_neighbors(
    crew: &CrewCandidate,
    pools: &OfficerPools,
    remove: usize,
    variants: usize,
    seen: &HashSet<u64>,
    budget: usize,
) -> Vec<Neighbor> {
    let base = canonical(crew);
    let slots = total_slots(&base);
    if remove == 0 || remove > slots || variants == 0 || budget == 0 {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut local_seen: HashSet<u64> = HashSet::new();
    let mut subset = (0..remove).collect::<Vec<usize>>();

    loop {
        for variant in 0..variants {
            let mut neighbor = base.clone();
            // Vacate first so the repair sees all freed seats at once — that is what makes this a
            // genuine multi-slot neighborhood rather than a sequence of independent swaps.
            for &index in &subset {
                set_officer(&mut neighbor, slot_at(index), "");
            }
            let mut occupied = occupied_keys(&neighbor);
            let mut filled_all = true;
            for &index in &subset {
                let slot = slot_at(index);
                let pool = pool_for_slot(pools, slot);
                let pick = pool
                    .iter()
                    .filter(|name| !occupied.contains(&normalize_officer_name(name)))
                    .nth(variant);
                match pick {
                    Some(name) => {
                        occupied.insert(normalize_officer_name(name));
                        set_officer(&mut neighbor, slot, name);
                    }
                    None => {
                        filled_all = false;
                        break;
                    }
                }
            }
            if !filled_all {
                continue;
            }
            canonicalize_crew(&mut neighbor);
            let hash = crew_candidate_stable_hash(&neighbor);
            if hash == crew_candidate_stable_hash(&base)
                || seen.contains(&hash)
                || !local_seen.insert(hash)
            {
                continue;
            }
            out.push(Neighbor {
                crew: neighbor,
                hash,
            });
            if out.len() >= budget {
                return out;
            }
        }

        // Advance to the next slot subset in lexicographic order.
        let mut i = remove;
        while i > 0 {
            i -= 1;
            if subset[i] != i + slots - remove {
                subset[i] += 1;
                for j in i + 1..remove {
                    subset[j] = subset[j - 1] + 1;
                }
                break;
            }
            if i == 0 {
                return out;
            }
        }
    }
}

/// One round's neighbors: every neighborhood of `incumbent`, filtered by the search constraints,
/// then capped round-robin across captain, bridge, below-decks and destroy-repair neighbors.
/// Adds the pre-cap neighbors to `before_cap`.
fn round_neighbors(
    incumbent: &CrewCandidate,
    pools: &OfficerPools,
    evaluated: &HashSet<u64>,
    params: &LocalRefinementParams,
    constraints: Option<&CrewSearchConstraints>,
    before_cap: &mut SeatGroupCounts,
) -> Vec<Neighbor> {
    let singles = enumerate_single_slot_neighbors(incumbent, pools, evaluated);
    let repairs = if params.destroy_repair_slots > 0 {
        enumerate_destroy_repair_neighbors(
            incumbent,
            pools,
            params.destroy_repair_slots,
            params.destroy_repair_variants,
            evaluated,
            params.max_neighbors_per_round,
        )
    } else {
        Vec::new()
    };
    let mut queues = vec![
        singles.captain,
        singles.bridge,
        singles.below_decks,
        repairs,
    ];
    // Search constraints came from the user, so a neighbor that violates them is not a candidate
    // at all — drop before spending any sims.
    if let Some(constraints) = constraints {
        for queue in &mut queues {
            queue.retain(|n| constraints.satisfies(&n.crew));
        }
    }
    for n in queues.iter().flatten() {
        before_cap.record(incumbent, &n.crew);
    }
    take_round_robin(queues, params.max_neighbors_per_round)
}

/// Score every result through the shared ranking so refinement can never use a different scale
/// than the pipeline it feeds. Returns canonical-hash → score.
fn scores_by_hash(
    objective: OptimizationObjective,
    results: &[SimulationResult],
) -> HashMap<u64, f64> {
    objective
        .rank(results.to_vec())
        .into_iter()
        .map(|r| {
            let crew = CrewCandidate {
                captain: r.captain,
                bridge: r.bridge,
                below_decks: r.below_decks,
            };
            (canonical_hash(&crew), f64::from(r.score.value))
        })
        .collect()
}

fn trials_in(results: &[SimulationResult]) -> u64 {
    results.iter().map(|r| r.trials_run as u64).sum()
}

/// Parameters that stay fixed for a whole refinement pass.
///
/// Crate-visible because `SharedScenarioData` is: refinement runs inside the optimizer pipeline,
/// which has already paid to resolve the scenario once and passes it down by reference.
pub(crate) struct RefinementContext<'a> {
    pub objective: OptimizationObjective,
    pub shared: &'a SharedScenarioData,
    /// Officer pools in ranked order, best replacement first ([`order_pools_by_rank`]): the
    /// per-round cap scouts only the front of each pool.
    pub pools: &'a OfficerPools,
    pub constraints: Option<&'a CrewSearchConstraints>,
    pub chain_grind: Option<ChainGrindParams>,
    pub seed: u64,
    /// Sims per crew the caller confirmed its finalists at. Each climb's final crew is re-confirmed
    /// at this depth before it is returned, so it ranks on the same footing as the finalists.
    pub finalist_confirm_sims: usize,
}

/// Scout seed for one climb round.
fn round_seed(base: u64, seed_index: usize, round: usize) -> u64 {
    base.wrapping_add((seed_index as u64).wrapping_mul(0x9E37_79B9))
        .wrapping_add((round as u64).wrapping_mul(0x85EB_CA6B))
}

/// Seed for re-confirming accepted refinements: derived from the pass seed and never equal to a
/// seed the climb scouted or confirmed on (`used`), so the reported numbers do not reuse the trials
/// that selected the crews.
fn reconfirm_seed(base: u64, used: &HashSet<u64>) -> u64 {
    // SplitMix64 finalizer over the base seed and an ASCII salt ("RefnConf").
    let mut z = base ^ 0x5265_666E_436F_6E66;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    while used.contains(&z) {
        z = z.wrapping_add(1);
    }
    z
}

/// The final crew of one climb, waiting for its independent re-confirmation.
struct ClimbResult {
    crew: CrewCandidate,
    hash: u64,
    source: CrewCandidate,
    baseline_score: f64,
}

/// Hill-climb around each finalist in `seeds` (crew paired with its already-confirmed score).
///
/// `seeds` is the caller's whole ranked list, best first. The climb starts from the leading
/// `params.seed_crews` of them; all of them are excluded from every neighborhood.
///
/// Each round scouts at most `params.max_neighbors_per_round` neighbors, taken round-robin from
/// captain swaps, bridge swaps, below-decks swaps and destroy-repair neighbors, so every
/// neighborhood is represented however large one seat's pool is.
///
/// Acceptance during the climb uses `params.confirm_sims` on the round's seed. Those numbers are
/// selected (the best of the promoted neighbors) and shallower than the caller's finalists, so they
/// are never returned. After the climbs, each climb's final crew is re-confirmed at
/// `ctx.finalist_confirm_sims` on an independent seed. Only crews whose re-confirmed score still
/// beats their source finalist's confirmed score are returned, with the re-confirmed result.
///
/// Returns no crews when `should_continue` stops the pass before re-confirmation, rather than
/// unconfirmed rows. The seeds themselves are already in the caller's ranking and are not
/// re-emitted.
pub(crate) fn refine_finalists(
    ctx: &RefinementContext<'_>,
    seeds: &[(CrewCandidate, f64)],
    params: &LocalRefinementParams,
    mut should_continue: impl FnMut() -> bool,
) -> LocalRefinementOutcome {
    let mut outcome = LocalRefinementOutcome::default();
    if params.seed_crews == 0 || params.max_rounds == 0 {
        return outcome;
    }

    let pools = ctx.pools;
    // Shared across seeds: never evaluate the same crew twice in one pass, even when two
    // finalists' neighborhoods overlap (they usually do — finalists tend to be near each other).
    let mut evaluated: HashSet<u64> = HashSet::new();
    for (crew, _) in seeds {
        evaluated.insert(canonical_hash(crew));
    }
    let mut used_seeds: HashSet<u64> = HashSet::new();
    let mut climbed: Vec<ClimbResult> = Vec::new();

    for (seed_index, (seed_crew, seed_score)) in seeds.iter().take(params.seed_crews).enumerate() {
        if !should_continue() {
            return outcome;
        }
        let source = canonical(seed_crew);
        let mut incumbent = source.clone();
        let mut incumbent_score = *seed_score;
        outcome.stats.seeds_refined += 1;

        for round in 0..params.max_rounds {
            if !should_continue() {
                return outcome;
            }

            let neighbors = round_neighbors(
                &incumbent,
                pools,
                &evaluated,
                params,
                ctx.constraints,
                &mut outcome.stats.neighbors_before_cap_by_seat,
            );
            for n in &neighbors {
                outcome
                    .stats
                    .neighbors_scouted_by_seat
                    .record(&incumbent, &n.crew);
            }
            outcome.stats.neighbors_generated += neighbors.len();
            if neighbors.is_empty() {
                break;
            }

            // Scout the incumbent in the same batch: comparing a shallow neighbor score against a
            // deeply-confirmed incumbent score would reject good neighbors on depth alone.
            let mut batch: Vec<CrewCandidate> = Vec::with_capacity(neighbors.len() + 1);
            batch.push(incumbent.clone());
            batch.extend(neighbors.iter().map(|n| n.crew.clone()));

            let round_seed = round_seed(ctx.seed, seed_index, round);
            used_seeds.insert(round_seed);
            used_seeds.insert(round_seed.wrapping_add(1));
            let scout = run_monte_carlo_scout_phase_with_shared(
                ctx.objective,
                ctx.shared.clone(),
                &batch,
                params.scout_sims.max(1),
                round_seed,
                true,
                ctx.chain_grind.clone(),
            );
            outcome.stats.neighbors_scouted += neighbors.len();
            outcome.stats.trials_executed += trials_in(&scout);
            for n in &neighbors {
                evaluated.insert(n.hash);
            }

            let scout_scores = scores_by_hash(ctx.objective, &scout);
            let incumbent_scout = scout_scores
                .get(&crew_candidate_stable_hash(&incumbent))
                .copied()
                .unwrap_or(f64::NEG_INFINITY);

            let mut promising: Vec<(&Neighbor, f64)> = neighbors
                .iter()
                .filter_map(|n| scout_scores.get(&n.hash).map(|s| (n, *s)))
                .filter(|(_, s)| *s > incumbent_scout)
                .collect();
            if promising.is_empty() {
                // Local optimum at scout depth.
                break;
            }
            promising.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.hash.cmp(&b.0.hash)));
            promising.truncate(params.confirm_top_k.max(1));

            let confirm_batch: Vec<CrewCandidate> =
                promising.iter().map(|(n, _)| n.crew.clone()).collect();
            let confirmed = run_monte_carlo_confirm_topk_with_shared(
                ctx.shared.clone(),
                &confirm_batch,
                params.confirm_sims.max(1),
                round_seed.wrapping_add(1),
                true,
                ctx.chain_grind.clone(),
                confirm_batch.len(),
            );
            outcome.stats.neighbors_confirmed += confirm_batch.len();
            outcome.stats.trials_executed += trials_in(&confirmed);
            outcome.stats.rounds_run += 1;

            let confirmed_scores = scores_by_hash(ctx.objective, &confirmed);
            let best = confirmed
                .iter()
                .filter_map(|r| {
                    confirmed_scores
                        .get(&canonical_hash(&r.candidate))
                        .map(|s| (r, *s))
                })
                .max_by(|a, b| {
                    a.1.total_cmp(&b.1).then_with(|| {
                        canonical_hash(&b.0.candidate).cmp(&canonical_hash(&a.0.candidate))
                    })
                });

            let Some((best_result, best_score)) = best else {
                break;
            };
            if best_score <= incumbent_score {
                // Confirmation did not reproduce the scout-level gain — keep the incumbent and
                // stop rather than drifting on noise.
                break;
            }

            outcome.stats.improvements_accepted += 1;
            incumbent = canonical(&best_result.candidate);
            incumbent_score = best_score;
        }
        // Only the climb's final crew is a candidate result: each accepted move beat the crew
        // before it, so the intermediate crews are stepping stones the climb already passed.
        if incumbent != source {
            climbed.push(ClimbResult {
                hash: crew_candidate_stable_hash(&incumbent),
                crew: incumbent,
                source,
                baseline_score: *seed_score,
            });
        }
    }

    if climbed.is_empty() || !should_continue() {
        return outcome;
    }

    // Re-confirm on an independent seed at the finalists' depth. One batch for every climb: each
    // crew's trials depend only on the crew and the seed, so the numbers do not depend on batching
    // or thread count.
    let batch: Vec<CrewCandidate> = climbed.iter().map(|c| c.crew.clone()).collect();
    let reconfirmed = run_monte_carlo_with_shared(
        ctx.shared.clone(),
        &batch,
        ctx.finalist_confirm_sims.max(1),
        reconfirm_seed(ctx.seed, &used_seeds),
        true,
        ctx.chain_grind.clone(),
    );
    outcome.stats.refined_crews_reconfirmed += reconfirmed.len();
    outcome.stats.trials_executed += trials_in(&reconfirmed);
    let scores = scores_by_hash(ctx.objective, &reconfirmed);
    let mut by_hash: HashMap<u64, SimulationResult> = reconfirmed
        .into_iter()
        .map(|r| (canonical_hash(&r.candidate), r))
        .collect();
    for c in climbed {
        let (Some(result), Some(&score)) = (by_hash.remove(&c.hash), scores.get(&c.hash)) else {
            continue;
        };
        if score <= c.baseline_score {
            // The climb's gain did not hold up at full depth on fresh trials: it was selection
            // noise, not an improvement over the source finalist.
            continue;
        }
        let changes = diff_crews(&c.source, &c.crew);
        outcome.provenance.insert(
            c.hash,
            RefinementProvenance {
                kind: kind_from_changes(&changes),
                source_crew: c.source,
                changed_slots: changes,
                baseline_score: c.baseline_score,
                refined_score: score,
            },
        );
        outcome.results.push(result);
        outcome.stats.refined_crews_returned += 1;
    }

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pools() -> OfficerPools {
        OfficerPools {
            captains: vec!["Cap A".into(), "Cap B".into(), "Cap C".into()],
            bridge: vec!["Br A".into(), "Br B".into(), "Br C".into(), "Br D".into()],
            below_decks: vec!["Bd A".into(), "Bd B".into(), "Bd C".into(), "Bd D".into()],
        }
    }

    fn crew() -> CrewCandidate {
        CrewCandidate {
            captain: "Cap A".into(),
            bridge: vec!["Br A".into(), "Br B".into()],
            below_decks: vec!["Bd A".into(), "Bd B".into()],
        }
    }

    #[test]
    fn canonicalize_makes_seat_order_irrelevant_to_the_crew_hash() {
        let a = CrewCandidate {
            captain: "Cap A".into(),
            bridge: vec!["Br B".into(), "Br A".into()],
            below_decks: vec!["Bd B".into(), "Bd A".into()],
        };
        assert_eq!(canonical_hash(&a), canonical_hash(&crew()));
    }

    #[test]
    fn single_slot_neighbors_change_exactly_one_seat_and_never_duplicate_an_officer() {
        let base = crew();
        let neighbors = enumerate_single_slot_neighbors(&base, &pools(), &HashSet::new()).all();
        assert!(!neighbors.is_empty());
        for n in &neighbors {
            let changes = diff_crews(&base, &n.crew);
            assert_eq!(
                changes.len(),
                1,
                "expected a one-seat diff, got {changes:?} for {:?}",
                n.crew
            );
            let mut keys: Vec<String> = std::iter::once(normalize_officer_name(&n.crew.captain))
                .chain(n.crew.bridge.iter().map(|s| normalize_officer_name(s)))
                .chain(n.crew.below_decks.iter().map(|s| normalize_officer_name(s)))
                .collect();
            let before = keys.len();
            keys.sort();
            keys.dedup();
            assert_eq!(before, keys.len(), "officer seated twice in {:?}", n.crew);
        }
    }

    #[test]
    fn single_slot_neighbors_are_unique_and_exclude_the_source_crew() {
        let base = crew();
        let neighbors = enumerate_single_slot_neighbors(&base, &pools(), &HashSet::new()).all();
        let mut hashes: Vec<u64> = neighbors.iter().map(|n| n.hash).collect();
        let before = hashes.len();
        hashes.sort_unstable();
        hashes.dedup();
        assert_eq!(before, hashes.len(), "duplicate neighbors generated");
        assert!(!hashes.contains(&canonical_hash(&base)));
    }

    #[test]
    fn already_seen_crews_are_not_regenerated() {
        let base = crew();
        let all = enumerate_single_slot_neighbors(&base, &pools(), &HashSet::new()).all();
        let seen: HashSet<u64> = all.iter().take(3).map(|n| n.hash).collect();
        let filtered = enumerate_single_slot_neighbors(&base, &pools(), &seen).all();
        assert_eq!(filtered.len(), all.len() - 3);
        for n in &filtered {
            assert!(!seen.contains(&n.hash));
        }
    }

    #[test]
    fn enumeration_is_deterministic_across_calls() {
        let base = crew();
        let a = enumerate_single_slot_neighbors(&base, &pools(), &HashSet::new()).all();
        let b = enumerate_single_slot_neighbors(&base, &pools(), &HashSet::new()).all();
        let names = |v: &[Neighbor]| {
            v.iter()
                .map(|n| n.crew.clone())
                .collect::<Vec<CrewCandidate>>()
        };
        assert_eq!(names(&a), names(&b));
    }

    #[test]
    fn captain_swap_preserves_support_officers() {
        let base = crew();
        let neighbors = enumerate_single_slot_neighbors(&base, &pools(), &HashSet::new()).all();
        let captain_swaps: Vec<&Neighbor> = neighbors
            .iter()
            .filter(|n| n.crew.captain != base.captain)
            .collect();
        assert!(!captain_swaps.is_empty());
        for n in captain_swaps {
            assert_eq!(n.crew.bridge, base.bridge);
            assert_eq!(n.crew.below_decks, base.below_decks);
            let changes = diff_crews(&base, &n.crew);
            assert_eq!(
                kind_from_changes(&changes),
                RefinementKind::LocalCaptainSwap
            );
        }
    }

    #[test]
    fn non_captain_single_swaps_classify_as_local_swap() {
        let base = crew();
        let neighbors = enumerate_single_slot_neighbors(&base, &pools(), &HashSet::new()).all();
        let others: Vec<&Neighbor> = neighbors
            .iter()
            .filter(|n| n.crew.captain == base.captain)
            .collect();
        assert!(!others.is_empty());
        for n in others {
            let changes = diff_crews(&base, &n.crew);
            assert_eq!(kind_from_changes(&changes), RefinementKind::LocalSwap);
        }
    }

    #[test]
    fn destroy_repair_changes_multiple_slots_and_classifies_as_large_neighborhood() {
        let base = crew();
        let neighbors =
            enumerate_destroy_repair_neighbors(&base, &pools(), 2, 2, &HashSet::new(), 32);
        assert!(!neighbors.is_empty());
        let mut saw_multi = false;
        for n in &neighbors {
            let changes = diff_crews(&base, &n.crew);
            assert!(!changes.is_empty());
            if changes.len() >= 2 {
                saw_multi = true;
                assert_eq!(
                    kind_from_changes(&changes),
                    RefinementKind::LargeNeighborhoodRepair
                );
            }
            let mut keys: Vec<String> = std::iter::once(normalize_officer_name(&n.crew.captain))
                .chain(n.crew.bridge.iter().map(|s| normalize_officer_name(s)))
                .chain(n.crew.below_decks.iter().map(|s| normalize_officer_name(s)))
                .collect();
            let before = keys.len();
            keys.sort();
            keys.dedup();
            assert_eq!(before, keys.len(), "officer seated twice in {:?}", n.crew);
        }
        assert!(saw_multi, "destroy-repair produced no multi-slot neighbor");
    }

    #[test]
    fn destroy_repair_respects_its_budget() {
        let base = crew();
        let neighbors =
            enumerate_destroy_repair_neighbors(&base, &pools(), 2, 2, &HashSet::new(), 3);
        assert!(neighbors.len() <= 3);
    }

    #[test]
    fn destroy_repair_is_deterministic() {
        let base = crew();
        let a = enumerate_destroy_repair_neighbors(&base, &pools(), 2, 2, &HashSet::new(), 16);
        let b = enumerate_destroy_repair_neighbors(&base, &pools(), 2, 2, &HashSet::new(), 16);
        assert_eq!(
            a.iter().map(|n| n.hash).collect::<Vec<u64>>(),
            b.iter().map(|n| n.hash).collect::<Vec<u64>>()
        );
    }

    #[test]
    fn disabled_destroy_repair_generates_nothing() {
        let base = crew();
        assert!(
            enumerate_destroy_repair_neighbors(&base, &pools(), 0, 2, &HashSet::new(), 16)
                .is_empty()
        );
        assert!(
            enumerate_destroy_repair_neighbors(&base, &pools(), 2, 0, &HashSet::new(), 16)
                .is_empty()
        );
    }

    #[test]
    fn empty_pools_yield_no_neighbors() {
        let empty = OfficerPools {
            captains: Vec::new(),
            bridge: Vec::new(),
            below_decks: Vec::new(),
        };
        assert!(
            enumerate_single_slot_neighbors(&crew(), &empty, &HashSet::new())
                .all()
                .is_empty()
        );
    }

    #[test]
    fn diff_ignores_pure_reordering() {
        let a = crew();
        let b = CrewCandidate {
            captain: "Cap A".into(),
            bridge: vec!["Br B".into(), "Br A".into()],
            below_decks: vec!["Bd B".into(), "Bd A".into()],
        };
        assert!(diff_crews(&a, &b).is_empty());
    }

    #[test]
    fn method_labels_match_the_roadmap_names() {
        assert_eq!(RefinementKind::LocalSwap.method_label(), "local_swap");
        assert_eq!(
            RefinementKind::LocalCaptainSwap.method_label(),
            "local_captain_swap"
        );
        assert_eq!(
            RefinementKind::LargeNeighborhoodRepair.method_label(),
            "large_neighborhood_repair"
        );
    }

    #[test]
    fn provenance_gain_is_the_measured_improvement() {
        let p = RefinementProvenance {
            kind: RefinementKind::LocalSwap,
            source_crew: crew(),
            changed_slots: Vec::new(),
            baseline_score: 0.60,
            refined_score: 0.72,
        };
        assert!((p.gain() - 0.12).abs() < 1e-9);
    }

    #[test]
    fn constraints_reject_neighbors_that_drop_a_required_officer() {
        let base = crew();
        let constraints = CrewSearchConstraints {
            must_include: vec!["Br A".into()],
            ..Default::default()
        };
        let neighbors = enumerate_single_slot_neighbors(&base, &pools(), &HashSet::new()).all();
        let kept: Vec<&Neighbor> = neighbors
            .iter()
            .filter(|n| constraints.satisfies(&n.crew))
            .collect();
        assert!(kept.len() < neighbors.len(), "constraint filtered nothing");
        for n in kept {
            assert!(
                n.crew
                    .bridge
                    .iter()
                    .chain(n.crew.below_decks.iter())
                    .any(|s| normalize_officer_name(s) == normalize_officer_name("Br A"))
                    || normalize_officer_name(&n.crew.captain) == normalize_officer_name("Br A")
            );
        }
    }

    fn neighbor(name: &str, hash: u64) -> Neighbor {
        Neighbor {
            crew: CrewCandidate {
                captain: name.into(),
                bridge: Vec::new(),
                below_decks: Vec::new(),
            },
            hash,
        }
    }

    #[test]
    fn round_robin_takes_one_per_queue_and_short_queues_yield_their_share() {
        let queues = vec![
            vec![neighbor("a1", 1)],
            vec![neighbor("b1", 11), neighbor("b2", 12), neighbor("b3", 13)],
            vec![neighbor("c1", 21), neighbor("c2", 22), neighbor("c3", 23)],
        ];
        let taken: Vec<u64> = take_round_robin(queues, 6).iter().map(|n| n.hash).collect();
        assert_eq!(taken, vec![1, 11, 21, 12, 22, 13]);
    }

    #[test]
    fn round_robin_keeps_a_crew_found_by_two_queues_once() {
        let queues = vec![
            vec![neighbor("x", 7), neighbor("a", 1)],
            vec![neighbor("x", 7), neighbor("b", 2)],
        ];
        let taken: Vec<u64> = take_round_robin(queues, 10)
            .iter()
            .map(|n| n.hash)
            .collect();
        assert_eq!(taken, vec![7, 1, 2]);
        assert!(take_round_robin(vec![vec![neighbor("x", 7)]], 0).is_empty());
    }

    /// A roster whose captain pool alone exceeds the cap. Before the round-robin cap, the
    /// captain-first enumeration filled the whole round with captain swaps and never scouted a
    /// below-decks swap or a destroy-repair neighbor.
    fn large_roster() -> OfficerPools {
        OfficerPools {
            captains: (0..150).map(|i| format!("Cap {i:03}")).collect(),
            bridge: (0..40).map(|i| format!("Br {i:03}")).collect(),
            below_decks: (0..20).map(|i| format!("Bd {i:03}")).collect(),
        }
    }

    fn large_roster_crew() -> CrewCandidate {
        CrewCandidate {
            captain: "Cap 000".into(),
            bridge: vec!["Br 000".into(), "Br 001".into()],
            below_decks: vec!["Bd 000".into(), "Bd 001".into(), "Bd 002".into()],
        }
    }

    #[test]
    fn neighbor_cap_scouts_every_seat_group_when_one_pool_is_larger_than_the_cap() {
        let params = LocalRefinementParams::default();
        let crew = large_roster_crew();
        let mut before_cap = SeatGroupCounts::default();
        let neighbors = round_neighbors(
            &crew,
            &large_roster(),
            &HashSet::new(),
            &params,
            None,
            &mut before_cap,
        );
        assert_eq!(neighbors.len(), params.max_neighbors_per_round);
        assert!(before_cap.captain > params.max_neighbors_per_round);
        let mut scouted = SeatGroupCounts::default();
        for n in &neighbors {
            scouted.record(&crew, &n.crew);
        }
        // Destroy-repair has fewer neighbors than a quarter of the cap here, so all of them are
        // scouted and the three swap groups split the rest evenly.
        assert!(before_cap.multi_slot > 0);
        assert!(before_cap.multi_slot < params.max_neighbors_per_round / 4);
        assert_eq!(scouted.multi_slot, before_cap.multi_slot, "{scouted:?}");
        let swaps = [scouted.captain, scouted.bridge, scouted.below_decks];
        let (min, max) = (swaps.iter().min().unwrap(), swaps.iter().max().unwrap());
        assert!(*min > 0 && max - min <= 1, "{scouted:?}");
    }

    #[test]
    fn neighbor_cap_applies_constraints_before_sharing_the_cap() {
        let params = LocalRefinementParams::default();
        let crew = large_roster_crew();
        // Pinning the captain removes every captain swap; the other groups split the cap.
        let constraints = CrewSearchConstraints {
            must_include: vec!["Cap 000".into()],
            ..Default::default()
        };
        let mut before_cap = SeatGroupCounts::default();
        let neighbors = round_neighbors(
            &crew,
            &large_roster(),
            &HashSet::new(),
            &params,
            Some(&constraints),
            &mut before_cap,
        );
        assert_eq!(neighbors.len(), params.max_neighbors_per_round);
        assert!(neighbors.iter().all(|n| constraints.satisfies(&n.crew)));
        let mut scouted = SeatGroupCounts::default();
        for n in &neighbors {
            scouted.record(&crew, &n.crew);
        }
        assert_eq!(scouted.captain, 0);
        assert!(scouted.bridge > 0 && scouted.below_decks > 0, "{scouted:?}");
    }

    #[test]
    fn each_officer_is_tried_in_every_seat_of_its_group_before_the_next_officer() {
        let neighbors = enumerate_single_slot_neighbors(&crew(), &pools(), &HashSet::new());
        // "Br C" is the first bridge officer not already seated; it fills both bridge seats first.
        let first_two: Vec<CrewCandidate> = neighbors
            .bridge
            .iter()
            .take(2)
            .map(|n| n.crew.clone())
            .collect();
        assert_eq!(
            first_two[0].bridge,
            vec!["Br B".to_string(), "Br C".to_string()]
        );
        assert_eq!(
            first_two[1].bridge,
            vec!["Br A".to_string(), "Br C".to_string()]
        );
        assert_eq!(neighbors.bridge.len(), 4);
        assert_eq!(neighbors.below_decks.len(), 4);
        assert_eq!(neighbors.captain.len(), 2);
    }

    #[test]
    fn ranked_officers_lead_each_pool_without_adding_or_dropping_officers() {
        let ranked = RankedOfficerSeats {
            captains: vec!["cap c".into(), "Cap A".into()],
            bridge: vec!["Br D".into(), "Not In Pool".into(), "Br B".into()],
            below_decks: vec!["Bd C".into(), "Bd D".into(), "Bd C".into()],
            captain_synergy_partners: HashMap::new(),
        };
        let ordered = order_pools_by_rank(&pools(), &ranked);
        // The pool's spelling is kept even when the ranking spells the name differently.
        assert_eq!(ordered.captains, vec!["Cap C", "Cap A", "Cap B"]);
        assert_eq!(ordered.bridge, vec!["Br D", "Br B", "Br A", "Br C"]);
        assert_eq!(ordered.below_decks, vec!["Bd C", "Bd D", "Bd A", "Bd B"]);
        let unranked = order_pools_by_rank(&pools(), &RankedOfficerSeats::default());
        assert_eq!(unranked.captains, pools().captains);
        assert_eq!(unranked.bridge, pools().bridge);
        assert_eq!(unranked.below_decks, pools().below_decks);
    }

    #[test]
    fn reconfirm_seed_is_deterministic_and_avoids_every_climb_seed() {
        let used: HashSet<u64> = (0..8)
            .flat_map(|s| (0..6).map(move |r| (s, r)))
            .flat_map(|(s, r)| {
                let seed = round_seed(7, s, r);
                [seed, seed.wrapping_add(1)]
            })
            .collect();
        let seed = reconfirm_seed(7, &used);
        assert_eq!(seed, reconfirm_seed(7, &used));
        assert!(!used.contains(&seed));
        assert_ne!(seed, reconfirm_seed(8, &used));
        // A collision is stepped past rather than reused.
        let natural = reconfirm_seed(7, &HashSet::new());
        let blocked: HashSet<u64> = [natural, natural.wrapping_add(1)].into_iter().collect();
        assert_eq!(reconfirm_seed(7, &blocked), natural.wrapping_add(2));
    }

    mod with_registry {
        use super::*;
        use crate::data::data_registry::DataRegistry;
        use crate::data::heuristics::BelowDecksPoolMode;
        use crate::optimizer::crew_generator::{
            build_officer_pools_from_registry, NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS,
        };
        use crate::optimizer::monte_carlo::scenario::{
            build_shared_scenario_data_from_registry, DefenderOpponent,
        };

        const FINALIST_SIMS: usize = 120;
        const BELOW_DECKS: usize = 7;

        fn refine(threads: Option<usize>) -> LocalRefinementOutcome {
            let registry = DataRegistry::load().expect("data registry");
            let shared = build_shared_scenario_data_from_registry(
                &registry,
                "gorn_eviscerator",
                "494919636",
                Some(10),
                Some(60),
                Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
                crate::data::support_buffs::SupportBuffScenarioRequest::default(),
                DefenderOpponent::Hostile,
                None,
                None,
            );
            let pools = build_officer_pools_from_registry(
                &registry,
                BelowDecksPoolMode::Strict,
                None,
                Some(NO_ROSTER_IMPORT_PROFILE_ID_FOR_TESTS),
                BELOW_DECKS,
                None,
            )
            .expect("officer pools");
            // A catalog-order crew with a zero baseline on a fight it does not win outright: any
            // confirmed gain is an improvement, so the climb accepts moves for re-confirmation to
            // check.
            let seed_crew = CrewCandidate {
                captain: pools.captains[0].clone(),
                bridge: pools.bridge[..2].to_vec(),
                below_decks: pools.below_decks[..BELOW_DECKS].to_vec(),
            };
            let ctx = RefinementContext {
                objective: Default::default(),
                shared: &shared,
                pools: &pools,
                constraints: None,
                chain_grind: None,
                seed: 11,
                finalist_confirm_sims: FINALIST_SIMS,
            };
            let params = LocalRefinementParams {
                seed_crews: 1,
                max_rounds: 2,
                scout_sims: 24,
                confirm_sims: 48,
                max_neighbors_per_round: 24,
                confirm_top_k: 2,
                ..LocalRefinementParams::default()
            };
            let run = || refine_finalists(&ctx, &[(seed_crew.clone(), 0.0)], &params, || true);
            match threads {
                Some(n) => rayon::ThreadPoolBuilder::new()
                    .num_threads(n)
                    .build()
                    .expect("thread pool")
                    .install(run),
                None => run(),
            }
        }

        #[test]
        fn returned_crews_are_reconfirmed_at_the_finalists_depth() {
            let outcome = refine(None);
            assert!(
                outcome.stats.improvements_accepted > 0,
                "fixture must exercise re-confirmation: {:?}",
                outcome.stats
            );
            // One climb, so at most one crew to re-confirm and return.
            assert_eq!(outcome.stats.refined_crews_reconfirmed, 1);
            assert_eq!(outcome.results.len(), outcome.stats.refined_crews_returned);
            assert_eq!(outcome.provenance.len(), outcome.results.len());
            let scores = scores_by_hash(Default::default(), &outcome.results);
            for result in &outcome.results {
                assert_eq!(result.trials_run, FINALIST_SIMS);
                let hash = canonical_hash(&result.candidate);
                let prov = &outcome.provenance[&hash];
                assert_eq!(prov.refined_score, scores[&hash]);
                assert!(prov.refined_score > prov.baseline_score);
            }
        }

        #[test]
        fn refinement_output_does_not_depend_on_thread_count() {
            let summary = |o: &LocalRefinementOutcome| -> Vec<(u64, usize, u64)> {
                let mut rows: Vec<(u64, usize, u64)> = o
                    .results
                    .iter()
                    .map(|r| {
                        (
                            canonical_hash(&r.candidate),
                            r.trials_run,
                            r.win_rate.to_bits(),
                        )
                    })
                    .collect();
                rows.sort_unstable();
                rows
            };
            let single = refine(Some(1));
            let multi = refine(Some(4));
            assert_eq!(single.stats, multi.stats);
            assert_eq!(summary(&single), summary(&multi));
        }
    }
}
