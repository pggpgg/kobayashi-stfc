//! Opt-in "deep search" for the portfolio strategy: hill-climb the best crews until no tested
//! swap helps.
//!
//! Each seed crew (the top raced leaders plus the best crew of every distinct captain group) is
//! polished as an *incumbent*:
//!
//! 1. Build a neighborhood: every legal single-slot swap (capped round-robin across seat types so
//!    every seat type is represented), bridge-pair replacements, and captain+synergy-partner moves.
//! 2. Race `[incumbent] + neighbors` with Hyperband racing on one derived seed. The incumbent is
//!    pinned, so it is compared against every challenger at equal depth on identical trials.
//! 3. Take the challengers that strictly beat the incumbent at the deepest race depth.
//! 4. Verify the best few on a *fresh* seed panel at `verify_sims`. A challenger is accepted only
//!    when it also beats the incumbent on that second panel (selection on panel A, verification
//!    on panel B), which stops the climb from drifting on noise.
//! 5. Repeat from the accepted crew. A round that finds no challenger, or whose challengers fail
//!    verification, certifies the incumbent as a local optimum with respect to the tested moves.
//!
//! Scores reported to the user never come from this module: the portfolio re-confirms every
//! polished crew on its independent confirmation seed together with the other finalists.
//!
//! Everything here is deterministic for the same inputs and seed and independent of the Rayon
//! thread count.

use std::collections::{HashMap, HashSet};

use crate::data::data_registry::DataRegistry;
use crate::optimizer::beam::RankedOfficerSeats;
use crate::optimizer::chain::chain_ranking_scalar;
use crate::optimizer::constraints::{
    filter_candidates, normalize_officer_name, CrewSearchConstraints,
};
use crate::optimizer::crew_generator::{CrewCandidate, BRIDGE_SLOTS};
use crate::optimizer::monte_carlo::scenario::SharedScenarioData;
use crate::optimizer::monte_carlo::{
    crew_candidate_stable_hash, run_monte_carlo_with_shared, SimulationResult,
};
use crate::optimizer::racing::{run_hyperband_racing_with_shared, RacingConfig};
use crate::optimizer::ranking::single_fight_ranking_score;
use crate::optimizer::{apply_crew_constraints, OptimizationScenario, OptimizeProgressTick};

/// Proposing-method label recorded for polished crews that differ from their seed crew.
pub const METHOD_DEEP_POLISH: &str = "deep_polish";
/// Progress phase label for deep-polish ticks.
pub const PHASE_DEEP_POLISH: &str = "portfolio_deep_polish";

/// Tuning for the deep-polish pass (see the module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepPolishParams {
    /// Maximum seed crews polished.
    pub max_seeds: usize,
    /// Seeds taken from the top raced crews regardless of captain group.
    pub leader_seeds: usize,
    /// Maximum accepted moves per seed.
    pub max_rounds: usize,
    /// Cumulative trial brackets for each race.
    pub race_brackets: Vec<usize>,
    /// Challengers verified on the fresh panel per round.
    pub verify_top_k: usize,
    /// Trials per crew on the fresh verification panel.
    pub verify_sims: usize,
    /// Cap on single-slot swaps raced per round (round-robin across seat types).
    pub max_single_swaps_per_round: usize,
    /// Size of the partner list bridge pairs are drawn from.
    pub bridge_pair_top_n: usize,
    /// Number of alternative ranked captains tried with their synergy partners.
    pub captain_pair_top_n: usize,
    /// Synergy partners tried per alternative captain.
    pub captain_partner_top_n: usize,
}

impl DeepPolishParams {
    /// The "deep" preset. Up to 15 accepted moves per seed lets nearly every seed reach a
    /// certified local optimum. Measured on the method bench (demo roster, three loop fights):
    /// it adds roughly 2-3 million trials, about 5-10x a 10,000-candidate standard run; the
    /// added work is roughly fixed, so smaller searches slow down by a larger factor.
    pub fn deep() -> Self {
        Self {
            max_seeds: 12,
            leader_seeds: 4,
            max_rounds: 15,
            race_brackets: vec![24, 72, 216],
            verify_top_k: 3,
            verify_sims: 1000,
            max_single_swaps_per_round: 600,
            bridge_pair_top_n: 12,
            captain_pair_top_n: 8,
            captain_partner_top_n: 3,
        }
    }
}

/// Accounting for a deep-polish pass (also the API's `deep_search` object).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct DeepPolishReport {
    /// Seed crews polished.
    pub seeds_polished: u32,
    /// Race rounds run across all seeds.
    pub rounds_run: u32,
    /// Neighbor crews raced against an incumbent.
    pub neighbors_raced: u32,
    /// Moves accepted after fresh-panel verification.
    pub improvements_accepted: u32,
    /// Crews certified as local optima (no tested swap helped).
    pub local_optima_certified: u32,
    /// Monte Carlo trials executed by races and verification.
    pub trials_executed: u64,
}

/// One officer replaced between a seed crew and its polished crew.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepPolishSlotChange {
    /// `captain`, `bridge` or `below_decks`.
    pub slot: &'static str,
    pub from: String,
    pub to: String,
}

/// How a polished crew differs from the seed it was climbed from.
#[derive(Debug, Clone)]
pub struct DeepPolishProvenance {
    pub source_crew: CrewCandidate,
    pub changed_slots: Vec<DeepPolishSlotChange>,
    /// Verified score of the seed on the first verification panel it faced.
    pub baseline_score: f64,
    /// Verified score of the final crew on the last verification panel.
    pub polished_score: f64,
}

/// Result of [`run_deep_polish`].
#[derive(Debug, Clone, Default)]
pub struct DeepPolishOutcome {
    /// Final incumbent per seed (deduplicated by crew hash), with its latest evaluation. Seeds that
    /// never moved keep their original raced evaluation and candidate.
    pub polished: Vec<SimulationResult>,
    /// Provenance keyed by final crew hash, only for crews that differ from their seed.
    pub provenance: HashMap<u64, DeepPolishProvenance>,
    /// Final crews for which no tested swap helped.
    pub certified_hashes: HashSet<u64>,
    pub report: DeepPolishReport,
    pub cancelled: bool,
}

/// Everything the polish needs from the surrounding portfolio run.
pub(crate) struct DeepPolishInputs<'a> {
    pub registry: &'a DataRegistry,
    pub scenario: &'a OptimizationScenario<'a>,
    pub shared: &'a SharedScenarioData,
    pub ranked_seats: &'a RankedOfficerSeats,
    pub group_lookup: &'a HashMap<String, String>,
}

/// Sort bridge and below-decks seats so a crew's identity does not depend on seat order.
fn canonical(crew: &CrewCandidate) -> CrewCandidate {
    let mut c = crew.clone();
    c.bridge.sort();
    c.below_decks.sort();
    c
}

/// Ranking scalar used by `rank_results`, so chain-grind scenarios compare correctly.
fn ranking_score(r: &SimulationResult) -> f64 {
    if let Some(ref c) = r.chain {
        chain_ranking_scalar(
            r.win_rate,
            r.avg_hull_remaining,
            c.secondary_objective,
            c.secondary_mean_given_primary,
        ) as f32 as f64
    } else {
        single_fight_ranking_score(r) as f64
    }
}

fn norm_keys<'a>(names: impl Iterator<Item = &'a String>) -> Vec<String> {
    names
        .map(|n| normalize_officer_name(n))
        .filter(|n| !n.is_empty())
        .collect()
}

/// True when every filled seat holds a distinct officer.
fn seats_are_distinct(crew: &CrewCandidate) -> bool {
    let keys = norm_keys(
        std::iter::once(&crew.captain)
            .chain(crew.bridge.iter())
            .chain(crew.below_decks.iter()),
    );
    let unique: HashSet<&String> = keys.iter().collect();
    unique.len() == keys.len()
}

/// Generate the neighborhood of `incumbent`.
///
/// `eligible` applies the scenario's constraints and eligibility to a batch of crews (it must keep
/// the relative order). Crews are canonicalized, deduplicated by stable hash, and exclude the
/// incumbent itself and every hash in `evaluated`. Order: capped single swaps (round-robin across
/// captain, bridge and below-decks seats, each in ranked order), then bridge pairs, then
/// captain+partner moves.
pub(crate) fn generate_neighbors(
    incumbent: &CrewCandidate,
    seats: &RankedOfficerSeats,
    params: &DeepPolishParams,
    evaluated: &HashSet<u64>,
    mut eligible: impl FnMut(Vec<CrewCandidate>) -> Vec<CrewCandidate>,
) -> Vec<CrewCandidate> {
    let incumbent = canonical(incumbent);
    let incumbent_hash = crew_candidate_stable_hash(&incumbent);
    let occupied: HashSet<String> = norm_keys(
        std::iter::once(&incumbent.captain)
            .chain(incumbent.bridge.iter())
            .chain(incumbent.below_decks.iter()),
    )
    .into_iter()
    .collect();

    let mut seen: HashSet<u64> = HashSet::new();
    seen.insert(incumbent_hash);
    let fresh = |crew: CrewCandidate, seen: &mut HashSet<u64>| -> Option<CrewCandidate> {
        let crew = canonical(&crew);
        if !seats_are_distinct(&crew) {
            return None;
        }
        let h = crew_candidate_stable_hash(&crew);
        if evaluated.contains(&h) || !seen.insert(h) {
            return None;
        }
        Some(crew)
    };

    // Single-slot swaps, one list per seat type in ranked replacement order.
    let mut captain_swaps: Vec<CrewCandidate> = Vec::new();
    let mut local: HashSet<u64> = HashSet::new();
    for name in &seats.captains {
        let norm = normalize_officer_name(name);
        if norm.is_empty() || occupied.contains(&norm) {
            continue;
        }
        let mut next = incumbent.clone();
        next.captain = name.clone();
        if let Some(c) = fresh(next, &mut local) {
            captain_swaps.push(c);
        }
    }
    let mut bridge_swaps: Vec<CrewCandidate> = Vec::new();
    for name in &seats.bridge {
        let norm = normalize_officer_name(name);
        if norm.is_empty() || occupied.contains(&norm) {
            continue;
        }
        for slot in 0..incumbent.bridge.len() {
            let mut next = incumbent.clone();
            next.bridge[slot] = name.clone();
            if let Some(c) = fresh(next, &mut local) {
                bridge_swaps.push(c);
            }
        }
    }
    let mut below_swaps: Vec<CrewCandidate> = Vec::new();
    for name in &seats.below_decks {
        let norm = normalize_officer_name(name);
        if norm.is_empty() || occupied.contains(&norm) {
            continue;
        }
        for slot in 0..incumbent.below_decks.len() {
            let mut next = incumbent.clone();
            next.below_decks[slot] = name.clone();
            if let Some(c) = fresh(next, &mut local) {
                below_swaps.push(c);
            }
        }
    }
    let captain_swaps = eligible(captain_swaps);
    let bridge_swaps = eligible(bridge_swaps);
    let below_swaps = eligible(below_swaps);

    // Round-robin across seat types so a cap never starves a seat type.
    let cap = params.max_single_swaps_per_round;
    let mut queues = [
        captain_swaps.into_iter(),
        bridge_swaps.into_iter(),
        below_swaps.into_iter(),
    ];
    let mut out: Vec<CrewCandidate> = Vec::new();
    'rr: loop {
        let mut progressed = false;
        for q in queues.iter_mut() {
            if out.len() >= cap {
                break 'rr;
            }
            if let Some(c) = q.next() {
                let h = crew_candidate_stable_hash(&c);
                if seen.insert(h) {
                    out.push(c);
                }
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }

    let bridge_len = incumbent.bridge.len().min(BRIDGE_SLOTS);

    // Bridge-pair moves.
    let mut pair_moves: Vec<CrewCandidate> = Vec::new();
    if bridge_len >= 2 && params.bridge_pair_top_n > 0 {
        let cap_norm = normalize_officer_name(&incumbent.captain);
        let fixed: HashSet<String> =
            norm_keys(std::iter::once(&incumbent.captain).chain(incumbent.below_decks.iter()))
                .into_iter()
                .collect();
        let mut partners: Vec<&String> = Vec::new();
        let mut listed: HashSet<String> = HashSet::new();
        let synergy = seats
            .captain_synergy_partners
            .get(&cap_norm)
            .map(|v| v.iter())
            .into_iter()
            .flatten();
        for name in synergy.chain(seats.bridge.iter()) {
            let norm = normalize_officer_name(name);
            if norm.is_empty() || fixed.contains(&norm) || !listed.insert(norm) {
                continue;
            }
            partners.push(name);
            if partners.len() >= params.bridge_pair_top_n {
                break;
            }
        }
        for i in 0..partners.len() {
            for j in (i + 1)..partners.len() {
                let mut next = incumbent.clone();
                next.bridge = vec![partners[i].clone(), partners[j].clone()];
                if let Some(c) = fresh(next, &mut seen) {
                    pair_moves.push(c);
                }
            }
        }
    }
    let pair_moves = eligible(pair_moves);

    // Captain + synergy partner moves.
    let mut captain_moves: Vec<CrewCandidate> = Vec::new();
    if bridge_len >= 1 && params.captain_pair_top_n > 0 && params.captain_partner_top_n > 0 {
        let incumbent_cap = normalize_officer_name(&incumbent.captain);
        let alt_captains = seats
            .captains
            .iter()
            .filter(|c| {
                let n = normalize_officer_name(c);
                !n.is_empty() && n != incumbent_cap
            })
            .take(params.captain_pair_top_n);
        for cap_name in alt_captains {
            let key = normalize_officer_name(cap_name);
            let Some(partners) = seats.captain_synergy_partners.get(&key) else {
                continue;
            };
            for partner in partners.iter().take(params.captain_partner_top_n) {
                for seat in 0..bridge_len.min(2) {
                    let mut next = incumbent.clone();
                    next.captain = cap_name.clone();
                    next.bridge[seat] = partner.clone();
                    if let Some(c) = fresh(next, &mut seen) {
                        captain_moves.push(c);
                    }
                }
            }
        }
    }
    let captain_moves = eligible(captain_moves);

    out.extend(pair_moves);
    out.extend(captain_moves);
    // `seen` was only a dedupe aid; re-assert hash uniqueness for the final list.
    let mut final_seen: HashSet<u64> = HashSet::new();
    out.retain(|c| final_seen.insert(crew_candidate_stable_hash(c)));
    out
}

fn mix_seed(base: u64, seed_index: usize, round: usize, salt: u64) -> u64 {
    base.wrapping_add((seed_index as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add((round as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9))
        .rotate_left(13)
        ^ salt
}

/// Race seed for a given seed index and round.
fn race_seed(base: u64, seed_index: usize, round: usize) -> u64 {
    mix_seed(base, seed_index, round, 0x4465_6570_5261_6365) // "DeepRace"
}

/// Fresh verification-panel seed, always different from the race seed of the same round.
fn verify_seed(base: u64, seed_index: usize, round: usize) -> u64 {
    let v = mix_seed(base, seed_index, round, 0x4465_6570_5665_7266); // "DeepVerf"
    if v == race_seed(base, seed_index, round) {
        v.wrapping_add(1)
    } else {
        v
    }
}

fn diff_crews(source: &CrewCandidate, polished: &CrewCandidate) -> Vec<DeepPolishSlotChange> {
    let mut changes = Vec::new();
    if source.captain != polished.captain {
        changes.push(DeepPolishSlotChange {
            slot: "captain",
            from: source.captain.clone(),
            to: polished.captain.clone(),
        });
    }
    for (slot, a, b) in [
        ("bridge", &source.bridge, &polished.bridge),
        ("below_decks", &source.below_decks, &polished.below_decks),
    ] {
        let removed: Vec<&String> = a.iter().filter(|n| !b.contains(n)).collect();
        let added: Vec<&String> = b.iter().filter(|n| !a.contains(n)).collect();
        for (from, to) in removed.into_iter().zip(added) {
            changes.push(DeepPolishSlotChange {
                slot,
                from: from.clone(),
                to: to.clone(),
            });
        }
    }
    changes
}

/// Polish every seed crew (see the module docs). `seeds` are the raced evaluations of the seed
/// crews, best first.
pub(crate) fn run_deep_polish<F, G>(
    inputs: &DeepPolishInputs<'_>,
    params: &DeepPolishParams,
    seeds: &[SimulationResult],
    mut on_progress: F,
    mut should_continue: G,
) -> DeepPolishOutcome
where
    F: FnMut(OptimizeProgressTick) -> bool,
    G: FnMut() -> bool,
{
    let mut outcome = DeepPolishOutcome::default();
    let scenario = inputs.scenario;
    let constraints: Option<&CrewSearchConstraints> =
        scenario.constraints.as_ref().filter(|c| !c.is_empty());
    let chain_grind = scenario.chain_grind.as_ref();
    let seed_count = seeds.len().min(params.max_seeds);

    // Shared across seeds: a crew is raced at most once per pass.
    let mut evaluated: HashSet<u64> = seeds
        .iter()
        .map(|s| crew_candidate_stable_hash(&s.candidate))
        .collect();
    let mut final_hashes: HashSet<u64> = HashSet::new();

    'seeds: for (seed_index, seed_sim) in seeds.iter().take(params.max_seeds).enumerate() {
        if !should_continue() {
            outcome.cancelled = true;
            break;
        }
        outcome.report.seeds_polished += 1;
        let source = canonical(&seed_sim.candidate);
        let mut incumbent = source.clone();
        let mut incumbent_sim = seed_sim.clone();
        let mut accepted_any = false;
        let mut baseline_score = 0.0f64;
        let mut polished_score = 0.0f64;
        let mut certified = false;

        for round in 0..params.max_rounds {
            if !should_continue() {
                outcome.cancelled = true;
                finish_seed(
                    &mut outcome,
                    &mut final_hashes,
                    &source,
                    &incumbent,
                    incumbent_sim,
                    accepted_any,
                    baseline_score,
                    polished_score,
                    false,
                );
                break 'seeds;
            }
            let neighbors = generate_neighbors(
                &incumbent,
                inputs.ranked_seats,
                params,
                &evaluated,
                |batch| {
                    let batch = match constraints {
                        Some(c) => filter_candidates(batch, c),
                        None => batch,
                    };
                    apply_crew_constraints(batch, scenario, Some(inputs.registry))
                },
            );
            if neighbors.is_empty() {
                // Nothing left to test: stop without claiming a local optimum.
                break;
            }
            for n in &neighbors {
                evaluated.insert(crew_candidate_stable_hash(n));
            }
            let incumbent_hash = crew_candidate_stable_hash(&incumbent);
            let mut batch: Vec<CrewCandidate> = Vec::with_capacity(neighbors.len() + 1);
            batch.push(incumbent.clone());
            batch.extend(neighbors.iter().cloned());

            let mut cfg = RacingConfig::for_workload(
                batch.len(),
                params.race_brackets.last().copied().unwrap_or(16),
                params.verify_top_k,
                None,
            );
            cfg.brackets = params.race_brackets.clone();
            cfg.halving_factor = 3;
            cfg.min_survivors = (params.verify_top_k * 3).max(8);
            cfg.protect_captain_strata = false;
            cfg.max_protected_strata = 0;
            cfg.max_ci_overlap_extra = 8;
            cfg.total_trial_budget = None;
            cfg.pinned_hashes = std::iter::once(incumbent_hash).collect();

            let race = run_hyperband_racing_with_shared(
                inputs.shared,
                &batch,
                race_seed(scenario.seed, seed_index, round),
                chain_grind,
                &cfg,
                inputs.group_lookup,
                None,
                |_| {
                    should_continue()
                        && on_progress(OptimizeProgressTick {
                            crews_done: seed_index as u32,
                            total_crews: seed_count as u32,
                            phase: PHASE_DEEP_POLISH,
                            partial_top: None,
                        })
                },
            );
            outcome.report.rounds_run += 1;
            outcome.report.neighbors_raced += neighbors.len() as u32;
            outcome.report.trials_executed += race.executed_trials;
            if race.cancelled {
                outcome.cancelled = true;
                finish_seed(
                    &mut outcome,
                    &mut final_hashes,
                    &source,
                    &incumbent,
                    incumbent_sim,
                    accepted_any,
                    baseline_score,
                    polished_score,
                    false,
                );
                break 'seeds;
            }

            let by_hash: HashMap<u64, &SimulationResult> = race
                .all_results
                .iter()
                .map(|r| (crew_candidate_stable_hash(&r.candidate), r))
                .collect();
            let Some(incumbent_race) = by_hash.get(&incumbent_hash) else {
                break;
            };
            let incumbent_race_score = ranking_score(incumbent_race);
            let depth = incumbent_race.trials_run;

            // Only crews that reached the incumbent's depth are comparable on identical trials.
            let mut challengers: Vec<(u64, f64, &SimulationResult)> = race
                .all_results
                .iter()
                .filter(|r| r.trials_run == depth)
                .map(|r| {
                    (
                        crew_candidate_stable_hash(&r.candidate),
                        ranking_score(r),
                        r,
                    )
                })
                .filter(|(h, s, _)| *h != incumbent_hash && *s > incumbent_race_score)
                .collect();
            challengers.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            challengers.truncate(params.verify_top_k.max(1));

            if challengers.is_empty() {
                certified = true;
                break;
            }

            let mut verify_batch: Vec<CrewCandidate> = Vec::with_capacity(challengers.len() + 1);
            verify_batch.push(incumbent.clone());
            verify_batch.extend(challengers.iter().map(|(_, _, r)| r.candidate.clone()));
            let verified = run_monte_carlo_with_shared(
                inputs.shared.clone(),
                &verify_batch,
                params.verify_sims.max(1),
                verify_seed(scenario.seed, seed_index, round),
                true,
                scenario.chain_grind.clone(),
            );
            outcome.report.trials_executed +=
                verified.iter().map(|r| r.trials_run as u64).sum::<u64>();
            let Some(incumbent_verified) = verified
                .iter()
                .find(|r| crew_candidate_stable_hash(&r.candidate) == incumbent_hash)
            else {
                break;
            };
            let incumbent_verified_score = ranking_score(incumbent_verified);
            let best = verified
                .iter()
                .filter(|r| crew_candidate_stable_hash(&r.candidate) != incumbent_hash)
                .map(|r| {
                    (
                        crew_candidate_stable_hash(&r.candidate),
                        ranking_score(r),
                        r,
                    )
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(&a.0)));

            match best {
                Some((_, score, winner)) if score > incumbent_verified_score => {
                    if !accepted_any {
                        baseline_score = incumbent_verified_score;
                    }
                    accepted_any = true;
                    polished_score = score;
                    incumbent = canonical(&winner.candidate);
                    incumbent_sim = winner.clone();
                    outcome.report.improvements_accepted += 1;
                }
                _ => {
                    certified = true;
                    break;
                }
            }
        }

        finish_seed(
            &mut outcome,
            &mut final_hashes,
            &source,
            &incumbent,
            incumbent_sim,
            accepted_any,
            baseline_score,
            polished_score,
            certified,
        );
    }

    outcome
}

#[allow(clippy::too_many_arguments)]
fn finish_seed(
    outcome: &mut DeepPolishOutcome,
    final_hashes: &mut HashSet<u64>,
    source: &CrewCandidate,
    incumbent: &CrewCandidate,
    incumbent_sim: SimulationResult,
    accepted_any: bool,
    baseline_score: f64,
    polished_score: f64,
    certified: bool,
) {
    let hash = crew_candidate_stable_hash(incumbent);
    if !final_hashes.insert(hash) {
        return;
    }
    if certified {
        outcome.certified_hashes.insert(hash);
        outcome.report.local_optima_certified += 1;
    }
    if accepted_any {
        outcome.provenance.insert(
            hash,
            DeepPolishProvenance {
                source_crew: source.clone(),
                changed_slots: diff_crews(source, incumbent),
                baseline_score,
                polished_score,
            },
        );
    }
    outcome.polished.push(incumbent_sim);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seats() -> RankedOfficerSeats {
        let mut synergy = HashMap::new();
        synergy.insert(
            "cap0".to_string(),
            vec!["SynA".to_string(), "SynB".to_string()],
        );
        synergy.insert(
            "cap1".to_string(),
            vec!["SynC".to_string(), "SynD".to_string(), "SynE".to_string()],
        );
        synergy.insert("cap2".to_string(), vec!["SynF".to_string()]);
        RankedOfficerSeats {
            captains: (0..6).map(|i| format!("Cap{i}")).collect(),
            bridge: (0..10).map(|i| format!("Br{i}")).collect(),
            below_decks: (0..12).map(|i| format!("Bd{i}")).collect(),
            captain_synergy_partners: synergy,
        }
    }

    fn incumbent() -> CrewCandidate {
        CrewCandidate {
            captain: "Cap0".into(),
            bridge: vec!["Br0".into(), "Br1".into()],
            below_decks: vec!["Bd0".into(), "Bd1".into(), "Bd2".into()],
        }
    }

    fn all(v: Vec<CrewCandidate>) -> Vec<CrewCandidate> {
        v
    }

    #[test]
    fn deep_preset_matches_documented_values() {
        let p = DeepPolishParams::deep();
        assert_eq!(p.max_seeds, 12);
        assert_eq!(p.leader_seeds, 4);
        assert_eq!(p.max_rounds, 15);
        assert_eq!(p.race_brackets, vec![24, 72, 216]);
        assert_eq!(p.verify_top_k, 3);
        assert_eq!(p.verify_sims, 1000);
        assert_eq!(p.max_single_swaps_per_round, 600);
        assert_eq!(p.bridge_pair_top_n, 12);
        assert_eq!(p.captain_pair_top_n, 8);
        assert_eq!(p.captain_partner_top_n, 3);
    }

    #[test]
    fn round_robin_cap_keeps_every_seat_type() {
        let mut params = DeepPolishParams::deep();
        params.max_single_swaps_per_round = 9;
        params.bridge_pair_top_n = 0;
        params.captain_pair_top_n = 0;
        let inc = incumbent();
        let out = generate_neighbors(&inc, &seats(), &params, &HashSet::new(), all);
        assert_eq!(out.len(), 9);
        assert!(out.iter().any(|c| c.captain != "Cap0"));
        assert!(out.iter().any(|c| c.bridge != inc.bridge));
        assert!(out.iter().any(|c| c.below_decks != inc.below_decks));
        // Three per seat type, each in ranked order (Cap1, Cap2, Cap3 are the first captains).
        let captains: Vec<&str> = out
            .iter()
            .filter(|c| c.captain != "Cap0")
            .map(|c| c.captain.as_str())
            .collect();
        assert_eq!(captains, vec!["Cap1", "Cap2", "Cap3"]);
    }

    #[test]
    fn neighbors_never_duplicate_officers_or_repeat_hashes() {
        let params = DeepPolishParams::deep();
        let mut s = seats();
        // Make an officer legal in two pools to tempt duplicate seating.
        s.bridge.push("Cap3".to_string());
        s.below_decks.push("Br0".to_string());
        s.captain_synergy_partners.insert(
            "cap1".to_string(),
            vec!["Bd0".to_string(), "Br0".to_string()],
        );
        let inc = incumbent();
        let out = generate_neighbors(&inc, &s, &params, &HashSet::new(), all);
        assert!(!out.is_empty());
        let mut hashes = HashSet::new();
        for c in &out {
            assert!(seats_are_distinct(c), "duplicate officer in {c:?}");
            assert!(hashes.insert(crew_candidate_stable_hash(c)));
            assert_ne!(
                crew_candidate_stable_hash(c),
                crew_candidate_stable_hash(&inc)
            );
            let mut sorted = c.bridge.clone();
            sorted.sort();
            assert_eq!(sorted, c.bridge, "bridge must be canonical");
        }
    }

    #[test]
    fn evaluated_hashes_are_excluded() {
        let params = DeepPolishParams::deep();
        let inc = incumbent();
        let first = generate_neighbors(&inc, &seats(), &params, &HashSet::new(), all);
        let evaluated: HashSet<u64> = first.iter().map(crew_candidate_stable_hash).collect();
        let second = generate_neighbors(&inc, &seats(), &params, &evaluated, all);
        assert!(second.is_empty());
    }

    #[test]
    fn constraints_are_honored_before_the_cap() {
        let mut params = DeepPolishParams::deep();
        params.max_single_swaps_per_round = 5;
        let constraints = CrewSearchConstraints {
            exclude: vec!["Br5".to_string(), "Cap2".to_string(), "SynA".to_string()],
            ..CrewSearchConstraints::default()
        };
        let inc = incumbent();
        let out = generate_neighbors(&inc, &seats(), &params, &HashSet::new(), |v| {
            filter_candidates(v, &constraints)
        });
        assert!(!out.is_empty());
        for c in &out {
            assert!(constraints.satisfies(c), "constraint violated by {c:?}");
        }
    }

    #[test]
    fn bridge_pairs_start_with_synergy_partners_and_respect_top_n() {
        let mut params = DeepPolishParams::deep();
        params.max_single_swaps_per_round = 0;
        params.captain_pair_top_n = 0;
        params.bridge_pair_top_n = 4; // SynA, SynB, Br0, Br1
        let out = generate_neighbors(&incumbent(), &seats(), &params, &HashSet::new(), all);
        let mut expected: HashSet<Vec<String>> = HashSet::new();
        let list = ["SynA", "SynB", "Br0", "Br1"];
        for i in 0..list.len() {
            for j in (i + 1)..list.len() {
                let mut pair = vec![list[i].to_string(), list[j].to_string()];
                pair.sort();
                expected.insert(pair);
            }
        }
        // The pair {Br0, Br1} is the incumbent itself and must be excluded.
        expected.remove(&vec!["Br0".to_string(), "Br1".to_string()]);
        let got: HashSet<Vec<String>> = out.iter().map(|c| c.bridge.clone()).collect();
        assert_eq!(got, expected);
        assert!(out.iter().all(|c| c.captain == "Cap0"));
        assert!(out.iter().all(|c| c.below_decks == incumbent().below_decks));
    }

    #[test]
    fn captain_partner_moves_place_partner_in_each_bridge_seat() {
        let mut params = DeepPolishParams::deep();
        params.max_single_swaps_per_round = 0;
        params.bridge_pair_top_n = 0;
        params.captain_pair_top_n = 2; // Cap1, Cap2
        params.captain_partner_top_n = 2;
        let inc = incumbent();
        let out = generate_neighbors(&inc, &seats(), &params, &HashSet::new(), all);
        // Cap1: SynC, SynD x 2 seats = 4; Cap2: SynF x 2 seats = 2.
        assert_eq!(out.len(), 6);
        let has = |cap: &str, partner: &str, kept: &str| {
            out.iter().any(|c| {
                c.captain == cap
                    && c.bridge.contains(&partner.to_string())
                    && c.bridge.contains(&kept.to_string())
            })
        };
        for partner in ["SynC", "SynD"] {
            assert!(has("Cap1", partner, "Br0"), "{partner} replacing seat 1");
            assert!(has("Cap1", partner, "Br1"), "{partner} replacing seat 0");
        }
        assert!(has("Cap2", "SynF", "Br0") && has("Cap2", "SynF", "Br1"));
        assert!(!out.iter().any(|c| c.bridge.contains(&"SynE".to_string())));
        assert!(out.iter().all(|c| c.below_decks == inc.below_decks));
    }

    #[test]
    fn generation_is_deterministic() {
        let params = DeepPolishParams::deep();
        let a = generate_neighbors(&incumbent(), &seats(), &params, &HashSet::new(), all);
        let b = generate_neighbors(&incumbent(), &seats(), &params, &HashSet::new(), all);
        assert_eq!(a, b);
    }

    #[test]
    fn race_and_verify_seeds_differ_and_vary_by_seed_and_round() {
        for base in [0u64, 7, u64::MAX] {
            for s in 0..3 {
                for r in 0..3 {
                    assert_ne!(race_seed(base, s, r), verify_seed(base, s, r));
                }
            }
        }
        assert_ne!(race_seed(7, 0, 0), race_seed(7, 1, 0));
        assert_ne!(race_seed(7, 0, 0), race_seed(7, 0, 1));
        assert_ne!(verify_seed(7, 0, 0), verify_seed(7, 1, 0));
    }

    #[test]
    fn diff_reports_changed_officers() {
        let a = incumbent();
        let mut b = incumbent();
        b.captain = "Cap9".into();
        b.bridge = vec!["Br0".into(), "Br7".into()];
        let changes = diff_crews(&a, &b);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].slot, "captain");
        assert_eq!(changes[1].slot, "bridge");
        assert_eq!(changes[1].from, "Br1");
        assert_eq!(changes[1].to, "Br7");
    }
}
