//! Unified Multi-Lane Discovery Portfolio optimizer (`OptimizerStrategy::Portfolio`).
//!
//! Combines five complementary components under one deterministic, budget-bounded pipeline:
//! 1. **Multi-lane candidate generation** over the full scenario-eligible officer pools:
//!    - Optional user / heuristic `warm_start` crews (`warm_start`)
//!    - 6-beam slot-by-slot LCARS Diversity Beam Search (`beam_diversity`)
//!    - Stratified Random exploration across captain strata & below-decks families (`random_stratified`)
//! 2. **Multi-fidelity Hyperband / Successive-Halving CRN Racing** (`racing.rs`):
//!    - Screens wide candidate sets through incremental trial brackets (`6 -> 18 -> 54 -> 144`)
//!      with zero wasted trials, CI-overlap retention, and captain-stratum protection.
//! 3. **Quality-Diversity (MAP-Elites) Archive** (`qd_archive.rs`):
//!    - Maintains the best crew per `(captain_group, speed_bucket, survival_bucket)` cell.
//! 4. **Climbing rounds** (`portfolio_neighbor`):
//!    - Half of the crews (see [`CrewPlan`]) go to rounds that swap one officer of the best crews
//!      found so far. Any officer of the pool can take the seat. Every round races on the exact same
//!      CRN seed panel, and the next round starts from its results.
//! 5. **Diverse Archive Promotion + Independent-Seed Confirmation**:
//!    - Promotes global leaders plus diverse QD archive elites (`qd_archive`), then confirms every
//!      finalist on a decorrelated confirmation seed so racing selection noise never leaks into
//!      reported win rates or rankings.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tracing::info;

use super::OptimizationObjective;
use crate::data::data_registry::DataRegistry;
use crate::optimizer::beam::{
    propose_diversity_beam_crews_from_pools_with_seats, BeamSearchParams, RankedOfficerSeats,
    METHOD_BEAM_DIVERSITY,
};
use crate::optimizer::constraints::{normalize_officer_name, CrewSearchConstraints};
use crate::optimizer::crew_generator::{
    build_officer_pools_from_registry_for_tags, filter_officer_pools_for_scenario, CrewCandidate,
    BRIDGE_SLOTS,
};
use crate::optimizer::deep_polish::{
    run_deep_polish, DeepPolishInputs, DeepPolishReport, METHOD_DEEP_POLISH,
};
use crate::optimizer::monte_carlo::scenario::{
    build_shared_scenario_data_from_registry_with_context, SharedScenarioData,
};
use crate::optimizer::monte_carlo::{
    crew_candidate_stable_hash, run_monte_carlo_with_shared,
    run_monte_carlo_with_shared_variable_iterations, SimulationResult,
};
use crate::optimizer::qd_archive::{
    captain_group_lookup_from_registry, resolve_captain_group, BehaviorCell,
    QualityDiversityArchive,
};
use crate::optimizer::racing::{
    run_hyperband_racing_with_shared, RacingConfig, RacingOutcome, PHASE_RACE_COARSE,
};
use crate::optimizer::random_stratified::{StratifiedSampleParams, METHOD_RANDOM_STRATIFIED};
use crate::optimizer::ranking::{rank_order, RankedCrewResult};
use crate::optimizer::tiered::{
    apply_confirm_sims_budget_cap, confirm_ranking_uncertainty_width,
    confirm_sims_from_uncertainty_widths, tiered_top_k_for_workload, TieredScoutBudgetStats,
};
use crate::optimizer::{
    scenario_support_buff_request, CrewRules, OptimizationScenario, OptimizeCandidateFunnel,
    OptimizeProgressTick,
};
use crate::parallel::{batch_ranges, monte_carlo_batch_count_for_candidates};

pub const METHOD_PORTFOLIO_WARM_START: &str = "warm_start";
pub const METHOD_PORTFOLIO_NEIGHBOR: &str = "portfolio_neighbor";
pub const METHOD_QD_ARCHIVE: &str = "qd_archive";

/// Progress label of the climbing rounds.
pub const PHASE_PORTFOLIO_CLIMB: &str = "portfolio_climb";

/// Crews a Portfolio search tests when `max_candidates` is omitted.
pub const DEFAULT_PORTFOLIO_CANDIDATES: usize = 4_096;
/// Default deepest racing bracket cap when `tiered_scout_sims` is omitted for Portfolio.
pub const DEFAULT_PORTFOLIO_SCOUT_CAP: usize = 144;
/// Maximum behavioral cells retained in the MAP-Elites archive.
const DEFAULT_ARCHIVE_MAX_CELLS: usize = 128;

/// Climbing rounds that share the climbing crews. Each round builds on the results of the one
/// before, so more rounds climb further and fewer rounds look wider around each crew.
const CLIMB_ROUNDS: usize = 12;
/// Smallest climbing round. A small search runs fewer rounds instead of smaller ones.
const MIN_CLIMB_ROUND: usize = 24;
/// Crews that a climbing round builds on: the best one, and the best one whose captain belongs to
/// another group.
const CLIMB_ELITES: usize = 2;
/// A climbing round looks this far down the ranking, in pairs of crews, for swaps nobody tried yet.
const MAX_CLIMB_PAIRS: usize = 64;
/// Crews that advance from each rung of a climbing race, and the borderline crews kept with them.
/// Only the best swaps matter here because the next round starts from them.
const CLIMB_SURVIVORS: usize = 4;

/// How a search divides its crews. One half explores the whole pool. The other half climbs: round
/// after round it swaps single officers of the best crews found so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrewPlan {
    pub explore: usize,
    pub climb: usize,
    /// Crews per climbing round.
    pub climb_round: usize,
}

impl CrewPlan {
    pub fn new(max_crews: usize) -> Self {
        let climb = max_crews / 2;
        Self {
            explore: max_crews - climb,
            climb,
            climb_round: climb.div_ceil(CLIMB_ROUNDS).max(MIN_CLIMB_ROUND),
        }
    }

    /// About how many trials the whole plan races, before confirmation.
    pub fn expected_race_trials(&self, scout_cap: usize, top_k: usize) -> u64 {
        let round = |crews: usize| climbing_race(crews, scout_cap, None).expected_trials(crews);
        let full_rounds = (self.climb / self.climb_round) as u64;
        RacingConfig::for_workload(self.explore, scout_cap, top_k, None)
            .expected_trials(self.explore)
            + full_rounds * round(self.climb_round)
            + round(self.climb % self.climb_round)
    }
}

/// Race settings of one climbing round.
fn climbing_race(crews: usize, scout_cap: usize, trial_budget: Option<u64>) -> RacingConfig {
    RacingConfig {
        min_survivors: CLIMB_SURVIVORS.min(crews.max(1)),
        max_ci_overlap_extra: CLIMB_SURVIVORS,
        protect_captain_strata: false,
        max_protected_strata: 0,
        ..RacingConfig::for_workload(crews, scout_cap, CLIMB_SURVIVORS, trial_budget)
    }
}

/// Workload-scaled deepest racing bracket cap when `tiered_scout_sims` is omitted.
/// Always stays below `confirm_sims` (at most half when `confirm_sims > 16`) so small smoke runs
/// never spend more trials racing than confirming.
pub fn default_portfolio_scout_cap(max_crews: usize, confirm_sims: usize) -> usize {
    let base = if max_crews <= 32 {
        64
    } else if max_crews <= 128 {
        96
    } else {
        DEFAULT_PORTFOLIO_SCOUT_CAP
    };
    if confirm_sims <= 16 {
        confirm_sims.max(1)
    } else {
        base.min((confirm_sims / 2).max(16))
    }
}

/// Workload-scaled confirmation finalist count when `tiered_top_k` is omitted.
/// Honors small candidate caps (`max_crews < 20`) instead of confirming beyond the requested scope.
pub fn default_portfolio_top_k(max_crews: usize) -> usize {
    tiered_top_k_for_workload(max_crews).min(max_crews.max(1))
}

/// Decorrelated confirmation seed for portfolio finalists so selection noise from racing
/// never biases reported confirmation win rates or rankings.
#[inline]
pub fn portfolio_confirmation_seed(selection_seed: u64) -> u64 {
    selection_seed
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        .rotate_left(17)
        ^ 0x506F_7274_436F_6E66 // "PortConf"
}

/// Complete output of [`run_portfolio_with_registry_with_progress`].
#[derive(Debug, Clone)]
pub struct PortfolioOutcome {
    pub ranked: Vec<RankedCrewResult>,
    pub candidate_funnel: OptimizeCandidateFunnel,
    pub resolved_params: (usize, usize, usize),
    pub scout_budget: TieredScoutBudgetStats,
    pub random_exploration_hashes: HashSet<u64>,
    /// Discovery lanes of every ranked crew. When local refinement follows, of every raced crew.
    pub proposing_methods_by_hash: HashMap<u64, Vec<String>>,
    /// Behavioral cell label of the same crews.
    pub qd_cells_by_hash: HashMap<u64, String>,
    /// `Some` only when the opt-in deep search ran.
    pub deep_polish_report: Option<DeepPolishReport>,
    /// Crews the deep search certified as local optima (no tested swap helped).
    pub local_optimum_certified_hashes: HashSet<u64>,
}

/// The discovery lanes that proposed each crew, one bit per lane. A wide search records every crew
/// but spells out the labels only for the crews it reports.
#[derive(Default)]
struct LaneRecord {
    by_hash: HashMap<u64, u8>,
}

impl LaneRecord {
    /// Lanes in the order a search runs them, which is also the order of a crew's labels.
    const LANES: [&'static str; 6] = [
        METHOD_PORTFOLIO_WARM_START,
        METHOD_BEAM_DIVERSITY,
        METHOD_RANDOM_STRATIFIED,
        METHOD_PORTFOLIO_NEIGHBOR,
        METHOD_DEEP_POLISH,
        METHOD_QD_ARCHIVE,
    ];

    fn record(&mut self, hash: u64, lane: &'static str) {
        let bit = Self::LANES.iter().position(|l| *l == lane);
        debug_assert!(bit.is_some(), "unlisted lane {lane}");
        *self.by_hash.entry(hash).or_default() |= bit.map_or(0, |b| 1 << b);
    }

    fn labels(&self, hash: u64) -> Vec<String> {
        let bits = self.by_hash.get(&hash).copied().unwrap_or(0);
        Self::LANES
            .iter()
            .enumerate()
            .filter(|(bit, _)| bits & (1 << bit) != 0)
            .map(|(_, lane)| lane.to_string())
            .collect()
    }

    /// Labels of `reported` crews, or of every recorded crew when `reported` is `None`.
    fn labels_by_hash(&self, reported: Option<&HashSet<u64>>) -> HashMap<u64, Vec<String>> {
        let label = |hash: u64| (hash, self.labels(hash));
        match reported {
            Some(hashes) => hashes.iter().copied().map(label).collect(),
            None => self.by_hash.keys().copied().map(label).collect(),
        }
    }
}

/// Results of one race with their crew hashes, in the same order.
#[derive(Default)]
struct RacedCrews {
    results: Vec<SimulationResult>,
    hashes: Vec<u64>,
}

impl RacedCrews {
    fn extend(&mut self, results: Vec<SimulationResult>, hashes: Vec<u64>) {
        self.results.extend(results);
        self.hashes.extend(hashes);
    }

    /// Hash and result of each crew, in the exact order of [`OptimizationObjective::rank`].
    fn ranked_rows(&self, objective: OptimizationObjective) -> Vec<(u64, &SimulationResult)> {
        rank_order(objective, &self.results, &self.hashes)
            .into_iter()
            .map(|idx| (self.hashes[idx], &self.results[idx]))
            .collect()
    }

    fn ranked(&self, objective: OptimizationObjective) -> Vec<&SimulationResult> {
        self.ranked_rows(objective)
            .into_iter()
            .map(|(_, result)| result)
            .collect()
    }
}

/// Captain group of a crew, resolved once per captain name.
struct CaptainGroups<'a> {
    lookup: &'a HashMap<String, String>,
    by_captain: HashMap<String, Arc<str>>,
}

impl<'a> CaptainGroups<'a> {
    fn new(lookup: &'a HashMap<String, String>) -> Self {
        Self {
            lookup,
            by_captain: HashMap::new(),
        }
    }

    fn of(&mut self, captain: &str) -> Arc<str> {
        if let Some(group) = self.by_captain.get(captain) {
            return group.clone();
        }
        let group: Arc<str> = resolve_captain_group(captain, self.lookup).into();
        self.by_captain.insert(captain.to_string(), group.clone());
        group
    }
}

/// An officer who can take a seat, with the name form that crews are compared by.
struct Replacement<'a> {
    name: &'a str,
    normalized: String,
}

fn replacements<'a>(names: impl IntoIterator<Item = &'a String>) -> Vec<Replacement<'a>> {
    let mut listed: HashSet<String> = HashSet::new();
    names
        .into_iter()
        .map(|name| Replacement {
            name,
            normalized: normalize_officer_name(name),
        })
        .filter(|r| !r.normalized.is_empty() && listed.insert(r.normalized.clone()))
        .collect()
}

#[derive(Clone, Copy)]
enum Seat {
    Captain,
    Bridge(usize),
    BelowDecks(usize),
}

/// Every one-officer swap of a crew, for any seat and any officer of the scenario's pools.
struct SwapPool<'a> {
    ranked_seats: &'a RankedOfficerSeats,
    constraints: Option<&'a CrewSearchConstraints>,
    captains: Vec<Replacement<'a>>,
    bridge: Vec<Replacement<'a>>,
    below_decks: Vec<Replacement<'a>>,
}

impl<'a> SwapPool<'a> {
    /// Native synergy partners of a captain that come before the other bridge officers.
    const SYNERGY_PARTNERS: usize = 6;

    fn new(
        ranked_seats: &'a RankedOfficerSeats,
        constraints: Option<&'a CrewSearchConstraints>,
    ) -> Self {
        Self {
            ranked_seats,
            constraints: constraints.filter(|c| !c.is_empty()),
            captains: replacements(&ranked_seats.captains),
            bridge: replacements(&ranked_seats.bridge),
            below_decks: replacements(&ranked_seats.below_decks),
        }
    }

    /// Swaps of one crew for bridge, below decks and captain. Each list starts with the officers
    /// that the scenario ranks highest and offers every slot an officer before the next officer.
    fn swaps_of(&self, crew: &CrewCandidate) -> [Vec<(Seat, &'a str)>; 3] {
        let aboard: HashSet<String> = std::iter::once(&crew.captain)
            .chain(&crew.bridge)
            .chain(&crew.below_decks)
            .map(|name| normalize_officer_name(name))
            .collect();
        let partners = self
            .ranked_seats
            .captain_synergy_partners
            .get(&normalize_officer_name(&crew.captain));
        let partners = replacements(partners.into_iter().flatten().take(Self::SYNERGY_PARTNERS));
        let is_partner = |r: &Replacement| partners.iter().any(|p| p.normalized == r.normalized);

        let bridge = partners
            .iter()
            .chain(self.bridge.iter().filter(|r| !is_partner(r)))
            .filter(|r| !aboard.contains(&r.normalized))
            .flat_map(|r| {
                (0..crew.bridge.len().min(BRIDGE_SLOTS)).map(|slot| (Seat::Bridge(slot), r.name))
            })
            .collect();
        let below_decks = self
            .below_decks
            .iter()
            .filter(|r| !aboard.contains(&r.normalized))
            .flat_map(|r| (0..crew.below_decks.len()).map(|slot| (Seat::BelowDecks(slot), r.name)))
            .collect();
        let captains = self
            .captains
            .iter()
            .filter(|r| !aboard.contains(&r.normalized))
            .map(|r| (Seat::Captain, r.name))
            .collect();
        [bridge, below_decks, captains]
    }

    /// Add swaps of `elites` that are not in `already_seen` to `round` until it holds `round_size`
    /// crews. Crews and seats take turns (2 bridge, 2 below decks and 1 captain swap per crew), so a
    /// small round still covers all of them. Returns whether any swap is left.
    fn fill_round(
        &self,
        elites: &[&CrewCandidate],
        already_seen: &mut HashSet<u64>,
        round: &mut Vec<CrewCandidate>,
        round_size: usize,
    ) -> bool {
        const SWAPS_PER_TURN: [usize; 3] = [2, 2, 1];
        let mut queues: Vec<_> = elites
            .iter()
            .map(|&elite| (elite, self.swaps_of(elite).map(Vec::into_iter)))
            .collect();
        loop {
            let mut progressed = false;
            for (elite, seats) in &mut queues {
                for (swaps, turn) in seats.iter_mut().zip(SWAPS_PER_TURN) {
                    for _ in 0..turn {
                        if round.len() >= round_size {
                            return true;
                        }
                        let fresh = swaps.find_map(|(seat, name)| {
                            let crew = with_swap(elite, seat, name);
                            let hash = crew_candidate_stable_hash(&crew);
                            let allowed = !already_seen.contains(&hash)
                                && self.constraints.is_none_or(|c| c.satisfies(&crew));
                            allowed.then_some((hash, crew))
                        });
                        let Some((hash, crew)) = fresh else { break };
                        already_seen.insert(hash);
                        round.push(crew);
                        progressed = true;
                    }
                }
            }
            if !progressed {
                return false;
            }
        }
    }
}

fn with_swap(crew: &CrewCandidate, seat: Seat, name: &str) -> CrewCandidate {
    let mut next = crew.clone();
    *match seat {
        Seat::Captain => &mut next.captain,
        Seat::Bridge(slot) => &mut next.bridge[slot],
        Seat::BelowDecks(slot) => &mut next.below_decks[slot],
    } = name.to_string();
    next
}

/// Positions of up to `max_elites` crews to build on, from a ranking given as its captains: the
/// `leader_count` best crews, then the best crew of each further captain group, then the next best.
fn select_diverse_elites<'a>(
    ranked_captains: impl Iterator<Item = &'a str> + Clone,
    captain_groups: &mut CaptainGroups,
    max_elites: usize,
    leader_count: usize,
) -> Vec<usize> {
    let mut picked: Vec<usize> = Vec::with_capacity(max_elites);
    let mut groups: HashSet<Arc<str>> = HashSet::new();
    for (position, captain) in ranked_captains.clone().enumerate() {
        if picked.len() >= max_elites {
            break;
        }
        if groups.insert(captain_groups.of(captain)) || position < leader_count {
            picked.push(position);
        }
    }
    for position in 0..ranked_captains.count() {
        if picked.len() >= max_elites {
            break;
        }
        if !picked.contains(&position) {
            picked.push(position);
        }
    }
    picked
}

/// Add the trials of one race to the search's totals.
fn record_race_trials(stats: &mut TieredScoutBudgetStats, race: &RacingOutcome) {
    for (rung, bracket) in race.brackets.iter().enumerate() {
        if rung == 0 {
            stats.coarse_pass_trials += bracket.trials_executed;
        } else {
            stats.refine_pass_trials += bracket.trials_executed;
        }
    }
    stats.scout_trials_executed_total += race.executed_trials;
}

/// Run the full multi-lane discovery portfolio using `DataRegistry` with cooperative progress and
/// cancellation.
pub(crate) fn run_portfolio_with_registry_with_progress<F, G>(
    registry: &DataRegistry,
    scenario: &OptimizationScenario<'_>,
    mut on_progress: F,
    mut eval_should_continue: G,
) -> PortfolioOutcome
where
    F: FnMut(OptimizeProgressTick) -> bool,
    G: FnMut() -> bool,
{
    let mut shared: SharedScenarioData = build_shared_scenario_data_from_registry_with_context(
        registry,
        scenario.ship,
        scenario.hostile,
        scenario.ship_tier,
        scenario.ship_level,
        scenario.profile_id,
        scenario_support_buff_request(scenario),
        scenario.defender_opponent,
        scenario.player_defender_officer_crew.clone(),
        scenario.pvp.clone(),
        scenario.effective_engagement_override(),
    );
    shared.single_fight_objective = scenario.objective;

    let max_crews = scenario
        .max_candidates
        .unwrap_or(DEFAULT_PORTFOLIO_CANDIDATES)
        .max(1);
    let plan = CrewPlan::new(max_crews);
    let beam_target = ((plan.explore as f64) * 0.55).round().max(1.0) as usize;
    let random_target = plan.explore.saturating_sub(beam_target);

    let mut lanes = LaneRecord::default();
    let mut seen_hashes: HashSet<u64> = HashSet::with_capacity(max_crews + 32);
    let mut initial_candidates: Vec<CrewCandidate> = Vec::with_capacity(plan.explore + 32);

    // Lane 1: Warm-start crews (eligibility + constraints filtered).
    let crew_rules = CrewRules::new(scenario, Some(registry));
    let warm_filtered = crew_rules.apply(scenario.warm_start.clone());
    let warm_count = warm_filtered.len();
    for crew in warm_filtered {
        let h = crew_candidate_stable_hash(&crew);
        lanes.record(h, METHOD_PORTFOLIO_WARM_START);
        if seen_hashes.insert(h) {
            initial_candidates.push(crew);
        }
    }

    // Build scenario-filtered pools once so Beam, Stratified Random, and Neighbor Swap all avoid
    // non-combat loot officers (unless `max_expected_loot` is active and the loot applies) and
    // statically impossible seats (e.g. `EnemyInterceptor` against a `Survey` target).
    let mut elig_tags = shared.engagement_enemy_types.0.clone();
    if !elig_tags.contains(&scenario.enemy_type) {
        elig_tags.push(scenario.enemy_type);
    }
    let loot_objective_active = scenario.optimizes_loot();
    let scenario_pools = build_officer_pools_from_registry_for_tags(
        registry,
        scenario.below_decks_pool_mode,
        Some(elig_tags.as_slice()),
        scenario.profile_id,
        scenario.below_decks_slots,
        scenario.constraints.as_ref(),
    )
    .map(|pools| {
        filter_officer_pools_for_scenario(
            registry,
            &shared,
            pools,
            scenario.below_decks_pool_mode,
            scenario.below_decks_slots,
            loot_objective_active,
            scenario.constraints.as_ref(),
        )
    });

    // Lane 2: 6-beam slot-by-slot LCARS Diversity Beam Search over scenario-filtered legal pools.
    let (beam_crews, ranked_seats) = match scenario_pools.as_ref() {
        Some(pools) => propose_diversity_beam_crews_from_pools_with_seats(
            registry,
            &shared,
            pools,
            super::beam::BeamMode::portfolio(loot_objective_active),
            &BeamSearchParams {
                target_count: beam_target,
                below_decks_slots: scenario.below_decks_slots,
                below_decks_pool_mode: scenario.below_decks_pool_mode,
                enemy_type: scenario.enemy_type,
                profile_id: scenario.profile_id,
                constraints: scenario.constraints.as_ref(),
            },
        ),
        None => (Vec::new(), RankedOfficerSeats::default()),
    };
    let beam_crews = crew_rules.apply(beam_crews);
    let beam_count = beam_crews.len();
    for crew in beam_crews {
        let h = crew_candidate_stable_hash(&crew);
        lanes.record(h, METHOD_BEAM_DIVERSITY);
        if seen_hashes.insert(h) {
            initial_candidates.push(crew);
        }
    }

    // Lane 3: Stratified Random exploration over scenario-filtered legal pools (bypasses static bias).
    // If beam produced fewer crews than `beam_target` (e.g. tight constraints), hand leftover
    // candidate slots to stratified random so total breadth stays high.
    let effective_random_target = plan
        .explore
        .saturating_sub(initial_candidates.len())
        .max(random_target);
    let random_crews = match scenario_pools.as_ref() {
        Some(pools) => {
            crate::optimizer::random_stratified::sample_stratified_random_crews_from_pools(
                registry,
                pools,
                &StratifiedSampleParams {
                    count: effective_random_target,
                    seed: scenario.seed,
                    below_decks_slots: scenario.below_decks_slots,
                    below_decks_pool_mode: scenario.below_decks_pool_mode,
                    enemy_type: scenario.enemy_type,
                    profile_id: scenario.profile_id,
                    constraints: scenario.constraints.as_ref(),
                    exclude_hashes: Some(&seen_hashes),
                },
            )
        }
        None => Vec::new(),
    };
    let random_crews = crew_rules.apply(random_crews);
    let mut random_exploration_hashes: HashSet<u64> = HashSet::with_capacity(random_crews.len());
    for crew in random_crews {
        let h = crew_candidate_stable_hash(&crew);
        lanes.record(h, METHOD_RANDOM_STRATIFIED);
        random_exploration_hashes.insert(h);
        if seen_hashes.insert(h) {
            initial_candidates.push(crew);
        }
    }

    let generated_total = beam_count + random_exploration_hashes.len();
    let n_initial = initial_candidates.len();
    let scout_cap = scenario
        .tiered_scout_sims
        .unwrap_or_else(|| default_portfolio_scout_cap(max_crews, scenario.simulation_count))
        .max(1);
    let top_k = scenario
        .tiered_top_k
        .unwrap_or_else(|| default_portfolio_top_k(max_crews))
        .max(1);

    if n_initial == 0 || !eval_should_continue() {
        return PortfolioOutcome {
            ranked: Vec::new(),
            candidate_funnel: OptimizeCandidateFunnel::with_counts(
                generated_total,
                warm_count,
                n_initial,
                n_initial,
                None,
                n_initial,
                0,
            ),
            resolved_params: (n_initial, scout_cap, top_k),
            scout_budget: TieredScoutBudgetStats::default(),
            random_exploration_hashes,
            proposing_methods_by_hash: HashMap::new(),
            qd_cells_by_hash: HashMap::new(),
            deep_polish_report: None,
            local_optimum_certified_hashes: HashSet::new(),
        };
    }

    let group_lookup = captain_group_lookup_from_registry(registry);
    let total_racing_budget = scenario.portfolio_racing_trial_budget;

    // Climbing tests whatever exploring left of the crew limit. That can differ from the plan by a
    // few crews: warm-start crews come on top of the other lanes, and tight constraints leave gaps.
    let climb_crews = max_crews.saturating_sub(n_initial);
    // An optional racing trial budget is split like the crews. Climbing also gets what is left over.
    let explore_budget =
        total_racing_budget.map(|budget| budget.div_ceil(if climb_crews > 0 { 2 } else { 1 }));

    info!(
        strategy = "portfolio",
        seed = scenario.seed,
        warm_start = warm_count as u64,
        beam_candidates = beam_count as u64,
        random_candidates = random_exploration_hashes.len() as u64,
        initial_candidates = n_initial as u64,
        scout_cap = scout_cap as u64,
        top_k = top_k as u64,
        racing_trial_budget = total_racing_budget.unwrap_or(0),
        "optimize_portfolio_started"
    );

    // Stage 2: Multi-fidelity Hyperband / Successive-Halving CRN racing on initial pool.
    let mut stage2_cfg = RacingConfig::for_workload(n_initial, scout_cap, top_k, explore_budget);
    stage2_cfg.objective = scenario.objective;
    let stage2 = run_hyperband_racing_with_shared(
        &shared,
        initial_candidates,
        scenario.seed,
        scenario.chain_grind.as_ref(),
        &stage2_cfg,
        &group_lookup,
        None,
        |tick| eval_should_continue() && on_progress(tick),
    );

    let mut budget_stats = TieredScoutBudgetStats::default();
    record_race_trials(&mut budget_stats, &stage2);

    if stage2.cancelled || stage2.all_results.is_empty() {
        return PortfolioOutcome {
            ranked: Vec::new(),
            candidate_funnel: OptimizeCandidateFunnel::with_counts(
                generated_total,
                warm_count,
                n_initial,
                n_initial,
                None,
                n_initial,
                0,
            ),
            resolved_params: (n_initial, scout_cap, top_k),
            scout_budget: budget_stats,
            random_exploration_hashes,
            proposing_methods_by_hash: HashMap::new(),
            qd_cells_by_hash: HashMap::new(),
            deep_polish_report: None,
            local_optimum_certified_hashes: HashSet::new(),
        };
    }

    let mut raced = RacedCrews {
        results: stage2.all_results,
        hashes: stage2.result_hashes,
    };
    let mut captain_groups = CaptainGroups::new(&group_lookup);
    let mut archive =
        QualityDiversityArchive::with_objective(DEFAULT_ARCHIVE_MAX_CELLS, scenario.objective);
    // Cell labels go to the reported crews: the confirmed ones, plus crews that a later local
    // refinement may add to them after this search raced them without confirming.
    let refinement_follows = scenario.local_refinement.is_some();
    let mut qd_cells_by_hash: HashMap<u64, String> = HashMap::new();
    let archive_raced = |archive: &mut QualityDiversityArchive,
                         cells: &mut HashMap<u64, String>,
                         captain_groups: &mut CaptainGroups,
                         results: &[SimulationResult],
                         hashes: &[u64]| {
        for (sim, &hash) in results.iter().zip(hashes) {
            let group = captain_groups.of(&sim.candidate.captain);
            if refinement_follows {
                let cell = BehaviorCell::from_result(sim, group.clone());
                cells.insert(hash, cell.label());
            }
            archive.insert(sim, hash, group);
        }
    };
    archive_raced(
        &mut archive,
        &mut qd_cells_by_hash,
        &mut captain_groups,
        &raced.results,
        &raced.hashes,
    );

    // Stage 3: climbing rounds. Each one swaps single officers of the best crews so far.
    let swaps = SwapPool::new(&ranked_seats, scenario.constraints.as_ref());
    let mut climbed = 0usize;
    // Crews whose swaps have all been tried.
    let mut exhausted: HashSet<u64> = HashSet::new();
    while climbed < climb_crews && eval_should_continue() {
        let round_size = plan.climb_round.min(climb_crews - climbed);
        let remaining_budget = total_racing_budget
            .map(|total| total.saturating_sub(budget_stats.scout_trials_executed_total));
        let mut round_cfg = climbing_race(round_size, scout_cap, remaining_budget);
        round_cfg.objective = scenario.objective;
        // A budget that cannot give every crew of the round its first fights counts as spent.
        let first_fights = (round_size * round_cfg.brackets[0]) as u64;
        if remaining_budget.is_some_and(|left| left < first_fights) {
            break;
        }

        let mut open = raced.ranked_rows(scenario.objective);
        let leaders = open.iter().take(5).map(|(_, r)| (*r).clone()).collect();
        let mut leaders = Some(scenario.objective.rank(leaders));
        open.retain(|(hash, _)| !exhausted.contains(hash));

        let mut neighbors: Vec<CrewCandidate> = Vec::with_capacity(round_size);
        for _ in 0..MAX_CLIMB_PAIRS {
            let captains = open.iter().map(|(_, r)| r.candidate.captain.as_str());
            let elites = select_diverse_elites(captains, &mut captain_groups, CLIMB_ELITES, 1);
            let crews: Vec<&CrewCandidate> = elites.iter().map(|&i| &open[i].1.candidate).collect();
            if swaps.fill_round(&crews, &mut seen_hashes, &mut neighbors, round_size) {
                break;
            }
            for &position in elites.iter().rev() {
                exhausted.insert(open.remove(position).0);
            }
            if open.is_empty() {
                break;
            }
        }
        let neighbors = crew_rules.apply(neighbors);
        if neighbors.is_empty() {
            break;
        }
        for crew in &neighbors {
            lanes.record(crew_candidate_stable_hash(crew), METHOD_PORTFOLIO_NEIGHBOR);
        }

        let n_round = neighbors.len();
        let round = run_hyperband_racing_with_shared(
            &shared,
            neighbors,
            scenario.seed, // Same CRN seed panel as Stage 2 for paired comparisons!
            scenario.chain_grind.as_ref(),
            &round_cfg,
            &group_lookup,
            None,
            |tick| {
                // One steady count for all rounds. The preview shows the best crews of the whole
                // search, not those of the current round.
                let tested = if tick.phase == PHASE_RACE_COARSE {
                    tick.crews_done as usize
                } else {
                    n_round
                };
                eval_should_continue()
                    && on_progress(OptimizeProgressTick {
                        crews_done: (climbed + tested) as u32,
                        total_crews: climb_crews as u32,
                        phase: PHASE_PORTFOLIO_CLIMB,
                        partial_top: leaders.take(),
                    })
            },
        );
        climbed += n_round;
        record_race_trials(&mut budget_stats, &round);
        if round.cancelled {
            break;
        }
        archive_raced(
            &mut archive,
            &mut qd_cells_by_hash,
            &mut captain_groups,
            &round.all_results,
            &round.result_hashes,
        );
        raced.extend(round.all_results, round.result_hashes);
    }

    budget_stats.scout_trials_final = raced.results.iter().map(|r| r.trials_run as u64).sum();
    let total_screened = n_initial + climbed;

    // Stage 3b (opt-in): deep polish of the top raced crews and each captain group's best crew.
    let mut deep_polish_report: Option<DeepPolishReport> = None;
    let mut local_optimum_certified_hashes: HashSet<u64> = HashSet::new();
    let mut polished_sims: Vec<SimulationResult> = Vec::new();
    if let Some(deep_params) = scenario.deep_polish.as_ref() {
        if eval_should_continue() {
            let sorted_for_deep = raced.ranked(scenario.objective);
            let seed_sims: Vec<SimulationResult> = select_diverse_elites(
                sorted_for_deep.iter().map(|r| r.candidate.captain.as_str()),
                &mut captain_groups,
                deep_params.max_seeds,
                deep_params.leader_seeds,
            )
            .into_iter()
            .map(|position| sorted_for_deep[position].clone())
            .collect();
            let polish = run_deep_polish(
                &DeepPolishInputs {
                    objective: scenario.objective,
                    scenario,
                    crew_rules: &crew_rules,
                    shared: &shared,
                    ranked_seats: &ranked_seats,
                    group_lookup: &group_lookup,
                },
                deep_params,
                &seed_sims,
                &mut on_progress,
                &mut eval_should_continue,
            );
            for sim in &polish.polished {
                let h = crew_candidate_stable_hash(&sim.candidate);
                if polish.provenance.contains_key(&h) {
                    lanes.record(h, METHOD_DEEP_POLISH);
                }
            }
            info!(
                strategy = "portfolio",
                seed = scenario.seed,
                seeds_polished = polish.report.seeds_polished as u64,
                rounds_run = polish.report.rounds_run as u64,
                neighbors_raced = polish.report.neighbors_raced as u64,
                improvements_accepted = polish.report.improvements_accepted as u64,
                local_optima_certified = polish.report.local_optima_certified as u64,
                deep_polish_trials = polish.report.trials_executed,
                "optimize_portfolio_deep_polish_completed"
            );
            local_optimum_certified_hashes = polish.certified_hashes;
            deep_polish_report = Some(polish.report);
            polished_sims = polish.polished;
        } else {
            deep_polish_report = Some(DeepPolishReport::default());
        }
    }

    // Stage 4: Quality-Diversity archive promotion + independent-seed confirmation.
    let sorted_raced = raced.ranked(scenario.objective);
    let diverse_quota = (top_k / 3).clamp(1, 6);
    let (mut promoted_sims, archive_promoted_hashes) =
        archive.promote_for_confirmation(&sorted_raced, top_k, diverse_quota, &group_lookup);

    for h in &archive_promoted_hashes {
        lanes.record(*h, METHOD_QD_ARCHIVE);
    }

    // Deep polish: every polished crew joins the confirmation set (deduped by hash) so it is
    // reported at the same depth and on the same independent seed as every other finalist.
    if !polished_sims.is_empty() {
        let mut have: HashSet<u64> = promoted_sims
            .iter()
            .map(|s| crew_candidate_stable_hash(&s.candidate))
            .collect();
        for sim in polished_sims {
            if have.insert(crew_candidate_stable_hash(&sim.candidate)) {
                promoted_sims.push(sim);
            }
        }
        let mut promoted = RacedCrews::default();
        let hashes = promoted_sims
            .iter()
            .map(|s| crew_candidate_stable_hash(&s.candidate))
            .collect();
        promoted.extend(promoted_sims, hashes);
        promoted_sims = promoted
            .ranked(scenario.objective)
            .into_iter()
            .cloned()
            .collect();
    }

    let confirm_crews: Vec<CrewCandidate> =
        promoted_sims.iter().map(|s| s.candidate.clone()).collect();
    let n_confirm = confirm_crews.len();
    let base_confirm_sims = scenario.simulation_count.max(1);

    // Respect optional tiered_confirm_budget_cap_mult; otherwise run exact `base_confirm_sims`
    // per finalist so equal-trials budgeting is exact and variance is balanced across finalists.
    let per_crew_confirm_sims: Option<Vec<usize>> =
        scenario.tiered_confirm_budget_cap_mult.map(|cap_mult| {
            let ranked_promoted = scenario.objective.rank(promoted_sims.clone());
            let widths: Vec<f64> = ranked_promoted
                .iter()
                .map(|r| confirm_ranking_uncertainty_width(scenario.objective, r))
                .collect();
            let mut alloc = confirm_sims_from_uncertainty_widths(&widths, base_confirm_sims);
            apply_confirm_sims_budget_cap(&mut alloc, n_confirm, base_confirm_sims, Some(cap_mult));
            alloc
        });

    let confirm_seed = portfolio_confirmation_seed(scenario.seed);
    let num_batches = monte_carlo_batch_count_for_candidates(n_confirm.max(1)).max(1);
    let ranges = batch_ranges(n_confirm, num_batches);
    let mut confirmed_results: Vec<SimulationResult> = Vec::with_capacity(n_confirm);

    for (start, end) in ranges {
        if !eval_should_continue()
            || !on_progress(OptimizeProgressTick {
                crews_done: start as u32,
                total_crews: n_confirm as u32,
                phase: "portfolio_confirm",
                partial_top: None,
            })
        {
            return PortfolioOutcome {
                ranked: Vec::new(),
                candidate_funnel: OptimizeCandidateFunnel::with_counts(
                    generated_total,
                    warm_count,
                    n_initial,
                    total_screened,
                    None,
                    total_screened,
                    0,
                ),
                resolved_params: (total_screened, scout_cap, top_k),
                scout_budget: budget_stats,
                random_exploration_hashes,
                proposing_methods_by_hash: HashMap::new(),
                qd_cells_by_hash: HashMap::new(),
                deep_polish_report,
                local_optimum_certified_hashes,
            };
        }

        let part = match per_crew_confirm_sims.as_ref() {
            Some(alloc) => run_monte_carlo_with_shared_variable_iterations(
                shared.clone(),
                &confirm_crews[start..end],
                &alloc[start..end],
                confirm_seed,
                true,
                scenario.chain_grind.clone(),
            ),
            None => run_monte_carlo_with_shared(
                shared.clone(),
                &confirm_crews[start..end],
                base_confirm_sims,
                confirm_seed,
                true,
                scenario.chain_grind.clone(),
            ),
        };
        confirmed_results.extend(part);
    }

    // Refresh behavioral cell labels using the independent-seed confirmed metrics.
    for sim in &confirmed_results {
        let group = resolve_captain_group(&sim.candidate.captain, &group_lookup);
        let cell = BehaviorCell::from_result(sim, group.into());
        qd_cells_by_hash.insert(crew_candidate_stable_hash(&sim.candidate), cell.label());
    }

    let confirmed_hashes: HashSet<u64> = confirmed_results
        .iter()
        .map(|sim| crew_candidate_stable_hash(&sim.candidate))
        .collect();
    let proposing_methods_by_hash =
        lanes.labels_by_hash((!refinement_follows).then_some(&confirmed_hashes));
    let trial_per_crew: Vec<usize> = confirmed_results.iter().map(|r| r.trials_run).collect();
    budget_stats.confirm_trials_total = trial_per_crew.iter().map(|t| *t as u64).sum();
    budget_stats.confirm_sims_alloc_min = trial_per_crew.iter().min().copied().unwrap_or(0);
    budget_stats.confirm_sims_alloc_max = trial_per_crew.iter().max().copied().unwrap_or(0);

    let ranked = scenario.objective.rank(confirmed_results);
    let partial_top = ranked.iter().take(5).cloned().collect();
    let _ = on_progress(OptimizeProgressTick {
        crews_done: n_confirm as u32,
        total_crews: n_confirm as u32,
        phase: "portfolio_confirm",
        partial_top: Some(partial_top),
    });

    info!(
        strategy = "portfolio",
        seed = scenario.seed,
        confirm_seed,
        screened_crews = total_screened as u64,
        climbing_crews = climbed as u64,
        archive_cells = archive.len() as u64,
        confirmed_crews = ranked.len() as u64,
        scout_trials_executed = budget_stats.scout_trials_executed_total,
        confirm_trials_total = budget_stats.confirm_trials_total,
        "optimize_portfolio_completed"
    );

    let mut funnel = OptimizeCandidateFunnel::with_counts(
        generated_total,
        warm_count,
        n_initial,
        total_screened,
        None,
        total_screened,
        ranked.len(),
    );
    if !random_exploration_hashes.is_empty() {
        funnel.random_exploration_candidates = Some(random_exploration_hashes.len());
    }

    PortfolioOutcome {
        ranked,
        candidate_funnel: funnel,
        resolved_params: (total_screened, scout_cap, top_k),
        scout_budget: budget_stats,
        random_exploration_hashes,
        proposing_methods_by_hash,
        qd_cells_by_hash,
        deep_polish_report,
        local_optimum_certified_hashes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::EnemyType;
    use crate::data::heuristics::BelowDecksPoolMode;
    use crate::data::profile_index::DEMO_PROFILE_ID;
    use crate::optimizer::OptimizerStrategy;

    fn sample_scenario(
        max_candidates: usize,
        racing_budget: Option<u64>,
    ) -> OptimizationScenario<'static> {
        OptimizationScenario {
            ship: "uss_saladin",
            hostile: "1140710508",
            simulation_count: 60,
            seed: 7,
            max_candidates: Some(max_candidates),
            strategy: OptimizerStrategy::Portfolio,
            below_decks_pool_mode: BelowDecksPoolMode::Strict,
            profile_id: Some(DEMO_PROFILE_ID),
            tiered_scout_sims: Some(48),
            tiered_top_k: Some(6),
            below_decks_slots: 3,
            enemy_type: EnemyType::RedMovingSpace,
            portfolio_racing_trial_budget: racing_budget,
            ..OptimizationScenario::default()
        }
    }

    #[test]
    fn portfolio_is_deterministic_respects_budget_and_records_provenance() {
        let registry = DataRegistry::load().expect("registry loads");
        let scenario = sample_scenario(64, Some(2_400));

        let out1 =
            run_portfolio_with_registry_with_progress(&registry, &scenario, |_| true, || true);
        let out2 =
            run_portfolio_with_registry_with_progress(&registry, &scenario, |_| true, || true);

        assert!(!out1.ranked.is_empty());
        assert_eq!(out1.ranked.len(), out2.ranked.len());
        assert!(out1.ranked.len() <= 6);
        assert!(
            out1.scout_budget.scout_trials_executed_total <= 2_400,
            "racing trials {} exceeded cap 2400",
            out1.scout_budget.scout_trials_executed_total
        );
        assert_eq!(
            out1.scout_budget.scout_trials_executed_total,
            out2.scout_budget.scout_trials_executed_total
        );
        assert_eq!(
            out1.scout_budget.confirm_trials_total,
            out2.scout_budget.confirm_trials_total
        );

        for (a, b) in out1.ranked.iter().zip(out2.ranked.iter()) {
            assert_eq!(a.captain, b.captain);
            assert_eq!(a.bridge, b.bridge);
            assert_eq!(a.below_decks, b.below_decks);
            assert_eq!(a.win_rate.to_bits(), b.win_rate.to_bits());
            assert_eq!(a.trials_run, 60);

            let h = crew_candidate_stable_hash(&CrewCandidate {
                captain: a.captain.clone(),
                bridge: a.bridge.clone(),
                below_decks: a.below_decks.clone(),
            });
            let methods = out1.proposing_methods_by_hash.get(&h);
            assert!(
                methods.is_some_and(|m| !m.is_empty()),
                "every confirmed crew must carry proposing_methods provenance"
            );
            assert!(
                out1.qd_cells_by_hash.contains_key(&h),
                "every confirmed crew must carry a qd_cell label"
            );
        }
    }

    #[test]
    fn farming_search_discovers_loot_synergy_without_warm_starts() {
        use crate::optimizer::{ChainGrindParams, ChainSecondaryObjective, OptimizationObjective};
        let registry = DataRegistry::load().unwrap();
        for chain in [true, false] {
            let mut scenario = sample_scenario(128, None);
            scenario.ship = "uss_reliant";
            scenario.ship_tier = Some(8);
            scenario.ship_level = Some(40);
            scenario.hostile = "565037258";
            scenario.below_decks_slots = 5;
            if chain {
                // Make Data the only available +40% synergy partner.
                scenario.constraints = Some(CrewSearchConstraints {
                    exclude: vec!["Rachel Garrett".into(), "Ent-E Troi".into()],
                    ..Default::default()
                });
                scenario.chain_grind = Some(ChainGrindParams {
                    kills_target: 5,
                    secondary: ChainSecondaryObjective::MaxExpectedLoot,
                });
            } else {
                scenario.objective = OptimizationObjective::LootPerKill;
            }
            for strategy in [
                OptimizerStrategy::Portfolio,
                OptimizerStrategy::Tiered,
                OptimizerStrategy::Genetic,
            ] {
                scenario.strategy = strategy;
                let ranked = if strategy == OptimizerStrategy::Genetic {
                    // Verify discovery in the first population without a full evolutionary run.
                    use crate::optimizer::genetic::{run_genetic_optimizer_ranked, GeneticConfig};
                    let config = GeneticConfig {
                        population_size: 24,
                        generations: 1,
                        sims_per_eval: 4,
                        ship_tier: scenario.ship_tier,
                        ship_level: scenario.ship_level,
                        objective: scenario.objective,
                        chain_grind: scenario.chain_grind.clone(),
                        below_decks_slots: scenario.below_decks_slots,
                        roster_profile_id: Some(DEMO_PROFILE_ID.into()),
                        constraints: scenario.constraints.clone(),
                        ..Default::default()
                    };
                    run_genetic_optimizer_ranked(
                        scenario.ship,
                        scenario.hostile,
                        &config,
                        scenario.seed,
                        scenario.simulation_count,
                        Some(&registry),
                        |_, _, _| true,
                        || true,
                    )
                } else {
                    crate::optimizer::optimize_scenario_with_progress_with_registry(
                        &registry,
                        &scenario,
                        |_| true,
                        || true,
                    )
                    .ranked
                };
                let best = ranked.first().unwrap();
                assert_eq!(best.captain, "Ent-E Picard", "{strategy:?}, chain={chain}");
                assert!(
                    best.bridge.iter().any(|n| n == "Five Of Eleven"),
                    "{:?}",
                    best.bridge
                );
                assert!(best.below_decks.iter().any(|n| n == "The Doctor"));
                if chain {
                    assert!(best.bridge.iter().any(|n| n == "Ent-E Data"));
                }
                let sources = if chain {
                    &best
                        .chain
                        .as_ref()
                        .unwrap()
                        .loot
                        .as_ref()
                        .unwrap()
                        .loot_sources
                } else {
                    &best.loot_per_kill.as_ref().unwrap().loot_sources
                };
                assert!(
                    sources.iter().any(|s| s == "Ent-E Picard (+100% loot)"),
                    "{sources:?}"
                );
            }
        }
    }

    fn small_deep_params() -> crate::optimizer::deep_polish::DeepPolishParams {
        crate::optimizer::deep_polish::DeepPolishParams {
            max_seeds: 2,
            leader_seeds: 2,
            max_rounds: 2,
            race_brackets: vec![8, 24],
            verify_top_k: 2,
            verify_sims: 60,
            max_single_swaps_per_round: 40,
            bridge_pair_top_n: 4,
            captain_pair_top_n: 2,
            captain_partner_top_n: 2,
        }
    }

    #[test]
    fn objective_portfolio_applies_the_requested_metric_to_previews_and_deep_finalists() {
        let registry = DataRegistry::load().unwrap();
        for objective in [
            OptimizationObjective::RoundOne,
            OptimizationObjective::DamageDealt,
            OptimizationObjective::HullRemaining,
            OptimizationObjective::WinRate,
            OptimizationObjective::LootPerKill,
        ] {
            let mut scenario = sample_scenario(48, None);
            scenario.objective = objective;
            scenario.deep_polish = Some(small_deep_params());
            let check = |rows: &[RankedCrewResult]| {
                for r in rows {
                    assert_eq!(r.score.value, objective.ranked_estimate(r).value as f32);
                }
                assert!(rows
                    .windows(2)
                    .all(|w| w[0].score.value >= w[1].score.value));
            };
            let mut previews = 0;
            let out = run_portfolio_with_registry_with_progress(
                &registry,
                &scenario,
                |tick| {
                    if let Some(rows) = tick.partial_top {
                        check(&rows);
                        previews += 1;
                    }
                    true
                },
                || true,
            );
            assert!(previews > 0 && out.ranked.len() > 1);
            assert!(out.deep_polish_report.unwrap().neighbors_raced > 0);
            check(&out.ranked);
        }
    }

    #[test]
    fn deep_polish_is_deterministic_confirms_polished_crews_and_reports_stats() {
        let registry = DataRegistry::load().expect("registry loads");
        let standard_scenario = sample_scenario(48, None);
        let standard = run_portfolio_with_registry_with_progress(
            &registry,
            &standard_scenario,
            |_| true,
            || true,
        );
        assert!(standard.deep_polish_report.is_none());
        assert!(standard.local_optimum_certified_hashes.is_empty());

        let mut scenario = sample_scenario(48, None);
        scenario.deep_polish = Some(small_deep_params());
        let mut phases: HashSet<&'static str> = HashSet::new();
        let out1 = run_portfolio_with_registry_with_progress(
            &registry,
            &scenario,
            |tick| {
                phases.insert(tick.phase);
                true
            },
            || true,
        );
        let out2 =
            run_portfolio_with_registry_with_progress(&registry, &scenario, |_| true, || true);

        let report = out1.deep_polish_report.clone().expect("deep stats present");
        assert_eq!(Some(report.clone()), out2.deep_polish_report);
        assert!(report.seeds_polished >= 1 && report.seeds_polished <= 2);
        assert!(report.rounds_run >= 1);
        assert!(report.neighbors_raced > 0);
        assert!(report.trials_executed > 0);
        assert!(
            report.local_optima_certified as usize <= out1.local_optimum_certified_hashes.len()
        );
        assert!(phases.contains("portfolio_deep_polish"));

        assert_eq!(out1.ranked.len(), out2.ranked.len());
        assert_eq!(
            out1.local_optimum_certified_hashes,
            out2.local_optimum_certified_hashes
        );
        let ranked_hashes: HashSet<u64> = out1
            .ranked
            .iter()
            .map(|r| {
                crew_candidate_stable_hash(&CrewCandidate {
                    captain: r.captain.clone(),
                    bridge: r.bridge.clone(),
                    below_decks: r.below_decks.clone(),
                })
            })
            .collect();
        for (a, b) in out1.ranked.iter().zip(out2.ranked.iter()) {
            assert_eq!(a.captain, b.captain);
            assert_eq!(a.bridge, b.bridge);
            assert_eq!(a.below_decks, b.below_decks);
            assert_eq!(a.win_rate.to_bits(), b.win_rate.to_bits());
            // Polished crews are reported at the same confirmation depth as every other finalist.
            assert_eq!(a.trials_run, 60);
        }
        // Every certified (polished) crew is part of the confirmed output.
        for h in &out1.local_optimum_certified_hashes {
            assert!(
                ranked_hashes.contains(h),
                "certified crew must be confirmed"
            );
        }
        // Deep search never confirms fewer crews than the standard run.
        assert!(out1.ranked.len() >= standard.ranked.len());
        // Any crew labelled deep_polish was confirmed and carries the label.
        for (h, methods) in &out1.proposing_methods_by_hash {
            if methods.iter().any(|m| m == METHOD_DEEP_POLISH) {
                assert!(ranked_hashes.contains(h));
            }
        }
    }

    #[test]
    fn portfolio_respects_constraints() {
        let registry = DataRegistry::load().expect("registry loads");
        let mut scenario = sample_scenario(40, Some(1_600));
        scenario.constraints = Some(CrewSearchConstraints {
            captain_must_be: vec!["Kirk".to_string()],
            exclude: vec!["Spock".to_string()],
            ..CrewSearchConstraints::default()
        });

        let out =
            run_portfolio_with_registry_with_progress(&registry, &scenario, |_| true, || true);
        assert!(!out.ranked.is_empty());
        for row in &out.ranked {
            assert_eq!(normalize_officer_name(&row.captain), "kirk");
            assert!(row
                .bridge
                .iter()
                .chain(row.below_decks.iter())
                .all(|o| normalize_officer_name(o) != "spock"));
        }
    }

    #[test]
    fn portfolio_workload_defaults_scale_for_small_interactive_runs() {
        assert_eq!(default_portfolio_scout_cap(12, 1_000), 64);
        assert_eq!(default_portfolio_scout_cap(12, 80), 40);
        assert_eq!(default_portfolio_scout_cap(100, 5_000), 96);
        assert_eq!(default_portfolio_scout_cap(256, 5_000), 144);
        assert_eq!(default_portfolio_top_k(12), 12);
        assert_eq!(default_portfolio_top_k(256), 20);

        let registry = DataRegistry::load().expect("registry loads");
        let mut scenario = sample_scenario(12, None);
        scenario.tiered_scout_sims = None;
        scenario.tiered_top_k = None;
        scenario.simulation_count = 100;

        let out =
            run_portfolio_with_registry_with_progress(&registry, &scenario, |_| true, || true);
        assert!(
            out.ranked.len() >= 2 && out.ranked.len() <= 12,
            "small interactive portfolio run must return 2..=12 rows, got {}",
            out.ranked.len()
        );
        assert!(
            out.resolved_params.0 <= 24,
            "small max_candidates=12 should bound total screened crews (got {})",
            out.resolved_params.0
        );
        assert!(
            out.resolved_params.1 <= 50,
            "default scout_cap should stay <= confirm_sims/2 (got {})",
            out.resolved_params.1
        );
    }

    #[test]
    fn a_round_of_swaps_covers_every_elite_seat_and_synergy_partner() {
        let make_elite = |cap: &str, tag: &str| CrewCandidate {
            captain: cap.to_string(),
            bridge: vec![format!("B1_{tag}"), format!("B2_{tag}")],
            below_decks: (0..7).map(|i| format!("BD{i}_{tag}")).collect(),
        };
        let elites = [
            make_elite("CapOne", "e0"),
            make_elite("CapTwo", "e1"),
            make_elite("CapThree", "e2"),
        ];
        let mut synergy_partners = HashMap::new();
        synergy_partners.insert("capone".to_string(), vec!["SynPartnerOnly".to_string()]);
        let ranked_seats = RankedOfficerSeats {
            captains: vec!["CapAlt".to_string()],
            bridge: vec!["BridgeTop".to_string()],
            below_decks: vec!["BDTop".to_string()],
            captain_synergy_partners: synergy_partners,
        };
        let swaps = SwapPool::new(&ranked_seats, None);
        let elites: Vec<&CrewCandidate> = elites.iter().collect();
        let mut seen = HashSet::new();
        let mut neighbors = Vec::new();
        assert!(swaps.fill_round(&elites, &mut seen, &mut neighbors, 24));
        assert_eq!(neighbors.len(), 24);

        // Every seed elite receives neighbors despite tight max_neighbors=24.
        assert!(neighbors.iter().any(|c| c.captain == "CapOne"));
        assert!(neighbors.iter().any(|c| c.captain == "CapTwo"));
        assert!(neighbors.iter().any(|c| c.captain == "CapThree"));

        // Synergy partner absent from ranked_seats.bridge is still tried on CapOne's bridge.
        assert!(
            neighbors
                .iter()
                .any(|c| c.captain == "CapOne" && c.bridge.iter().any(|b| b == "SynPartnerOnly")),
            "expected SynPartnerOnly bridge swap on CapOne"
        );

        // Later below-decks slots (index >= 4) receive BDTop before budget runs out.
        assert!(
            neighbors
                .iter()
                .any(|c| c.captain == "CapOne" && c.below_decks[4..].iter().any(|b| b == "BDTop")),
            "expected BDTop replacement on below_decks[4..7]"
        );
    }

    #[test]
    fn swaps_reach_every_officer_in_every_seat_and_then_run_out() {
        let crew = CrewCandidate {
            captain: "Cap".into(),
            bridge: vec!["B1".into(), "B2".into()],
            below_decks: vec!["D1".into(), "D2".into(), "D3".into()],
        };
        let officers = |prefix: &str, n: usize| (1..=n).map(|i| format!("{prefix}{i}")).collect();
        let ranked_seats = RankedOfficerSeats {
            captains: officers("C", 40),
            // B1 and B2 are aboard already, so they cannot take another seat.
            bridge: officers("B", 52),
            below_decks: officers("D", 33),
            captain_synergy_partners: HashMap::new(),
        };
        let swaps = SwapPool::new(&ranked_seats, None);
        let mut seen = HashSet::from([crew_candidate_stable_hash(&crew)]);
        let mut round = Vec::new();
        assert!(!swaps.fill_round(&[&crew], &mut seen, &mut round, 10_000));
        assert_eq!(round.len(), 40 + 2 * 50 + 3 * 30);
        assert_eq!(seen.len(), round.len() + 1, "a swap was offered twice");

        let before = round.len();
        assert!(!swaps.fill_round(&[&crew], &mut seen, &mut round, 10_000));
        assert_eq!(round.len(), before);

        let only_c7 = CrewSearchConstraints {
            captain_must_be: vec!["C7".into()],
            ..CrewSearchConstraints::default()
        };
        let mut round = Vec::new();
        SwapPool::new(&ranked_seats, Some(&only_c7)).fill_round(
            &[&crew],
            &mut HashSet::new(),
            &mut round,
            10_000,
        );
        assert_eq!(round.len(), 1);
        assert_eq!(round[0].captain, "C7");
    }

    #[test]
    fn a_search_climbs_within_its_crew_limit_and_reports_steady_progress() {
        let registry = DataRegistry::load().expect("registry loads");
        let mut remembered: Vec<CrewCandidate> = Vec::new();
        for (max_crews, warm_crews) in [(1, 0), (2, 0), (31, 0), (150, 0), (150, 5), (256, 0)] {
            let plan = CrewPlan::new(max_crews);
            assert_eq!(plan.explore + plan.climb, max_crews);
            let mut scenario = sample_scenario(max_crews, None);
            scenario.warm_start = remembered.iter().take(warm_crews).cloned().collect();
            assert_eq!(scenario.warm_start.len(), warm_crews);
            let mut climbing: Vec<(u32, u32)> = Vec::new();
            let mut previews = 0;
            let out = run_portfolio_with_registry_with_progress(
                &registry,
                &scenario,
                |tick| {
                    if tick.phase == PHASE_PORTFOLIO_CLIMB {
                        climbing.push((tick.crews_done, tick.total_crews));
                        previews += usize::from(tick.partial_top.is_some());
                    }
                    true
                },
                || true,
            );
            assert_eq!(out.resolved_params.0, max_crews);
            let climbed = out
                .proposing_methods_by_hash
                .values()
                .any(|methods| methods.iter().any(|m| m == METHOD_PORTFOLIO_NEIGHBOR));
            assert_eq!(climbed, plan.climb > 0, "{max_crews} crews");
            assert!(
                climbing.windows(2).all(|w| w[0].0 <= w[1].0),
                "{climbing:?}"
            );
            let climb_crews = climbing.first().map_or(0, |t| t.1 as usize);
            assert!(climb_crews.abs_diff(plan.climb) <= warm_crews + 2);
            assert!(climbing.iter().all(|t| t.1 as usize == climb_crews));
            assert_eq!(
                climbing.last().map_or(0, |t| t.0 as usize),
                climb_crews,
                "every climbing crew is reported"
            );
            assert_eq!(previews, climb_crews.div_ceil(plan.climb_round));
            // The forecast behind run time estimates and trial budgets stays close to the real cost.
            let forecast = plan.expected_race_trials(48, 6) as f64;
            let executed = out.scout_budget.scout_trials_executed_total as f64;
            assert!(
                (0.6..=1.05).contains(&(executed / forecast)),
                "{max_crews} crews: {executed} trials, forecast {forecast}"
            );
            let finalists = out.ranked.into_iter().map(|row| CrewCandidate {
                captain: row.captain,
                bridge: row.bridge,
                below_decks: row.below_decks,
            });
            remembered = finalists.collect();
        }
    }

    #[test]
    fn a_racing_budget_is_never_exceeded() {
        let registry = DataRegistry::load().expect("registry loads");
        for budget in [1_000, 1_500, 2_000, 3_500, 6_000] {
            let out = run_portfolio_with_registry_with_progress(
                &registry,
                &sample_scenario(120, Some(budget)),
                |_| true,
                || true,
            );
            let executed = out.scout_budget.scout_trials_executed_total;
            assert!(executed <= budget, "{executed} trials, budget {budget}");
            assert!(executed * 2 > budget, "{executed} trials, budget {budget}");
        }
    }

    #[test]
    fn climbing_stops_when_no_swap_is_left() {
        let registry = DataRegistry::load().expect("registry loads");
        let mut scenario = sample_scenario(40, None);
        scenario.below_decks_slots = 1;
        let search = |scenario: &OptimizationScenario<'_>| {
            run_portfolio_with_registry_with_progress(&registry, scenario, |_| true, || true)
        };
        // With this captain and bridge fixed, only the below-decks seat is left to choose.
        let fixed = search(&scenario).ranked.remove(0);
        scenario.max_candidates = Some(4_000);
        scenario.constraints = Some(CrewSearchConstraints {
            captain_must_be: vec![fixed.captain.clone()],
            bridge_must_include: fixed.bridge.clone(),
            ..CrewSearchConstraints::default()
        });
        let out = search(&scenario);
        assert!(!out.ranked.is_empty());
        assert!(out.resolved_params.0 < 400, "{:?}", out.resolved_params);
        assert!(out.ranked.iter().all(|r| r.captain == fixed.captain));
    }
}
