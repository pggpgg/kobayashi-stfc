//! Ladder headroom: one fixed set of finished crews evaluated against several hostiles.
//!
//! A crew that clears a loop rung with margin is less likely to lose in the game, where the
//! simulator has modeling gaps, than one that only just clears it. This endpoint answers "how far
//! up the ladder does each of these crews still win?" by running the same scenario (ship, tier and
//! level, support buffs, engagement context, optional chain grind) against each rung and returning
//! a crew × rung matrix.
//!
//! It only **evaluates** crews. It never searches, ranks or changes combat behavior: every cell is
//! the optimizer's own Monte Carlo ([`run_monte_carlo_parallel_with_registry_and_context`]), so a
//! crew's number at its own rung is directly comparable with what the optimize run reported — a
//! chain-grind request yields the chain success rate in `win_rate`, exactly as the optimizer does.
//!
//! Results are deterministic for the same inputs and seed. Every crew keeps the same seed at every
//! rung (the optimizer derives the per-crew stream from the crew itself), so a crew's cells share
//! common random numbers across the ladder and a rung-to-rung difference is not sampling noise on
//! the draws.

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fmt;

use super::requests::{
    self, ChainGrindRequest, DEFAULT_HEADROOM_SIMS, MAX_HEADROOM_CREWS, MAX_HEADROOM_FIGHTS,
    MAX_HEADROOM_RUNGS, MAX_HEADROOM_SIMS, MIN_HEADROOM_SIMS,
};
use super::scenario_resolution;
use super::{
    build_resolved_context_summary, crew_candidate_from_officer_fields, hostile_modeling_warnings,
    sphere_obliterator_warning, sphere_omicron_warning, ResolvedContextSummary, SimulateCrew,
};
use super::{validate_scenario_target, ScenarioTargetFields};
use crate::data::data_registry::DataRegistry;
use crate::data::import::roster_import_fallback_warning_message;
use crate::data::officer_eligibility::{
    parse_optional_enemy_type, parse_optional_game_context, resolve_combat_context_with_tactical,
};
use crate::data::support_buffs;
use crate::optimizer::crew_generator::{resolve_below_decks_slots_for_ship, CrewCandidate};
use crate::optimizer::enforce_candidate_legality_with_registry;
use crate::optimizer::monte_carlo::scenario::{DefenderOpponent, ScenarioEngagementOverride};
use crate::optimizer::monte_carlo::{
    run_monte_carlo_parallel_with_registry_and_context, SimulationResult,
};

/// `POST /api/compare/headroom` body.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct HeadroomRequest {
    pub ship: String,
    pub ship_tier: Option<u32>,
    pub ship_level: Option<u32>,
    /// Hostile ids to test, one per ladder rung (1 to `MAX_HEADROOM_RUNGS`, no duplicates). The
    /// response keeps this order.
    pub hostiles: Vec<String>,
    /// Finished crews to evaluate (1 to `MAX_HEADROOM_CREWS`).
    pub crews: Vec<SimulateCrew>,
    /// Trials per crew per rung (`MIN_HEADROOM_SIMS`..=`MAX_HEADROOM_SIMS`; default
    /// `DEFAULT_HEADROOM_SIMS`). Out-of-range values are rejected, not clamped.
    #[serde(default)]
    pub num_sims: Option<u32>,
    #[serde(default)]
    pub seed: Option<u64>,
    #[serde(default)]
    pub below_decks_slots: Option<u32>,
    #[serde(default)]
    pub support_buffs: Option<Vec<String>>,
    /// Chain grind, as in simulate/optimize. When enabled each cell's `win_rate` is the chain
    /// primary success rate (all `kills_target` kills), the metric the optimize run ranked on.
    #[serde(default)]
    pub chain: Option<ChainGrindRequest>,
    #[serde(default)]
    pub enemy_type: Option<String>,
    #[serde(default)]
    pub wave_defense: Option<bool>,
    #[serde(default)]
    pub game_context: Option<String>,
    #[serde(default)]
    pub attacker_is_defending: Option<bool>,
    #[serde(default)]
    pub attacker_at_station: Option<bool>,
}

/// One crew's measured result against one rung.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct HeadroomCell {
    /// Trials actually run.
    pub trials: u32,
    /// Win rate of a single fight; the chain primary success rate when `chain` was enabled.
    pub win_rate: f64,
    /// Wilson 95% interval for `win_rate`.
    pub win_rate_ci_low: f64,
    pub win_rate_ci_high: f64,
    pub stall_rate: f64,
    pub loss_rate: f64,
    /// Fraction of trials won on round 1 (the first link under a chain grind).
    pub r1_kill_rate: f64,
    pub r1_kill_rate_ci_low: f64,
    pub r1_kill_rate_ci_high: f64,
    /// Mean attacker hull fraction remaining on wins (the conditional secondary mean under a chain).
    pub avg_hull_remaining: f64,
    pub avg_hull_remaining_ci_low: f64,
    pub avg_hull_remaining_ci_high: f64,
    /// Mean defender hull fraction remaining over all trials.
    pub avg_defender_hull_remaining: f64,
    pub avg_defender_hull_remaining_ci_low: f64,
    pub avg_defender_hull_remaining_ci_high: f64,
}

/// One evaluated crew with a cell per rung, in the request's `hostiles` order.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct HeadroomCrew {
    /// Position of this crew in the request's `crews` array (illegal crews are skipped, so the
    /// response can be shorter than the request).
    pub input_index: u32,
    pub captain: String,
    pub bridge: Vec<String>,
    pub below_decks: Vec<String>,
    pub cells: Vec<HeadroomCell>,
}

/// One tested rung, in the request's `hostiles` order.
#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct HeadroomRung {
    pub hostile: String,
    pub using_placeholder_combatants: bool,
    /// Engagement context resolved for this hostile (it can differ between rungs).
    pub resolved_context: ResolvedContextSummary,
}

#[derive(Debug, Clone, Serialize, schemars::JsonSchema)]
pub struct HeadroomResponse {
    pub status: &'static str,
    pub seed: u64,
    pub num_sims: u32,
    /// Echo of `chain.kills_target` when a chain grind was evaluated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_kills_target: Option<u32>,
    pub rungs: Vec<HeadroomRung>,
    pub crews: Vec<HeadroomCrew>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub enum HeadroomError {
    Parse(serde_json::Error),
    Validation(String),
    /// An internal invariant failed; never caused by the request's content.
    Internal(String),
}

impl fmt::Display for HeadroomError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(e) => write!(f, "{e}"),
            Self::Validation(s) | Self::Internal(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for HeadroomError {}

/// Total simulated fights a request would run, or `None` when the product overflows.
///
/// A chain trial fights up to `chain_kills` times, so cost scales with it.
pub(crate) fn headroom_fight_budget(
    crews: usize,
    rungs: usize,
    sims: u32,
    chain_kills: Option<u32>,
) -> Option<u64> {
    u64::try_from(crews)
        .ok()?
        .checked_mul(u64::try_from(rungs).ok()?)?
        .checked_mul(u64::from(sims))?
        .checked_mul(u64::from(chain_kills.unwrap_or(1).max(1)))
}

/// Reject requests outside the crew, rung, sim and total-work limits.
pub(crate) fn validate_headroom_limits(
    crews: usize,
    rungs: usize,
    sims: u32,
    chain_kills: Option<u32>,
) -> Result<(), String> {
    if !(1..=MAX_HEADROOM_CREWS).contains(&crews) {
        return Err(format!(
            "crews must contain between 1 and {MAX_HEADROOM_CREWS} entries"
        ));
    }
    if !(1..=MAX_HEADROOM_RUNGS).contains(&rungs) {
        return Err(format!(
            "hostiles must contain between 1 and {MAX_HEADROOM_RUNGS} entries"
        ));
    }
    if !(MIN_HEADROOM_SIMS..=MAX_HEADROOM_SIMS).contains(&sims) {
        return Err(format!(
            "num_sims must be between {MIN_HEADROOM_SIMS} and {MAX_HEADROOM_SIMS}"
        ));
    }
    match headroom_fight_budget(crews, rungs, sims, chain_kills) {
        Some(fights) if fights <= MAX_HEADROOM_FIGHTS => Ok(()),
        _ => Err(format!(
            "crews x hostiles x num_sims x chain.kills_target must be at most {MAX_HEADROOM_FIGHTS} simulated fights; lower num_sims or test fewer crews or rungs"
        )),
    }
}

/// A rung after validation: its hostile id and the engagement context resolved for it.
struct PreparedRung {
    hostile: String,
    summary: ResolvedContextSummary,
    defender_opponent: DefenderOpponent,
    is_npc_hostile: bool,
}

fn headroom_cell(result: &SimulationResult) -> HeadroomCell {
    HeadroomCell {
        trials: u32::try_from(result.trials_run).unwrap_or(u32::MAX),
        win_rate: result.win_rate,
        win_rate_ci_low: result.win_rate_ci_low,
        win_rate_ci_high: result.win_rate_ci_high,
        stall_rate: result.stall_rate,
        loss_rate: result.loss_rate,
        r1_kill_rate: result.r1_kill_rate,
        r1_kill_rate_ci_low: result.r1_kill_rate_ci_low,
        r1_kill_rate_ci_high: result.r1_kill_rate_ci_high,
        avg_hull_remaining: result.avg_hull_remaining,
        avg_hull_remaining_ci_low: result.avg_hull_remaining_ci_low,
        avg_hull_remaining_ci_high: result.avg_hull_remaining_ci_high,
        avg_defender_hull_remaining: result.avg_defender_hull_remaining,
        avg_defender_hull_remaining_ci_low: result.avg_defender_hull_remaining_ci_low,
        avg_defender_hull_remaining_ci_high: result.avg_defender_hull_remaining_ci_high,
    }
}

/// POST `/api/compare/headroom` — evaluate finished crews across several ladder rungs.
pub fn compare_headroom_payload(
    registry: &DataRegistry,
    body: &str,
    profile_id: Option<&str>,
) -> Result<String, HeadroomError> {
    let req: HeadroomRequest = serde_json::from_str(body).map_err(HeadroomError::Parse)?;

    let chain_grind = match req.chain.as_ref() {
        Some(chain) => {
            requests::chain_grind_params_from_request(chain).map_err(HeadroomError::Validation)?
        }
        None => None,
    };
    let chain_kills = chain_grind.as_ref().map(|c| c.kills_target);
    let num_sims = req.num_sims.unwrap_or(DEFAULT_HEADROOM_SIMS);
    validate_headroom_limits(req.crews.len(), req.hostiles.len(), num_sims, chain_kills)
        .map_err(HeadroomError::Validation)?;
    if let Some(n) = req.below_decks_slots {
        let lo = crate::optimizer::crew_generator::MIN_BELOW_DECKS_SLOTS as u32;
        let hi = crate::optimizer::crew_generator::MAX_BELOW_DECKS_SLOTS as u32;
        if !(lo..=hi).contains(&n) {
            return Err(HeadroomError::Validation(format!(
                "below_decks_slots must be between {lo} and {hi}"
            )));
        }
    }
    let explicit_enemy_type =
        parse_optional_enemy_type(req.enemy_type.as_deref()).map_err(HeadroomError::Validation)?;
    let game_context = parse_optional_game_context(req.game_context.as_deref())
        .map_err(HeadroomError::Validation)?;
    let wave_defense = req.wave_defense.unwrap_or(false);
    let attacker_is_defending = req.attacker_is_defending.unwrap_or(false);
    let attacker_at_station = req.attacker_at_station.unwrap_or(false);
    let seed = req.seed.unwrap_or(0);
    let engagement_override = ScenarioEngagementOverride {
        enemy_type: explicit_enemy_type,
        wave_defense,
        game_context,
        attacker_is_defending,
        attacker_at_station,
    };

    // Every rung must be a real hostile: an unresolved id falls back to a synthetic fight that any
    // real profile wins in round one, which would read as unlimited headroom.
    let mut seen_hostiles: HashSet<String> = HashSet::with_capacity(req.hostiles.len());
    let mut rungs: Vec<PreparedRung> = Vec::with_capacity(req.hostiles.len());
    for raw in &req.hostiles {
        let target = validate_scenario_target(&ScenarioTargetFields {
            hostile: Some(raw.clone()),
            ..Default::default()
        })
        .map_err(|errors| {
            HeadroomError::Validation(scenario_resolution::issues_to_message(errors))
        })?;
        scenario_resolution::validate_scenario_resolves(
            registry,
            &req.ship,
            req.ship_tier,
            req.ship_level,
            &target,
        )
        .map_err(|errors| {
            HeadroomError::Validation(scenario_resolution::issues_to_message(errors))
        })?;
        let hostile = raw.trim().to_string();
        if !seen_hostiles.insert(hostile.clone()) {
            return Err(HeadroomError::Validation(format!(
                "hostiles must be distinct: {hostile:?} appears more than once"
            )));
        }
        let record = registry.resolve_hostile(&hostile);
        let resolved = resolve_combat_context_with_tactical(
            explicit_enemy_type,
            wave_defense,
            false,
            record.as_ref(),
            None,
            game_context,
            attacker_is_defending,
            attacker_at_station,
        );
        let summary = build_resolved_context_summary(
            &resolved,
            explicit_enemy_type.is_some(),
            record.as_ref(),
            None,
        );
        let defender_opponent = if resolved.opponent_kind.is_player() {
            DefenderOpponent::Player
        } else {
            DefenderOpponent::Hostile
        };
        rungs.push(PreparedRung {
            hostile,
            summary,
            defender_opponent,
            is_npc_hostile: resolved.opponent_kind.is_npc_hostile(),
        });
    }

    let below_decks_slots = resolve_below_decks_slots_for_ship(
        &req.ship,
        req.ship_tier,
        req.ship_level,
        req.below_decks_slots,
    );
    let officers: Vec<(String, String)> = registry
        .officers()
        .iter()
        .map(|o| (o.id.clone(), o.name.clone()))
        .collect();

    // A saved crew can stop being legal (roster changed, profile switched). Skip and say so rather
    // than failing a report whose other crews are fine; fail only when nothing is left to test.
    let mut warnings: Vec<String> = Vec::new();
    let mut crews: Vec<(usize, CrewCandidate)> = Vec::with_capacity(req.crews.len());
    for (index, crew) in req.crews.iter().enumerate() {
        let candidate = crew_candidate_from_officer_fields(
            crew.captain.as_deref(),
            crew.bridge.as_deref(),
            crew.below_deck.as_deref(),
            &officers,
            below_decks_slots,
        )
        .map_err(|e| HeadroomError::Validation(format!("crews[{index}]: {e}")))?;
        let (legal, _) = enforce_candidate_legality_with_registry(
            registry,
            profile_id,
            below_decks_slots,
            vec![candidate],
        );
        match legal.into_iter().next() {
            Some(candidate) => crews.push((index, candidate)),
            None => warnings.push(format!(
                "crews[{index}] was skipped: it is not roster/seat legal for this scenario."
            )),
        }
    }
    if crews.is_empty() {
        return Err(HeadroomError::Validation(
            "none of the crews are roster/seat legal for this scenario".to_string(),
        ));
    }
    let candidates: Vec<CrewCandidate> = crews.iter().map(|(_, c)| c.clone()).collect();

    // Rungs run side by side; each builds its own shared scenario once and fans the crews out
    // inside it. Every cell depends only on its own inputs, so the order work finishes in cannot
    // change a result.
    let per_rung: Vec<(Vec<SimulationResult>, bool)> = rungs
        .par_iter()
        .map(|rung| {
            run_monte_carlo_parallel_with_registry_and_context(
                registry,
                &req.ship,
                &rung.hostile,
                req.ship_tier,
                req.ship_level,
                &candidates,
                num_sims as usize,
                seed,
                profile_id,
                support_buffs::SupportBuffScenarioRequest::from_api_options(
                    req.support_buffs.as_deref(),
                    None,
                    None,
                ),
                chain_grind.clone(),
                rung.defender_opponent,
                None,
                None,
                engagement_override,
            )
        })
        .collect();

    let mut cells_by_crew: Vec<Vec<HeadroomCell>> = (0..crews.len())
        .map(|_| Vec::with_capacity(rungs.len()))
        .collect();
    let mut unsupported_crews = 0usize;
    for (rung, (results, placeholder)) in rungs.iter().zip(&per_rung) {
        if results.len() != crews.len() {
            return Err(HeadroomError::Internal(format!(
                "headroom evaluation returned {} results for {} crews at {}",
                results.len(),
                crews.len(),
                rung.hostile
            )));
        }
        for (cells, result) in cells_by_crew.iter_mut().zip(results) {
            cells.push(headroom_cell(result));
        }
        if *placeholder {
            warnings.push(format!(
                "{}: ship or hostile did not resolve from loaded data; combat used deterministic placeholder stats.",
                rung.hostile
            ));
        }
        unsupported_crews = unsupported_crews.max(
            results
                .iter()
                .filter(|r| r.unsupported_crew_health_effects == Some(true))
                .count(),
        );
        for w in hostile_modeling_warnings(registry, &rung.hostile, rung.is_npc_hostile) {
            warnings.push(format!("{}: {w}", rung.hostile));
        }
        if let Some(w) = sphere_obliterator_warning(&req.ship, &rung.hostile, rung.is_npc_hostile) {
            warnings.push(format!("{}: {w}", rung.hostile));
        }
        if let Some(w) = sphere_omicron_warning(&req.ship, &rung.hostile, rung.is_npc_hostile) {
            warnings.push(format!("{}: {w}", rung.hostile));
        }
    }
    if unsupported_crews > 0 {
        warnings.push(format!(
            "{unsupported_crews} crew(s) have a combat ability that cannot be evaluated because its mechanic or required raw-stat context is unavailable. Its effect is omitted if its conditions apply."
        ));
    }
    if let Some(message) =
        crate::data::native_research_buffs::quarantined_apex_research_warning_for_profile(
            profile_id,
        )
    {
        warnings.push(message);
    }
    if let Some(message) =
        crate::data::native_consumable_buffs::quarantined_combat_warning_for_profile(profile_id)
    {
        warnings.push(message);
    }
    if let Some(sb) = req.support_buffs.as_deref() {
        if sb.len() > support_buffs::MAX_SUPPORT_BUFFS_PER_REQUEST {
            warnings.push(format!(
                "support_buffs: only the first {} entries are applied",
                support_buffs::MAX_SUPPORT_BUFFS_PER_REQUEST
            ));
        }
        if let Some(cat) = registry.support_buffs_catalog() {
            let (_, unknown) = support_buffs::resolve_selected_support_buff_ids(cat, sb);
            for id in unknown {
                warnings.push(format!("Unknown support_buff id: {id}"));
            }
            warnings.extend(support_buffs::ship_restricted_support_buff_warnings(
                registry, &req.ship, sb,
            ));
        }
    }
    if let Some(message) = roster_import_fallback_warning_message(profile_id) {
        warnings.push(message);
    }
    // The same quarantine or profile notice would otherwise repeat once per rung it applies to.
    let mut seen_warnings: HashSet<String> = HashSet::with_capacity(warnings.len());
    warnings.retain(|w| seen_warnings.insert(w.clone()));

    let response = HeadroomResponse {
        status: "ok",
        seed,
        num_sims,
        chain_kills_target: chain_kills,
        rungs: rungs
            .into_iter()
            .zip(per_rung.iter())
            .map(|(rung, (_, placeholder))| HeadroomRung {
                hostile: rung.hostile,
                using_placeholder_combatants: *placeholder,
                resolved_context: rung.summary,
            })
            .collect(),
        crews: crews
            .into_iter()
            .zip(cells_by_crew)
            .map(|((index, candidate), cells)| HeadroomCrew {
                input_index: u32::try_from(index).unwrap_or(u32::MAX),
                captain: candidate.captain,
                bridge: candidate.bridge,
                below_decks: candidate.below_decks,
                cells,
            })
            .collect(),
        warnings,
    };
    serde_json::to_string(&response).map_err(HeadroomError::Parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fight_budget_counts_chain_links() {
        assert_eq!(headroom_fight_budget(5, 6, 2_000, None), Some(60_000));
        assert_eq!(headroom_fight_budget(5, 6, 2_000, Some(5)), Some(300_000));
        // A zero `kills_target` is still one fight per trial.
        assert_eq!(headroom_fight_budget(1, 1, 100, Some(0)), Some(100));
    }

    #[test]
    fn limits_accept_the_default_ladder_window() {
        // Five finalists against two below to three above: six rungs.
        assert!(validate_headroom_limits(5, 6, DEFAULT_HEADROOM_SIMS, None).is_ok());
        assert!(validate_headroom_limits(10, 6, DEFAULT_HEADROOM_SIMS, Some(5)).is_ok());
    }

    #[test]
    fn limits_reject_each_dimension_and_the_total() {
        assert!(validate_headroom_limits(0, 3, 1_000, None)
            .unwrap_err()
            .contains("crews"));
        assert!(
            validate_headroom_limits(MAX_HEADROOM_CREWS + 1, 3, 1_000, None)
                .unwrap_err()
                .contains("crews")
        );
        assert!(validate_headroom_limits(2, 0, 1_000, None)
            .unwrap_err()
            .contains("hostiles"));
        assert!(
            validate_headroom_limits(2, MAX_HEADROOM_RUNGS + 1, 1_000, None)
                .unwrap_err()
                .contains("hostiles")
        );
        assert!(validate_headroom_limits(2, 3, MIN_HEADROOM_SIMS - 1, None)
            .unwrap_err()
            .contains("num_sims"));
        assert!(validate_headroom_limits(2, 3, MAX_HEADROOM_SIMS + 1, None)
            .unwrap_err()
            .contains("num_sims"));
        // 10 x 8 x 20_000 = 1.6M fights fits; the same with a 5-kill chain does not.
        assert!(validate_headroom_limits(10, 8, MAX_HEADROOM_SIMS, None).is_ok());
        assert!(validate_headroom_limits(10, 8, MAX_HEADROOM_SIMS, Some(5))
            .unwrap_err()
            .contains("simulated fights"));
    }
}
