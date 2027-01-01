//! Unified Multi-Lane Discovery Portfolio optimizer (`OptimizerStrategy::Portfolio`).
//!
//! Combines five complementary components under one deterministic, budget-bounded pipeline:
//! 1. **Multi-lane candidate generation** over the full scenario-eligible officer pools:
//!    - Optional user / heuristic `warm_start` crews (`warm_start`)
//!    - 6-beam slot-by-slot LCARS Diversity Beam Search (`beam_diversity`)
//!    - Stratified Random exploration across captain strata & below-decks families (`random_stratified`)
//! 2. **Multi-fidelity Hyperband / Successive-Halving CRN Racing** (`racing.rs`):
//!    - Screens wide candidate sets through incremental trial brackets (`16 -> 40 -> 80` or
//!      `16 -> 48 -> 144`) with zero wasted trials, CI-overlap retention, and captain-stratum protection.
//! 3. **Quality-Diversity (MAP-Elites) Archive** (`qd_archive.rs`):
//!    - Maintains the best crew per `(captain_group, speed_bucket, survival_bucket)` cell.
//! 4. **Paired-CRN 1-Slot Elite Neighborhood Expansion** (`portfolio_neighbor`):
//!    - Generates high-leverage legal 1-slot substitutions around the top diverse Stage-2 racing
//!      elites (using scenario-ranked LCARS seats plus strided full-pool backups) and races them on
//!      the exact same CRN seed panel before promotion.
//! 5. **Diverse Archive Promotion + Independent-Seed Confirmation**:
//!    - Promotes global leaders plus diverse QD archive elites (`qd_archive`), then confirms every
//!      finalist on a decorrelated confirmation seed so racing selection noise never leaks into
//!      reported win rates or rankings.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use tracing::info;

use super::OptimizationObjective;
use crate::data::data_registry::DataRegistry;
use crate::optimizer::beam::{
    propose_diversity_beam_crews_from_pools_with_seats, BeamSearchParams, RankedOfficerSeats,
    METHOD_BEAM_DIVERSITY,
};
use crate::optimizer::constraints::{
    filter_candidates, normalize_officer_name, CrewSearchConstraints,
};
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
use crate::optimizer::racing::{run_hyperband_racing_with_shared, RacingConfig};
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

/// Default initial candidate pool size when `max_candidates` is omitted for Portfolio.
pub const DEFAULT_PORTFOLIO_CANDIDATES: usize = 512;
/// Default deepest racing bracket cap when `tiered_scout_sims` is omitted for Portfolio.
pub const DEFAULT_PORTFOLIO_SCOUT_CAP: usize = 144;
/// Maximum behavioral cells retained in the MAP-Elites archive.
const DEFAULT_ARCHIVE_MAX_CELLS: usize = 128;

/// Workload-scaled deepest racing bracket cap when `tiered_scout_sims` is omitted.
/// Always stays below `confirm_sims` (at most half when `confirm_sims > 16`) so small smoke runs
/// never spend more trials racing than confirming.
pub fn default_portfolio_scout_cap(n_initial: usize, confirm_sims: usize) -> usize {
    let base = if n_initial <= 32 {
        64
    } else if n_initial <= 128 {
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
/// Honors small candidate caps (`n_initial < 20`) instead of confirming beyond the requested scope.
pub fn default_portfolio_top_k(n_initial: usize) -> usize {
    tiered_top_k_for_workload(n_initial).min(n_initial.max(1))
}

/// Default Stage-3 1-slot elite neighborhood budget when no explicit racing trial cap is active.
/// Scales proportionally with `target_total` so tiny smoke runs stay fast while default UI (`256`)
/// and full (`512`) searches get deep local refinement around their top diverse elites.
pub fn default_portfolio_neighbor_budget(target_total: usize) -> usize {
    ((target_total.saturating_mul(3)) / 8).clamp(6, 180)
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

    /// Results in the exact order of [`OptimizationObjective::rank`], one per crew.
    fn ranked(&self, objective: OptimizationObjective) -> Vec<&SimulationResult> {
        rank_order(objective, &self.results, &self.hashes)
            .into_iter()
            .map(|idx| &self.results[idx])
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

/// Build an ordered list of replacement officer names for a seat: top `lead_n` scenario-ranked
/// officers plus up to `tail_stride_n` deterministically strided officers from the remaining pool
/// so officers with unmodeled or exotic mechanics remain reachable in 1-slot local neighborhoods.
fn neighbor_replacement_pool(
    ranked_seat: &[String],
    lead_n: usize,
    tail_stride_n: usize,
) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::with_capacity(lead_n + tail_stride_n);
    for name in ranked_seat.iter().take(lead_n) {
        out.push(name.as_str());
    }
    if ranked_seat.len() > lead_n && tail_stride_n > 0 {
        let rest = &ranked_seat[lead_n..];
        let step = (rest.len() / tail_stride_n).max(1);
        for name in rest.iter().step_by(step).take(tail_stride_n) {
            out.push(name.as_str());
        }
    }
    out
}

/// Generate high-leverage legal 1-slot neighbors (captain, bridge, below-decks swaps) around the
/// top diverse Stage-2 racing elites, excluding any crew already in `already_seen`.
fn generate_elite_neighbors(
    seed_elites: &[CrewCandidate],
    ranked_seats: &RankedOfficerSeats,
    constraints: Option<&CrewSearchConstraints>,
    already_seen: &mut HashSet<u64>,
    max_neighbors: usize,
) -> Vec<CrewCandidate> {
    if seed_elites.is_empty() || max_neighbors == 0 {
        return Vec::new();
    }

    let cap_repl = neighbor_replacement_pool(&ranked_seats.captains, 14, 4);
    let br_repl = neighbor_replacement_pool(&ranked_seats.bridge, 18, 4);
    let bd_repl = neighbor_replacement_pool(&ranked_seats.below_decks, 16, 4);

    let active_constraints = constraints.filter(|c| !c.is_empty());
    let apply_constraints = |raw: Vec<CrewCandidate>| -> VecDeque<CrewCandidate> {
        let filtered = match active_constraints {
            Some(c) => filter_candidates(raw, c),
            None => raw,
        };
        filtered.into()
    };

    let mut local_seen: HashSet<u64> = HashSet::new();
    let mut queues: Vec<(
        VecDeque<CrewCandidate>,
        VecDeque<CrewCandidate>,
        VecDeque<CrewCandidate>,
    )> = Vec::with_capacity(seed_elites.len());

    for elite in seed_elites {
        let occupied: HashSet<String> = std::iter::once(&elite.captain)
            .chain(elite.bridge.iter())
            .chain(elite.below_decks.iter())
            .map(|n| normalize_officer_name(n))
            .filter(|n| !n.is_empty())
            .collect();

        // Put this captain's native synergy partners ahead of generic bridge replacements (deduped).
        let cap_norm = normalize_officer_name(&elite.captain);
        let mut elite_br_repl: Vec<&str> = Vec::with_capacity(6 + br_repl.len());
        let mut seen_br_norms: HashSet<String> = HashSet::new();
        if let Some(partners) = ranked_seats.captain_synergy_partners.get(&cap_norm) {
            for name in partners.iter().take(6) {
                let norm = normalize_officer_name(name);
                if !norm.is_empty() && seen_br_norms.insert(norm) {
                    elite_br_repl.push(name.as_str());
                }
            }
        }
        for &name in &br_repl {
            let norm = normalize_officer_name(name);
            if !norm.is_empty() && seen_br_norms.insert(norm) {
                elite_br_repl.push(name);
            }
        }

        // 1. Bridge 1-slot swaps: replacement rank outer, slot index inner so every slot gets top picks.
        let bridge_slots = elite.bridge.len().min(BRIDGE_SLOTS);
        let mut bridge_raw = Vec::new();
        for &cand_name in &elite_br_repl {
            let norm = normalize_officer_name(cand_name);
            if norm.is_empty() || occupied.contains(&norm) {
                continue;
            }
            for slot_idx in 0..bridge_slots {
                let mut next = elite.clone();
                next.bridge[slot_idx] = cand_name.to_string();
                let h = crew_candidate_stable_hash(&next);
                if !already_seen.contains(&h) && local_seen.insert(h) {
                    bridge_raw.push(next);
                }
            }
        }

        // 2. Below-decks 1-slot swaps: replacement rank outer, slot index inner so later BD slots
        //    (e.g., slots 4..7 on high-tier ships) receive top replacements before budget runs out.
        let mut bd_raw = Vec::new();
        for &cand_name in &bd_repl {
            let norm = normalize_officer_name(cand_name);
            if norm.is_empty() || occupied.contains(&norm) {
                continue;
            }
            for slot_idx in 0..elite.below_decks.len() {
                let mut next = elite.clone();
                next.below_decks[slot_idx] = cand_name.to_string();
                let h = crew_candidate_stable_hash(&next);
                if !already_seen.contains(&h) && local_seen.insert(h) {
                    bd_raw.push(next);
                }
            }
        }

        // 3. Captain 1-slot swaps (keeping proven bridge + below-decks core intact).
        let mut cap_raw = Vec::new();
        for &cand_name in &cap_repl {
            let norm = normalize_officer_name(cand_name);
            if norm.is_empty() || occupied.contains(&norm) {
                continue;
            }
            let mut next = elite.clone();
            next.captain = cand_name.to_string();
            let h = crew_candidate_stable_hash(&next);
            if !already_seen.contains(&h) && local_seen.insert(h) {
                cap_raw.push(next);
            }
        }

        queues.push((
            apply_constraints(bridge_raw),
            apply_constraints(bd_raw),
            apply_constraints(cap_raw),
        ));
    }

    // Round-robin interleave across seed elites (2 bridge, 2 below-decks, 1 captain per round)
    // so every elite and every seat family receives neighborhood coverage under truncation.
    let mut accepted = Vec::with_capacity(max_neighbors);
    'outer: loop {
        let mut progressed = false;
        for (bridge_q, bd_q, cap_q) in &mut queues {
            for (q, quota) in [(bridge_q, 2usize), (bd_q, 2usize), (cap_q, 1usize)] {
                let mut taken = 0usize;
                while taken < quota {
                    let Some(crew) = q.pop_front() else {
                        break;
                    };
                    let h = crew_candidate_stable_hash(&crew);
                    if already_seen.insert(h) {
                        accepted.push(crew);
                        taken += 1;
                        progressed = true;
                        if accepted.len() >= max_neighbors {
                            break 'outer;
                        }
                    }
                }
            }
        }
        if !progressed {
            break;
        }
    }
    accepted
}

/// Select up to `max_elites` diverse racing elites (top `leader_count` global + distinct
/// captain-group leaders) as seeds for neighborhood expansion. Stage 3 uses 2 leaders.
fn select_neighborhood_seed_elites(
    sorted_raced: &[&SimulationResult],
    group_lookup: &HashMap<String, String>,
    max_elites: usize,
    leader_count: usize,
) -> Vec<CrewCandidate> {
    if sorted_raced.is_empty() || max_elites == 0 {
        return Vec::new();
    }
    let mut seeds: Vec<CrewCandidate> = Vec::with_capacity(max_elites);
    let mut seen_hashes: HashSet<u64> = HashSet::new();
    let mut seen_groups: HashSet<String> = HashSet::new();

    // Always seed from the top overall Stage-2 leaders.
    for row in sorted_raced.iter().take(leader_count.min(max_elites)) {
        let h = crew_candidate_stable_hash(&row.candidate);
        if seen_hashes.insert(h) {
            seen_groups.insert(resolve_captain_group(&row.candidate.captain, group_lookup));
            seeds.push(row.candidate.clone());
        }
    }

    // Add leaders from distinct captain groups so neighborhood refinement explores multiple archetypes.
    for row in sorted_raced.iter().skip(leader_count) {
        if seeds.len() >= max_elites {
            break;
        }
        let g = resolve_captain_group(&row.candidate.captain, group_lookup);
        if !seen_groups.contains(&g) {
            let h = crew_candidate_stable_hash(&row.candidate);
            if seen_hashes.insert(h) {
                seen_groups.insert(g);
                seeds.push(row.candidate.clone());
            }
        }
    }

    // Fill any remaining slots with next highest-ranked crews.
    for row in sorted_raced {
        if seeds.len() >= max_elites {
            break;
        }
        let h = crew_candidate_stable_hash(&row.candidate);
        if seen_hashes.insert(h) {
            seeds.push(row.candidate.clone());
        }
    }

    seeds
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

    let target_total = scenario
        .max_candidates
        .unwrap_or(DEFAULT_PORTFOLIO_CANDIDATES)
        .max(1);
    let beam_target = ((target_total as f64) * 0.55).round().max(1.0) as usize;
    let random_target = target_total.saturating_sub(beam_target).max(1);

    let mut lanes = LaneRecord::default();
    let mut seen_hashes: HashSet<u64> = HashSet::with_capacity(target_total * 2);
    let mut initial_candidates: Vec<CrewCandidate> = Vec::with_capacity(target_total + 32);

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
    let effective_random_target = target_total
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
        .unwrap_or_else(|| default_portfolio_scout_cap(n_initial, scenario.simulation_count))
        .max(1);
    let top_k = scenario
        .tiered_top_k
        .unwrap_or_else(|| default_portfolio_top_k(n_initial))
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

    // Split optional racing trial budget: ~78% for initial multi-lane racing, ~22% reserved for
    // Stage-3 1-slot elite neighborhood expansion (with any Stage-2 surplus carried forward).
    let stage2_budget = total_racing_budget.map(|b| {
        if b >= 4_000 {
            (b.saturating_mul(78)) / 100
        } else {
            b
        }
    });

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
    let mut stage2_cfg = RacingConfig::for_workload(n_initial, scout_cap, top_k, stage2_budget);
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
    if let Some(b0) = stage2.brackets.first() {
        budget_stats.coarse_pass_trials += b0.trials_executed;
    }
    for b in stage2.brackets.iter().skip(1) {
        budget_stats.refine_pass_trials += b.trials_executed;
    }
    budget_stats.scout_trials_executed_total += stage2.executed_trials;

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
    let mut archive_raced = |archive: &mut QualityDiversityArchive,
                             cells: &mut HashMap<u64, String>,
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
        &raced.results,
        &raced.hashes,
    );

    // Stage 3: Paired-CRN 1-slot elite neighborhood expansion around top diverse Stage-2 elites.
    let remaining_racing_budget = total_racing_budget
        .map(|total| total.saturating_sub(budget_stats.scout_trials_executed_total));
    let can_expand_neighbors =
        eval_should_continue() && remaining_racing_budget.is_none_or(|rem| rem >= 640);

    let mut neighbor_count = 0usize;
    if can_expand_neighbors {
        let sorted_stage2 = raced.ranked(scenario.objective);
        let max_elites = if target_total <= 24 { 2 } else { 4 };
        let seed_elites =
            select_neighborhood_seed_elites(&sorted_stage2, &group_lookup, max_elites, 2);
        let max_neighbors = match remaining_racing_budget {
            Some(rem) => ((rem / 28).clamp(24, 240)) as usize,
            None => default_portfolio_neighbor_budget(target_total),
        };
        let neighbors = generate_elite_neighbors(
            &seed_elites,
            &ranked_seats,
            scenario.constraints.as_ref(),
            &mut seen_hashes,
            max_neighbors,
        );
        let neighbors = crew_rules.apply(neighbors);
        neighbor_count = neighbors.len();

        if !neighbors.is_empty() {
            for crew in &neighbors {
                let h = crew_candidate_stable_hash(crew);
                lanes.record(h, METHOD_PORTFOLIO_NEIGHBOR);
            }
            let mut stage3_cfg = RacingConfig::for_workload(
                neighbors.len(),
                scout_cap,
                top_k.min(8),
                remaining_racing_budget,
            );
            // Neighbors are already focused around proven elites; concentrate depth quickly.
            stage3_cfg.objective = scenario.objective;
            stage3_cfg.protect_captain_strata = false;
            stage3_cfg.max_protected_strata = 0;

            let stage3 = run_hyperband_racing_with_shared(
                &shared,
                neighbors,
                scenario.seed, // Same CRN seed panel as Stage 2 for paired comparisons!
                scenario.chain_grind.as_ref(),
                &stage3_cfg,
                &group_lookup,
                None,
                |tick| eval_should_continue() && on_progress(tick),
            );
            if let Some(b0) = stage3.brackets.first() {
                budget_stats.coarse_pass_trials += b0.trials_executed;
            }
            for b in stage3.brackets.iter().skip(1) {
                budget_stats.refine_pass_trials += b.trials_executed;
            }
            budget_stats.scout_trials_executed_total += stage3.executed_trials;

            if !stage3.cancelled {
                archive_raced(
                    &mut archive,
                    &mut qd_cells_by_hash,
                    &stage3.all_results,
                    &stage3.result_hashes,
                );
                raced.extend(stage3.all_results, stage3.result_hashes);
            }
        }
    }

    budget_stats.scout_trials_final = raced.results.iter().map(|r| r.trials_run as u64).sum();
    let total_screened = n_initial + neighbor_count;

    // Stage 3b (opt-in): deep polish of the top raced crews and each captain group's best crew.
    let mut deep_polish_report: Option<DeepPolishReport> = None;
    let mut local_optimum_certified_hashes: HashSet<u64> = HashSet::new();
    let mut polished_sims: Vec<SimulationResult> = Vec::new();
    if let Some(deep_params) = scenario.deep_polish.as_ref() {
        if eval_should_continue() {
            let sorted_for_deep = raced.ranked(scenario.objective);
            let seed_crews = select_neighborhood_seed_elites(
                &sorted_for_deep,
                &group_lookup,
                deep_params.max_seeds,
                deep_params.leader_seeds,
            );
            let by_hash: HashMap<u64, &SimulationResult> = sorted_for_deep
                .iter()
                .map(|r| (crew_candidate_stable_hash(&r.candidate), *r))
                .collect();
            let seed_sims: Vec<SimulationResult> = seed_crews
                .iter()
                .filter_map(|c| {
                    by_hash
                        .get(&crew_candidate_stable_hash(c))
                        .map(|r| (*r).clone())
                })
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
        neighbor_crews = neighbor_count as u64,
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
        assert_eq!(default_portfolio_neighbor_budget(12), 6);
        assert_eq!(default_portfolio_neighbor_budget(256), 96);
        assert_eq!(default_portfolio_neighbor_budget(512), 180);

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
    fn generate_elite_neighbors_interleaves_elites_bd_slots_and_synergy_partners() {
        let make_elite = |cap: &str, tag: &str| CrewCandidate {
            captain: cap.to_string(),
            bridge: vec![format!("B1_{tag}"), format!("B2_{tag}")],
            below_decks: (0..7).map(|i| format!("BD{i}_{tag}")).collect(),
        };
        let elites = vec![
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
        let mut seen = HashSet::new();
        let neighbors = generate_elite_neighbors(&elites, &ranked_seats, None, &mut seen, 24);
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
}
