//! Side-by-side Monte Carlo distributions for a small set of crews (compare view).

use std::collections::HashMap;

use rayon::prelude::*;

use super::simulation::{surviving_hull_fraction, unsupported_crew_health_effects};
use super::PreparedTrials;
use crate::combat::TraceMode;
use crate::data::data_registry::DataRegistry;
use crate::data::support_buffs;
use crate::optimizer::crew_generator::CrewCandidate;
use crate::optimizer::monte_carlo::scenario::{
    build_shared_scenario_data_from_registry_with_context, scenario_to_combat_input_from_shared,
    CombatSimulationInput, DefenderOpponent, ScenarioEngagementOverride, SharedScenarioData,
};

use serde::Serialize;

/// Buckets for rounds-to-decision on clean wins (1..=last index; last bucket includes higher rounds).
const ROUNDS_BUCKETS: u32 = 20;

const PROC_LABELS: &[&str] = &[
    "burning_trigger",
    "assimilated_trigger",
    "hull_breach_trigger",
    "shots_bonus_trigger",
    "morale_activation",
    "proc_triggers",
];

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct CompareCrewDistribution {
    pub captain: String,
    pub trials: u32,
    pub wins: u32,
    pub stalls: u32,
    pub losses: u32,
    /// `(round_label, count)` with `round_label` in 1..=ROUNDS_BUCKETS (last bucket merges tail).
    pub rounds_histogram: Vec<(u32, u32)>,
    /// Ten bins for attacker hull fraction on clean wins: [0,0.1) … [0.9,1.0].
    pub hull_remaining_bins: Vec<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proc_rates: Option<HashMap<String, f64>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompareCrewsOutcome {
    pub crews: Vec<CompareCrewDistribution>,
    pub using_placeholder_combatants: bool,
    #[serde(skip)]
    pub unsupported_crew_health_effects: bool,
}

fn hull_bin_index(frac: f64) -> usize {
    let idx = (frac * 10.0).floor() as i32;
    idx.clamp(0, 9) as usize
}

fn rounds_bucket(r: u32) -> u32 {
    r.clamp(1, ROUNDS_BUCKETS)
}

fn collect_proc_counts(
    shared: &SharedScenarioData,
    input: &CombatSimulationInput,
    base_seed: u64,
    proc_trials: u32,
) -> HashMap<String, f64> {
    let mut totals: HashMap<String, f64> = HashMap::new();
    let mut trials = PreparedTrials::new(shared, input, TraceMode::Events);
    let n = proc_trials as f64;
    for t in 0..proc_trials {
        let iteration_seed = base_seed
            .wrapping_add(10_000_000)
            .wrapping_add(u64::from(t));
        let (result, _) = trials.fight(iteration_seed, 0.0);
        let mut seen: HashMap<String, u32> = HashMap::new();
        for e in &result.events {
            if PROC_LABELS.contains(&e.event_type.as_str()) {
                *seen.entry(e.event_type.clone()).or_insert(0) += 1;
            }
        }
        for (k, c) in seen {
            *totals.entry(k).or_insert(0.0) += f64::from(c);
        }
    }
    totals.iter_mut().for_each(|(_, v)| *v /= n);
    totals
}

fn distribution_for_crew(
    shared: &SharedScenarioData,
    candidate: &CrewCandidate,
    iterations: usize,
    base_seed: u64,
    proc_sample_trials: u32,
) -> (CompareCrewDistribution, bool) {
    let input_template = scenario_to_combat_input_from_shared(shared, candidate, base_seed);
    let unsupported = unsupported_crew_health_effects(&input_template);
    let mut wins = 0u32;
    let mut stalls = 0u32;
    let mut losses = 0u32;
    let mut rounds_hist: HashMap<u32, u32> = HashMap::new();
    let mut hull_bins = vec![0u32; 10];

    let mut trials = PreparedTrials::new(shared, &input_template, TraceMode::Off);
    for n_done in 0..iterations {
        let iteration_seed = input_template.base_seed.wrapping_add(n_done as u64);
        let (result, max_hull) = trials.fight(iteration_seed, 0.0);
        if result.winner_by_round_limit {
            stalls += 1;
        } else if result.attacker_won {
            wins += 1;
            let b = rounds_bucket(result.rounds_simulated);
            *rounds_hist.entry(b).or_insert(0) += 1;
            let hf = surviving_hull_fraction(&result, max_hull);
            hull_bins[hull_bin_index(hf)] += 1;
        } else {
            losses += 1;
        }
    }

    let rounds_vec: Vec<(u32, u32)> = (1..=ROUNDS_BUCKETS)
        .map(|r| (r, *rounds_hist.get(&r).unwrap_or(&0)))
        .collect();

    let proc_rates = if proc_sample_trials > 0 {
        Some(collect_proc_counts(
            shared,
            &input_template,
            base_seed,
            proc_sample_trials,
        ))
    } else {
        None
    };

    (
        CompareCrewDistribution {
            captain: candidate.captain.clone(),
            trials: iterations as u32,
            wins,
            stalls,
            losses,
            rounds_histogram: rounds_vec,
            hull_remaining_bins: hull_bins,
            proc_rates,
        },
        unsupported,
    )
}

/// Run Monte Carlo for 2–5 crews and return histograms for rounds (clean wins), hull remaining (clean wins), and optional proc rates from traced subsample.
#[allow(clippy::too_many_arguments)] // registry-driven MC entry; options are scenario + sampling knobs
pub fn compare_crews_monte_carlo_with_registry(
    registry: &DataRegistry,
    ship: &str,
    hostile: &str,
    ship_tier: Option<u32>,
    ship_level: Option<u32>,
    candidates: &[CrewCandidate],
    iterations: usize,
    base_seed: u64,
    profile_id: Option<&str>,
    proc_sample_trials: u32,
    support_buffs: support_buffs::SupportBuffScenarioRequest<'_>,
    defender_opponent: DefenderOpponent,
    pvp: Option<super::scenario::PvpScenarioParams>,
) -> CompareCrewsOutcome {
    compare_crews_monte_carlo_with_registry_and_context(
        registry,
        ship,
        hostile,
        ship_tier,
        ship_level,
        candidates,
        iterations,
        base_seed,
        profile_id,
        proc_sample_trials,
        support_buffs,
        defender_opponent,
        pvp,
        ScenarioEngagementOverride::default(),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn compare_crews_monte_carlo_with_registry_and_context(
    registry: &DataRegistry,
    ship: &str,
    hostile: &str,
    ship_tier: Option<u32>,
    ship_level: Option<u32>,
    candidates: &[CrewCandidate],
    iterations: usize,
    base_seed: u64,
    profile_id: Option<&str>,
    proc_sample_trials: u32,
    support_buffs: support_buffs::SupportBuffScenarioRequest<'_>,
    defender_opponent: DefenderOpponent,
    pvp: Option<super::scenario::PvpScenarioParams>,
    engagement_override: ScenarioEngagementOverride,
) -> CompareCrewsOutcome {
    let shared = build_shared_scenario_data_from_registry_with_context(
        registry,
        ship,
        hostile,
        ship_tier,
        ship_level,
        profile_id,
        support_buffs,
        defender_opponent,
        None,
        pvp,
        engagement_override,
    );
    let placeholder = shared.using_placeholder_combatants;
    let distributions: Vec<(CompareCrewDistribution, bool)> = candidates
        .par_iter()
        .enumerate()
        .map(|(i, c)| {
            let seed_i = base_seed.wrapping_add(i as u64 * 1_000_003);
            distribution_for_crew(&shared, c, iterations, seed_i, proc_sample_trials)
        })
        .collect();

    let unsupported_crew_health_effects = distributions.iter().any(|(_, unsupported)| *unsupported);
    let crews = distributions
        .into_iter()
        .map(|(distribution, _)| distribution)
        .collect();
    CompareCrewsOutcome {
        crews,
        using_placeholder_combatants: placeholder,
        unsupported_crew_health_effects,
    }
}
