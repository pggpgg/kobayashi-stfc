//! Request DTOs and validation for the API.

use serde::Deserialize;
use std::collections::HashSet;
use std::fmt;

use crate::data::heuristics::{
    is_valid_heuristic_seed_name, BelowDecksStrategy, MAX_HEURISTIC_SEEDS_PER_REQUEST,
};
use crate::data::optimize_history::{validate_optimize_cache_key, MAX_OPTIMIZE_CACHE_KEY_BYTES};
use crate::optimizer::chain::{ChainGrindParams, ChainSecondaryObjective};
use crate::optimizer::constraints::{
    normalize_officer_name, CrewSearchConstraints, OfficerGroupConstraint,
};
use crate::optimizer::crew_generator::{MAX_BELOW_DECKS_SLOTS, MIN_BELOW_DECKS_SLOTS};
use crate::optimizer::monte_carlo::scenario::DefenderOpponent;
use crate::optimizer::OptimizerStrategy;

pub const DEFAULT_SIMS: u32 = 5000;
pub const MAX_SIMS: u32 = 100_000;
pub const MAX_CANDIDATES: u32 = 2_000_000;
/// Upper bound for `analytical_prefilter_keep` when set (must be ≥ 1 to truncate).
pub const MAX_ANALYTICAL_PREFILTER_KEEP: u32 = 500_000;
pub const MAX_TIERED_SCOUT_SIMS: u32 = 100_000;
pub const MAX_TIERED_TOP_K: u32 = 500;
/// Accepted `search_effort` values (portfolio strategy only).
pub const SEARCH_EFFORT_VALUES: [&str; 2] = ["standard", "deep"];
/// Upper bound for `local_refinement_seeds` (tiered and genetic strategies).
pub const MAX_LOCAL_REFINEMENT_SEEDS: u32 = 16;
/// Upper bound for `local_refinement_rounds` (tiered and genetic strategies).
pub const MAX_LOCAL_REFINEMENT_ROUNDS: u32 = 8;
pub const MAX_NOVELTY_DIVERSE_TOP: u32 = 500;
pub const MAX_NOVELTY_POOL: u32 = 10_000;
pub const MAX_WARM_START_CREWS: usize = 24;

pub const MAX_OPTIMIZE_CONSTRAINT_LIST_LEN: usize = 32;
pub const MAX_OPTIMIZE_CONSTRAINT_GROUPS: usize = 8;
pub const MAX_OPTIMIZE_GROUP_OFFICERS: usize = 32;
pub const MAX_CHAIN_KILLS_TARGET: u32 = 50;

/// Ladder headroom (`POST /api/compare/headroom`): finished crews evaluated across several rungs.
pub const MAX_HEADROOM_CREWS: usize = 10;
/// Most hostiles (ladder rungs) one headroom request may test.
pub const MAX_HEADROOM_RUNGS: usize = 8;
pub const MIN_HEADROOM_SIMS: u32 = 100;
pub const DEFAULT_HEADROOM_SIMS: u32 = 2_000;
pub const MAX_HEADROOM_SIMS: u32 = 20_000;
/// Hard ceiling on simulated fights per request: `crews × rungs × sims × chain kills`.
///
/// A chain trial fights up to `kills_target` times, so the budget counts links, not trials; the
/// request is rejected up front rather than clamped, because a silently thinner sample would
/// widen the confidence intervals the report is built on. At the engine's measured throughput
/// (see `docs/PERFORMANCE.md`) this bounds one request to a few seconds of CPU.
pub const MAX_HEADROOM_FIGHTS: u64 = 3_000_000;

/// Split `captain_must_be` request field on commas/semicolons (captain may be any listed officer).
fn parse_captain_must_be_tokens(s: &str) -> Vec<String> {
    s.split([',', ';'])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_string)
        .collect()
}

/// Chain grinding: N sequential fights, HHP carry-over, full SHP each link (optimizer / simulate).
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct ChainGrindRequest {
    #[serde(default)]
    pub enabled: bool,
    pub kills_target: Option<u32>,
    /// `min_hull_damage` (default), `max_expected_loot` (farming drops + cargo), or legacy `max_loot_per_hull_proxy`.
    pub secondary: Option<String>,
}

/// Build params when `enabled` and fields are valid.
pub fn chain_grind_params_from_request(
    c: &ChainGrindRequest,
) -> Result<Option<ChainGrindParams>, String> {
    if !c.enabled {
        return Ok(None);
    }
    let kt = c
        .kills_target
        .ok_or_else(|| "chain.enabled requires chain.kills_target".to_string())?;
    if !(1..=MAX_CHAIN_KILLS_TARGET).contains(&kt) {
        return Err(format!(
            "chain.kills_target must be 1..={MAX_CHAIN_KILLS_TARGET}"
        ));
    }
    let sec = match c.secondary.as_deref().unwrap_or("min_hull_damage") {
        "min_hull_damage" => ChainSecondaryObjective::MinHullDamage,
        "max_expected_loot" => ChainSecondaryObjective::MaxExpectedLoot,
        "max_loot_per_hull_proxy" => ChainSecondaryObjective::MaxLootPerHullProxy,
        other => {
            return Err(format!(
                "chain.secondary: unknown {other:?} (expected min_hull_damage, max_expected_loot, or max_loot_per_hull_proxy)"
            ));
        }
    };
    Ok(Some(ChainGrindParams {
        kills_target: kt,
        secondary: sec,
    }))
}

/// Same JSON shape as simulate `crew` — duplicated so `requests` stays independent of `api`.
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct ReplaySeedCrew {
    pub captain: Option<String>,
    pub bridge: Option<Vec<Option<String>>>,
    pub below_deck: Option<Vec<Option<String>>>,
}

/// Replay one Monte Carlo draw from an optimize/simulate run (`seed` + `sim_index` → `iteration_seed`).
#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct ReplaySeedRequest {
    pub ship: String,
    #[serde(default)]
    pub hostile: String,
    pub ship_tier: Option<u32>,
    pub ship_level: Option<u32>,
    /// Scenario seed from the optimize/simulate request (defaults to 0).
    pub seed: Option<u64>,
    /// Zero-based iteration index: `iteration_seed = stable_base.wrapping_add(sim_index)`.
    pub sim_index: u64,
    /// Cap on returned trace events (tail of the fight). Default 500, max 2000.
    pub max_trace_events: Option<u32>,
    pub crew: ReplaySeedCrew,
    #[serde(default)]
    pub support_buffs: Option<Vec<String>>,
    /// PvP: defender alliance support buff ids (see `data/support_buffs.json`).
    #[serde(default)]
    pub defender_support_buffs: Option<Vec<String>>,
    /// PvP: alliance debuffs applied to the attacker (see `data/support_buffs.json`).
    #[serde(default)]
    pub defender_alliance_debuffs: Option<Vec<String>>,
    #[serde(default)]
    pub defender_opponent: DefenderOpponent,
    /// Optional LCARS crew for the defending side.
    #[serde(default)]
    pub defender_crew: Option<DefenderOfficerCrewDto>,
    /// PvP: defender player ship (mutually exclusive with `hostile`). Requires `defender_profile_id`.
    #[serde(default)]
    pub defender_ship: Option<String>,
    pub defender_ship_tier: Option<u32>,
    pub defender_ship_level: Option<u32>,
    #[serde(default)]
    pub defender_profile_id: Option<String>,
    /// Optional explicit engagement type override (snake_case [`crate::combat::EnemyType`];
    /// `"auto"` or unset uses catalog inference).
    #[serde(default)]
    pub enemy_type: Option<String>,
    /// When `true`, enables additive Wave Defense context alongside the resolved target type.
    #[serde(default)]
    pub wave_defense: Option<bool>,
    /// Tactical overworld context: `"open_space"` (default), `"station"`, `"capture_node"`,
    /// `"mining_node"`, or `"takeover"`.
    #[serde(default)]
    pub game_context: Option<String>,
    /// When `true`, models the attacking crew in the defending role (`SelfDefending`).
    #[serde(default)]
    pub attacker_is_defending: Option<bool>,
    /// When `true`, models the attacking crew docked at / defending its station (`SelfAtStation`).
    #[serde(default)]
    pub attacker_at_station: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct WarmStartCrewDto {
    pub captain: String,
    pub bridge: Vec<String>,
    pub below_decks: Vec<String>,
}

/// Optional LCARS crew for the defending side (same shape as simulate `defender_crew`).
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct DefenderOfficerCrewDto {
    pub captain: Option<String>,
    pub bridge: Option<Vec<Option<String>>>,
    pub below_deck: Option<Vec<Option<String>>>,
}

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct OptimizeRequest {
    /// Single-fight search target. Defaults to balanced. Enabled chains and linear evaluation use their own scoring.
    #[serde(default)]
    pub objective: crate::optimizer::OptimizationObjective,
    pub ship: String,
    pub hostile: String,
    /// Ship tier (1-based). When set, uses data/ships_extended for accurate stats.
    pub ship_tier: Option<u32>,
    /// Ship level (1-based). When set with tier, applies level bonuses from extended data.
    pub ship_level: Option<u32>,
    pub sims: Option<u32>,
    pub seed: Option<u64>,
    /// Most crews the search tests. Portfolio tests this many in total, and 4,096 when omitted.
    /// The other strategies stop proposing crews at this number, or at 10,000 when omitted
    /// (`random_stratified`: 384). `genetic` ignores it.
    pub max_candidates: Option<u32>,
    /// Maximum ranked rows to return after search, scoring and optional novelty ordering.
    /// Omit to return all rows. This does not reduce the search budget.
    #[schemars(range(min = 1))]
    pub result_limit: Option<u32>,
    pub strategy: Option<String>,
    /// Below-decks pool tier: `"strict"` (combat modifier only — default), `"scored"` (all
    /// below-decks-ability officers ranked by combat relevance with officer power as tiebreaker),
    /// or `"relaxed"` (all officers, ranked by power). Unknown values fall back to strict.
    #[serde(default)]
    pub below_decks_pool_mode: Option<String>,
    pub heuristics_seeds: Option<Vec<String>>,
    pub heuristics_only: Option<bool>,
    pub below_decks_strategy: Option<String>,
    /// Keep only this many crews after approximate analytical ranking (closed-form expected hull damage) before Monte Carlo. Omitted = evaluate all generated candidates unless auto-cap applies. Ignored for genetic strategy.
    pub analytical_prefilter_keep: Option<u32>,
    /// Analytical prefilter only: disable learned pair co-occurrence prior from warm-start/history refs.
    /// Omitted defaults to enabled (backward compatible).
    #[serde(default)]
    pub enable_learned_pair_prior: Option<bool>,
    /// Tiered strategy: scouting-phase sims per crew (1..=MAX_TIERED_SCOUT_SIMS). Omitted = scaled from candidate count.
    pub tiered_scout_sims: Option<u32>,
    /// Tiered strategy: how many top scout crews receive full confirmation sims (1..=MAX_TIERED_TOP_K). Omitted = scaled from candidate count.
    pub tiered_top_k: Option<u32>,
    /// When true, tiered scouting uses one uniform pass at the scout cap (legacy). Omitted or false = adaptive coarse→refine scout.
    #[serde(default)]
    pub tiered_scout_uniform: Option<bool>,
    /// When set (tiered): cap total confirmation iterations across the top-K crews to `floor(mult * tiered_top_k * sims)` after per-crew adaptive allocation.
    #[serde(default)]
    pub tiered_confirm_budget_cap_mult: Option<f64>,
    /// Tiered strategy: fraction (0, 0.5] of the scout candidate list replaced with
    /// stratified-random crews that bypass the analytical prefilter (roadmap §1.1 exploration
    /// slice). Budget-neutral; injected crews are labeled `random_stratified` in results.
    /// Omitted or 0 = off.
    #[serde(default)]
    pub tiered_random_exploration_pct: Option<f64>,
    /// Tiered and genetic strategies (roadmap §1.1): opt-in local-refinement hill-climb around the
    /// top finalists after the main search finishes (single-slot swaps, captain swaps,
    /// destroy-repair neighborhoods). Omitted or false = off (default). Ignored for every other
    /// strategy.
    #[serde(default)]
    pub local_refinement: Option<bool>,
    /// Local refinement only: how many top finalists to hill-climb from (1..=16). Omitted
    /// uses the refinement module's default (3).
    #[serde(default)]
    pub local_refinement_seeds: Option<u32>,
    /// Local refinement only: maximum accepted improving moves per seed crew (1..=8). Omitted
    /// uses the refinement module's default (3).
    #[serde(default)]
    pub local_refinement_rounds: Option<u32>,
    /// Portfolio strategy only: `"standard"` (default, same as omitted) or `"deep"`. Deep search
    /// hill-climbs the top raced crews and the best crew of each captain group with single and
    /// paired officer swaps until no tested swap helps, accepting a swap only when it also wins on
    /// a fresh set of fights. Adds roughly 0.4-2.6 million simulated fights: a search with the
    /// default number of crews takes about 2-7x as long. Other strategies ignore it.
    #[serde(default)]
    pub search_effort: Option<String>,
    /// Exhaustive strategy only: scout-phase sims per crew before ranking (pair with `exhaustive_scout_top_keep`).
    #[serde(default)]
    pub exhaustive_scout_sims: Option<u32>,
    /// Exhaustive strategy only: how many top scout crews receive full `sims` confirmation (pair with `exhaustive_scout_sims`).
    #[serde(default)]
    pub exhaustive_scout_top_keep: Option<u32>,
    /// Optional crews prepended before generated candidates (deduped); e.g. UI warm-start persistence.
    #[serde(default)]
    pub warm_start_crews: Option<Vec<WarmStartCrewDto>>,
    /// Below-decks slot count (0–7). Omitted = resolved from ship level + `crew_slots` when present, else tier heuristic.
    pub below_decks_slots: Option<u32>,
    /// Optional crew search constraints (must-include, exclude, groups, seating).
    #[serde(default)]
    pub constraints: Option<OptimizeConstraintsDto>,
    #[serde(default)]
    pub support_buffs: Option<Vec<String>>,
    /// PvP: defender alliance support buff ids (see `data/support_buffs.json`).
    #[serde(default)]
    pub defender_support_buffs: Option<Vec<String>>,
    /// PvP: alliance debuffs applied to the attacker (see `data/support_buffs.json`).
    #[serde(default)]
    pub defender_alliance_debuffs: Option<Vec<String>>,
    #[serde(default)]
    pub chain: Option<ChainGrindRequest>,
    #[serde(default)]
    pub defender_opponent: DefenderOpponent,
    /// Optional LCARS crew for the **defending** side (merged with hostile ship abilities).
    /// Requires non-empty `captain`. Not supported when `strategy` is `genetic`.
    #[serde(default)]
    pub defender_crew: Option<DefenderOfficerCrewDto>,
    /// When true with non-empty `heuristics_seeds`, expanded heuristic crews are merged into the
    /// optimizer warm-start list so they flow through analytical prefilter and tiered (or exhaustive)
    /// Monte Carlo instead of a separate full-sim pass on every seed crew first.
    #[serde(default)]
    pub fast_discovery: Option<bool>,
    /// Maximal marginal relevance blend (0, 1]; when set, reorders the recommendation head for materially diverse officer sets.
    pub novelty_lambda: Option<f32>,
    /// How many leading recommendations use MMR (optional; server defaults when `novelty_lambda` is set).
    pub novelty_diverse_top: Option<u32>,
    /// Strength-sorted pool size considered for MMR (optional; must be ≥ `novelty_diverse_top` when both are set).
    pub novelty_pool: Option<u32>,
    /// When true with `novelty_lambda`, treat persisted `optimize_history` top crews as redundancy anchors for MMR (requires profile + `optimize_cache_key`).
    #[serde(default)]
    pub novelty_history_anchors: Option<bool>,
    /// Opaque fingerprint (same string as SPA `buildOptimizeWarmStartKey`) for `profiles/{id}/optimize_history.json`.
    #[serde(default)]
    pub optimize_cache_key: Option<String>,
    /// PvP: defender player ship (mutually exclusive with `hostile`). Requires `defender_profile_id`.
    #[serde(default)]
    pub defender_ship: Option<String>,
    pub defender_ship_tier: Option<u32>,
    pub defender_ship_level: Option<u32>,
    #[serde(default)]
    pub defender_profile_id: Option<String>,
    /// Combat engagement override (e.g. `"mission_bosses"`, `"solo_armadas"`, `"pvp_space"`).
    /// Snake_case [`crate::combat::EnemyType`]; `"auto"` or unset infers from the target
    /// (PvP, Q's Trial, outpost, group armada, mission boss, else `"red_moving_space"`).
    /// Unrecognized non-empty strings fail validation with HTTP 400.
    #[serde(default)]
    pub enemy_type: Option<String>,
    /// When `true`, enables additive Wave Defense context (`waves`) alongside the resolved target
    /// type so Wave Defense abilities fire without disabling base hostile/armada abilities.
    #[serde(default)]
    pub wave_defense: Option<bool>,
    /// Tactical overworld context: `"open_space"` (default), `"station"`, `"capture_node"`,
    /// `"mining_node"`, or `"takeover"`. Unrecognized strings fail validation with HTTP 400.
    #[serde(default)]
    pub game_context: Option<String>,
    /// When `true`, models the attacking crew in the defending role (`SelfDefending` active,
    /// `SelfAttacking` inactive).
    #[serde(default)]
    pub attacker_is_defending: Option<bool>,
    /// When `true`, models the attacking crew docked at / defending its station (`SelfAtStation`).
    #[serde(default)]
    pub attacker_at_station: Option<bool>,
}

/// Resolve the effective [`BelowDecksPoolMode`] for a request. Unrecognized or unset
/// `below_decks_pool_mode` falls back to [`BelowDecksPoolMode::Strict`].
pub fn below_decks_pool_mode_resolved(
    request: &OptimizeRequest,
) -> crate::data::heuristics::BelowDecksPoolMode {
    request
        .below_decks_pool_mode
        .as_deref()
        .and_then(crate::data::heuristics::BelowDecksPoolMode::parse_api_str)
        .unwrap_or(crate::data::heuristics::BelowDecksPoolMode::Strict)
}

/// When `true`: relaxed search — no below-decks combat heuristic stripping on seeds, wide
/// below-decks pools.
pub fn relax_below_decks_combat_strictness(request: &OptimizeRequest) -> bool {
    matches!(
        below_decks_pool_mode_resolved(request),
        crate::data::heuristics::BelowDecksPoolMode::Relaxed
    )
}

impl OptimizeRequest {
    /// Keep the legacy namespace for Balanced. A fixed-length key also works
    /// when the client already used the full cache-key byte limit.
    pub(crate) fn history_key(&self) -> Option<String> {
        use sha2::{Digest, Sha256};
        let key = self.optimize_cache_key.as_deref()?.trim();
        if key.is_empty() {
            return None;
        }
        if self.objective == crate::optimizer::OptimizationObjective::Balanced {
            return Some(key.to_owned());
        }
        Some(format!(
            "objective:{:?}:{:x}",
            self.objective,
            Sha256::digest(key)
        ))
    }
}

/// JSON body for `OptimizeRequest.constraints`.
#[derive(Debug, Clone, Default, Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct OptimizeConstraintsDto {
    #[serde(default)]
    pub must_include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    #[serde(default)]
    pub groups: Vec<OfficerGroupConstraintDto>,
    pub captain_must_be: Option<String>,
    #[serde(default)]
    pub bridge_must_include: Vec<String>,
    #[serde(default)]
    pub below_decks_must_include: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, serde::Serialize, schemars::JsonSchema)]
pub struct OfficerGroupConstraintDto {
    pub officers: Vec<String>,
    pub min_count: u32,
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct ValidationIssue {
    pub field: &'static str,
    pub messages: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct ValidationErrorResponse {
    pub status: &'static str,
    pub message: &'static str,
    pub errors: Vec<ValidationIssue>,
}

#[derive(Debug)]
pub enum OptimizePayloadError {
    Parse(serde_json::Error),
    Validation(ValidationErrorResponse),
}

impl fmt::Display for OptimizePayloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(err) => write!(f, "{err}"),
            // Render the issues: this Display is what the CLI and logs show, and "invalid
            // request" without the offending field is not actionable.
            Self::Validation(response) => {
                write!(f, "{}", response.message)?;
                for (i, issue) in response.errors.iter().enumerate() {
                    let sep = if i == 0 { ": " } else { "; " };
                    write!(f, "{sep}{}: {}", issue.field, issue.messages.join(", "))?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for OptimizePayloadError {}

const REMOVED_PRIORITIZE_BELOW_DECKS_MSG: &str =
    "removed: use below_decks_pool_mode (set \"relaxed\" for relaxed below-decks search)";

/// Deserialize an optimize JSON body and reject the removed `prioritize_below_decks_ability` field.
pub fn parse_optimize_request_body(body: &str) -> Result<OptimizeRequest, OptimizePayloadError> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(OptimizePayloadError::Parse)?;
    if let Some(obj) = v.as_object() {
        if obj.contains_key("prioritize_below_decks_ability") {
            return Err(OptimizePayloadError::Validation(ValidationErrorResponse {
                status: "error",
                message: "Validation failed",
                errors: vec![ValidationIssue {
                    field: "prioritize_below_decks_ability",
                    messages: vec![REMOVED_PRIORITIZE_BELOW_DECKS_MSG.to_string()],
                }],
            }));
        }
    }
    serde_json::from_value(v).map_err(OptimizePayloadError::Parse)
}

/// Validate an optimize request.
///
/// Takes the registry so scenario ids are checked for real: an unresolvable ship or hostile does
/// not fail downstream, it silently becomes a synthetic fight the caller wins in round 1 (see
/// [`super::scenario_resolution`]).
pub fn validate_request(
    registry: &crate::data::data_registry::DataRegistry,
    request: &OptimizeRequest,
    sims: u32,
) -> Result<(), OptimizePayloadError> {
    let mut errors: Vec<ValidationIssue> = Vec::new();

    if request.objective != crate::optimizer::OptimizationObjective::Balanced
        && (request.chain.as_ref().is_some_and(|c| c.enabled)
            || request
                .strategy
                .as_deref()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("linear_eval")))
    {
        errors.push(ValidationIssue {
            field: "objective",
            messages: vec![
                "Single-fight objectives require Monte Carlo search with chain mode off."
                    .to_string(),
            ],
        });
    }

    if let Some(strategy) = request.strategy.as_deref() {
        if !is_supported_strategy_name(strategy) {
            errors.push(ValidationIssue {
                field: "strategy",
                messages: vec![format!(
                    "must be one of exhaustive, genetic, tiered, linear_eval, random_stratified, portfolio; got {strategy:?}"
                )],
            });
        }
    }

    if let Some(seed_names) = request.heuristics_seeds.as_deref() {
        if seed_names.len() > MAX_HEURISTIC_SEEDS_PER_REQUEST {
            errors.push(ValidationIssue {
                field: "heuristics_seeds",
                messages: vec![format!(
                    "must contain at most {MAX_HEURISTIC_SEEDS_PER_REQUEST} entries"
                )],
            });
        }
        let invalid_names: Vec<String> = seed_names
            .iter()
            .take(MAX_HEURISTIC_SEEDS_PER_REQUEST)
            .enumerate()
            .filter(|(_, name)| !is_valid_heuristic_seed_name(name))
            .map(|(index, name)| {
                format!(
                    "entry {index} must be a 1–64 byte ASCII file stem using only letters, digits, '_' or '-': {name:?}"
                )
            })
            .collect();
        if !invalid_names.is_empty() {
            errors.push(ValidationIssue {
                field: "heuristics_seeds",
                messages: invalid_names,
            });
        }
    }

    if let Err(msg) =
        crate::data::officer_eligibility::parse_optional_enemy_type(request.enemy_type.as_deref())
    {
        errors.push(ValidationIssue {
            field: "enemy_type",
            messages: vec![msg],
        });
    }
    if let Err(msg) = crate::data::officer_eligibility::parse_optional_game_context(
        request.game_context.as_deref(),
    ) {
        errors.push(ValidationIssue {
            field: "game_context",
            messages: vec![msg],
        });
    }

    if request.ship.trim().is_empty() {
        errors.push(ValidationIssue {
            field: "ship",
            messages: vec!["must not be empty".to_string()],
        });
    }

    match super::pvp::validate_scenario_target(&super::pvp::ScenarioTargetFields {
        hostile: Some(request.hostile.clone()),
        defender_ship: request.defender_ship.clone(),
        defender_ship_tier: request.defender_ship_tier,
        defender_ship_level: request.defender_ship_level,
        defender_profile_id: request.defender_profile_id.clone(),
    }) {
        Ok(target) => {
            // Only worth checking once the target's shape is valid; an empty ship id is already
            // reported above, so skip the redundant "unknown ship" for it.
            if !request.ship.trim().is_empty() {
                if let Err(unresolved) = super::scenario_resolution::validate_scenario_resolves(
                    registry,
                    &request.ship,
                    request.ship_tier,
                    request.ship_level,
                    &target,
                ) {
                    errors.extend(unresolved);
                }
            }
        }
        Err(pvp_errors) => errors.extend(pvp_errors),
    }

    if !(1..=MAX_SIMS).contains(&sims) {
        errors.push(ValidationIssue {
            field: "sims",
            messages: vec![format!("must be between 1 and {MAX_SIMS}")],
        });
    }

    if request.result_limit == Some(0) {
        errors.push(ValidationIssue {
            field: "result_limit",
            messages: vec!["must be at least 1".to_string()],
        });
    }

    if let Some(cap) = request.max_candidates {
        if cap > MAX_CANDIDATES {
            errors.push(ValidationIssue {
                field: "max_candidates",
                messages: vec![format!("must be at most {MAX_CANDIDATES}")],
            });
        }
    }

    if let Some(k) = request.analytical_prefilter_keep {
        if k == 0 {
            errors.push(ValidationIssue {
                field: "analytical_prefilter_keep",
                messages: vec!["if set, must be at least 1".to_string()],
            });
        } else if k > MAX_ANALYTICAL_PREFILTER_KEEP {
            errors.push(ValidationIssue {
                field: "analytical_prefilter_keep",
                messages: vec![format!("must be at most {MAX_ANALYTICAL_PREFILTER_KEEP}")],
            });
        }
    }

    if let Some(s) = request.tiered_scout_sims {
        if !(1..=MAX_TIERED_SCOUT_SIMS).contains(&s) {
            errors.push(ValidationIssue {
                field: "tiered_scout_sims",
                messages: vec![format!(
                    "if set, must be between 1 and {MAX_TIERED_SCOUT_SIMS}"
                )],
            });
        }
    }
    if let Some(k) = request.tiered_top_k {
        if !(1..=MAX_TIERED_TOP_K).contains(&k) {
            errors.push(ValidationIssue {
                field: "tiered_top_k",
                messages: vec![format!("if set, must be between 1 and {MAX_TIERED_TOP_K}")],
            });
        }
    }

    if let Some(effort) = request.search_effort.as_deref() {
        if !SEARCH_EFFORT_VALUES.contains(&effort) {
            errors.push(ValidationIssue {
                field: "search_effort",
                messages: vec![format!(
                    "if set, must be one of: {}",
                    SEARCH_EFFORT_VALUES.join(", ")
                )],
            });
        }
    }

    if let Some(s) = request.local_refinement_seeds {
        if !(1..=MAX_LOCAL_REFINEMENT_SEEDS).contains(&s) {
            errors.push(ValidationIssue {
                field: "local_refinement_seeds",
                messages: vec![format!(
                    "if set, must be between 1 and {MAX_LOCAL_REFINEMENT_SEEDS}"
                )],
            });
        }
    }
    if let Some(r) = request.local_refinement_rounds {
        if !(1..=MAX_LOCAL_REFINEMENT_ROUNDS).contains(&r) {
            errors.push(ValidationIssue {
                field: "local_refinement_rounds",
                messages: vec![format!(
                    "if set, must be between 1 and {MAX_LOCAL_REFINEMENT_ROUNDS}"
                )],
            });
        }
    }

    if let Some(m) = request.tiered_confirm_budget_cap_mult {
        if !m.is_finite() || m <= 0.0 || m > 20.0 {
            errors.push(ValidationIssue {
                field: "tiered_confirm_budget_cap_mult",
                messages: vec![
                    "if set, must be a finite number in (0, 20] (typical: 1.5–3)".to_string(),
                ],
            });
        }
    }

    if let Some(p) = request.tiered_random_exploration_pct {
        if !p.is_finite() || !(0.0..=0.5).contains(&p) {
            errors.push(ValidationIssue {
                field: "tiered_random_exploration_pct",
                messages: vec![
                    "if set, must be a finite number in [0, 0.5] (typical: 0.05–0.2)".to_string(),
                ],
            });
        }
    }

    let ex_scout = request.exhaustive_scout_sims;
    let ex_keep = request.exhaustive_scout_top_keep;
    if ex_scout.is_some() != ex_keep.is_some() {
        errors.push(ValidationIssue {
            field: "exhaustive_scout_sims",
            messages: vec![
                "exhaustive_scout_sims and exhaustive_scout_top_keep must both be set or both omitted"
                    .to_string(),
            ],
        });
    }
    if let Some(s) = ex_scout {
        if !(1..=MAX_TIERED_SCOUT_SIMS).contains(&s) {
            errors.push(ValidationIssue {
                field: "exhaustive_scout_sims",
                messages: vec![format!(
                    "if set, must be between 1 and {MAX_TIERED_SCOUT_SIMS}"
                )],
            });
        }
    }
    if let Some(k) = ex_keep {
        if !(1..=MAX_TIERED_TOP_K).contains(&k) {
            errors.push(ValidationIssue {
                field: "exhaustive_scout_top_keep",
                messages: vec![format!("if set, must be between 1 and {MAX_TIERED_TOP_K}")],
            });
        }
    }

    if let Some(ref crews) = request.warm_start_crews {
        if crews.len() > MAX_WARM_START_CREWS {
            errors.push(ValidationIssue {
                field: "warm_start_crews",
                messages: vec![format!("at most {MAX_WARM_START_CREWS} crews")],
            });
        } else {
            for (idx, c) in crews.iter().enumerate() {
                if c.captain.trim().is_empty() {
                    errors.push(ValidationIssue {
                        field: "warm_start_crews",
                        messages: vec![format!("entry {idx}: captain must not be empty")],
                    });
                    break;
                }
                if c.bridge.len() != 2 {
                    errors.push(ValidationIssue {
                        field: "warm_start_crews",
                        messages: vec![format!(
                            "entry {idx}: bridge must contain exactly 2 officer names"
                        )],
                    });
                    break;
                }
                if c.below_decks.len() > MAX_BELOW_DECKS_SLOTS {
                    errors.push(ValidationIssue {
                        field: "warm_start_crews",
                        messages: vec![format!(
                            "entry {idx}: at most {MAX_BELOW_DECKS_SLOTS} below_decks officers"
                        )],
                    });
                    break;
                }
            }
        }
    }

    if let Some(ref k) = request.optimize_cache_key {
        let t = k.trim();
        if !t.is_empty() && !validate_optimize_cache_key(t) {
            errors.push(ValidationIssue {
                field: "optimize_cache_key",
                messages: vec![format!(
                    "if set, must be non-empty after trim, at most {MAX_OPTIMIZE_CACHE_KEY_BYTES} bytes, and contain no control characters"
                )],
            });
        }
    }

    if let Some(n) = request.below_decks_slots {
        let lo = MIN_BELOW_DECKS_SLOTS as u32;
        let hi = MAX_BELOW_DECKS_SLOTS as u32;
        if !(lo..=hi).contains(&n) {
            errors.push(ValidationIssue {
                field: "below_decks_slots",
                messages: vec![format!("if set, must be between {lo} and {hi}")],
            });
        }
    }

    let has_novelty_extras = request.novelty_diverse_top.is_some()
        || request.novelty_pool.is_some()
        || request.novelty_history_anchors == Some(true);
    if has_novelty_extras && request.novelty_lambda.is_none() {
        errors.push(ValidationIssue {
            field: "novelty_lambda",
            messages: vec!["required when novelty_diverse_top or novelty_pool is set".to_string()],
        });
    }
    if let Some(l) = request.novelty_lambda {
        if l <= 0.0 || l > 1.0 {
            errors.push(ValidationIssue {
                field: "novelty_lambda",
                messages: vec!["if set, must be greater than 0 and at most 1".to_string()],
            });
        }
    }
    if let Some(d) = request.novelty_diverse_top {
        if d == 0 || d > MAX_NOVELTY_DIVERSE_TOP {
            errors.push(ValidationIssue {
                field: "novelty_diverse_top",
                messages: vec![format!(
                    "if set, must be between 1 and {MAX_NOVELTY_DIVERSE_TOP}"
                )],
            });
        }
    }
    if let Some(p) = request.novelty_pool {
        if !(2..=MAX_NOVELTY_POOL).contains(&p) {
            errors.push(ValidationIssue {
                field: "novelty_pool",
                messages: vec![format!("if set, must be between 2 and {MAX_NOVELTY_POOL}")],
            });
        }
    }
    if let (Some(d), Some(p)) = (request.novelty_diverse_top, request.novelty_pool) {
        if p < d {
            errors.push(ValidationIssue {
                field: "novelty_pool",
                messages: vec![
                    "if both novelty_pool and novelty_diverse_top are set, novelty_pool must be >= novelty_diverse_top".to_string(),
                ],
            });
        }
    }

    validate_optimize_constraints(request, &mut errors);

    if let Some(ref ch) = request.chain {
        if let Err(msg) = chain_grind_params_from_request(ch) {
            errors.push(ValidationIssue {
                field: "chain",
                messages: vec![msg],
            });
        }
    }

    if request.fast_discovery == Some(true) {
        if request.heuristics_only == Some(true) {
            errors.push(ValidationIssue {
                field: "fast_discovery",
                messages: vec![
                    "cannot be used together with heuristics_only (no main optimize pass)"
                        .to_string(),
                ],
            });
        }
        if request
            .heuristics_seeds
            .as_ref()
            .map(|s| s.is_empty())
            .unwrap_or(true)
        {
            errors.push(ValidationIssue {
                field: "fast_discovery",
                messages: vec!["requires non-empty heuristics_seeds".to_string()],
            });
        }
        if request
            .strategy
            .as_deref()
            .is_some_and(|strategy| strategy.trim().eq_ignore_ascii_case("genetic"))
        {
            errors.push(ValidationIssue {
                field: "fast_discovery",
                messages: vec![
                    "cannot be used with strategy genetic (use heuristics_seeds without fast_discovery for seeded GA)"
                        .to_string(),
                ],
            });
        }
    }

    let strategy = parse_strategy(request.strategy.as_ref());
    if strategy == OptimizerStrategy::LinearEval {
        if request.chain.as_ref().is_some_and(|c| c.enabled) {
            errors.push(ValidationIssue {
                field: "chain",
                messages: vec![
                    "chain grind is not supported with strategy linear_eval (expected hull damage only)"
                        .to_string(),
                ],
            });
        }
        if request.heuristics_only == Some(true) {
            errors.push(ValidationIssue {
                field: "heuristics_only",
                messages: vec![
                    "heuristics_only is not supported with strategy linear_eval (no Monte Carlo)"
                        .to_string(),
                ],
            });
        }
    }

    if errors.is_empty() {
        return Ok(());
    }

    Err(OptimizePayloadError::Validation(ValidationErrorResponse {
        status: "error",
        message: "Validation failed",
        errors,
    }))
}

fn validate_optimize_constraints(request: &OptimizeRequest, errors: &mut Vec<ValidationIssue>) {
    let Some(dto) = request.constraints.as_ref() else {
        return;
    };

    let mut check_list = |field: &'static str, v: &[String]| {
        if v.len() > MAX_OPTIMIZE_CONSTRAINT_LIST_LEN {
            errors.push(ValidationIssue {
                field,
                messages: vec![format!(
                    "at most {MAX_OPTIMIZE_CONSTRAINT_LIST_LEN} entries"
                )],
            });
        }
    };

    check_list("constraints.must_include", &dto.must_include);
    check_list("constraints.exclude", &dto.exclude);
    check_list("constraints.bridge_must_include", &dto.bridge_must_include);
    check_list(
        "constraints.below_decks_must_include",
        &dto.below_decks_must_include,
    );

    if dto.groups.len() > MAX_OPTIMIZE_CONSTRAINT_GROUPS {
        errors.push(ValidationIssue {
            field: "constraints.groups",
            messages: vec![format!("at most {MAX_OPTIMIZE_CONSTRAINT_GROUPS} groups")],
        });
    }

    for (gi, g) in dto.groups.iter().enumerate() {
        let field = "constraints.groups";
        if g.officers.len() > MAX_OPTIMIZE_GROUP_OFFICERS {
            errors.push(ValidationIssue {
                field,
                messages: vec![format!(
                    "group {gi}: at most {MAX_OPTIMIZE_GROUP_OFFICERS} officers"
                )],
            });
        }
        if g.min_count == 0 {
            errors.push(ValidationIssue {
                field,
                messages: vec![format!("group {gi}: min_count must be at least 1")],
            });
        }
        let usable = g.officers.iter().filter(|s| !s.trim().is_empty()).count();
        if (g.min_count as usize) > usable {
            errors.push(ValidationIssue {
                field,
                messages: vec![format!(
                    "group {gi}: min_count cannot exceed non-empty officer names in group"
                )],
            });
        }
    }

    let mut exclude_n: HashSet<String> = HashSet::new();
    for s in &dto.exclude {
        let n = normalize_officer_name(s);
        if !n.is_empty() {
            exclude_n.insert(n);
        }
    }

    let mut must_n: HashSet<String> = HashSet::new();
    for s in &dto.must_include {
        let n = normalize_officer_name(s);
        if !n.is_empty() {
            must_n.insert(n);
        }
    }

    for n in &must_n {
        if exclude_n.contains(n) {
            errors.push(ValidationIssue {
                field: "constraints",
                messages: vec![
                    "must_include and exclude both reference the same officer".to_string()
                ],
            });
            break;
        }
    }

    if let Some(ref cap_raw) = dto.captain_must_be {
        for alt in parse_captain_must_be_tokens(cap_raw) {
            let n = normalize_officer_name(&alt);
            if !n.is_empty() && exclude_n.contains(&n) {
                errors.push(ValidationIssue {
                    field: "constraints.captain_must_be",
                    messages: vec![
                        "captain_must_be cannot list an officer who is also in exclude".to_string(),
                    ],
                });
                break;
            }
        }
    }

    for s in &dto.bridge_must_include {
        let n = normalize_officer_name(s);
        if !n.is_empty() && exclude_n.contains(&n) {
            errors.push(ValidationIssue {
                field: "constraints.bridge_must_include",
                messages: vec!["bridge_must_include cannot include an excluded officer".to_string()],
            });
            break;
        }
    }

    for s in &dto.below_decks_must_include {
        let n = normalize_officer_name(s);
        if !n.is_empty() && exclude_n.contains(&n) {
            errors.push(ValidationIssue {
                field: "constraints.below_decks_must_include",
                messages: vec![
                    "below_decks_must_include cannot include an excluded officer".to_string(),
                ],
            });
            break;
        }
    }

    for (gi, g) in dto.groups.iter().enumerate() {
        let available = g
            .officers
            .iter()
            .filter(|s| !s.trim().is_empty())
            .filter(|s| !exclude_n.contains(&normalize_officer_name(s)))
            .count();
        if (g.min_count as usize) > available {
            errors.push(ValidationIssue {
                field: "constraints.groups",
                messages: vec![format!(
                    "group {gi}: min_count exceeds officers not in exclude"
                )],
            });
        }
    }
}

/// Builds optimizer constraints after validation. Returns `None` when unset or all-empty.
pub fn build_crew_search_constraints(request: &OptimizeRequest) -> Option<CrewSearchConstraints> {
    let dto = request.constraints.as_ref()?;

    let trim_vec = |v: &[String]| -> Vec<String> {
        v.iter()
            .filter_map(|s| {
                let t = s.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_string())
                }
            })
            .collect()
    };

    let groups: Vec<OfficerGroupConstraint> = dto
        .groups
        .iter()
        .map(|g| OfficerGroupConstraint {
            officers: trim_vec(&g.officers),
            min_count: g.min_count,
        })
        .collect();

    let c = CrewSearchConstraints {
        must_include: trim_vec(&dto.must_include),
        exclude: trim_vec(&dto.exclude),
        groups,
        captain_must_be: dto
            .captain_must_be
            .as_ref()
            .map(|s| parse_captain_must_be_tokens(s))
            .unwrap_or_default(),
        bridge_must_include: trim_vec(&dto.bridge_must_include),
        below_decks_must_include: trim_vec(&dto.below_decks_must_include),
    };

    if c.is_empty() {
        None
    } else {
        Some(c)
    }
}

pub fn parse_below_decks_strategy(s: Option<&String>) -> BelowDecksStrategy {
    match s {
        Some(v) if v.trim().eq_ignore_ascii_case("exploration") => BelowDecksStrategy::Exploration,
        _ => BelowDecksStrategy::Ordered,
    }
}

pub fn parse_strategy(s: Option<&String>) -> OptimizerStrategy {
    match s {
        Some(v) if v.trim().eq_ignore_ascii_case("genetic") => OptimizerStrategy::Genetic,
        Some(v) if v.trim().eq_ignore_ascii_case("tiered") => OptimizerStrategy::Tiered,
        Some(v) if v.trim().eq_ignore_ascii_case("linear_eval") => OptimizerStrategy::LinearEval,
        Some(v) if v.trim().eq_ignore_ascii_case("random_stratified") => {
            OptimizerStrategy::RandomStratified
        }
        Some(v) if v.trim().eq_ignore_ascii_case("portfolio") => OptimizerStrategy::Portfolio,
        _ => OptimizerStrategy::Exhaustive,
    }
}

fn is_supported_strategy_name(strategy: &str) -> bool {
    matches!(
        strategy.trim().to_ascii_lowercase().as_str(),
        "exhaustive" | "genetic" | "tiered" | "linear_eval" | "random_stratified" | "portfolio"
    )
}

/// Parsed `GET /api/optimize/estimate` query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptimizeEstimateQuery {
    pub ship: String,
    pub hostile: String,
    pub sims: u32,
    pub max_candidates: Option<u32>,
    pub below_decks_pool_mode: crate::data::heuristics::BelowDecksPoolMode,
    pub ship_tier: Option<u32>,
    pub ship_level: Option<u32>,
    pub below_decks_slots: Option<u32>,
    /// Consecutive kills per trial when the client intends a chain-grind run (`chain.kills_target`
    /// on the optimize body). `None` = a single fight per trial, which is what the cost estimate
    /// assumes by default. Clamped to `1..=`[`MAX_CHAIN_KILLS_TARGET`] like the request body.
    pub chain_kills_target: Option<u32>,
    /// Optional optimizer strategy name (`portfolio`, `tiered`, `exhaustive`, `genetic`,
    /// `linear_eval`, `random_stratified`) so multi-fidelity lanes report accurate trial costs.
    /// Absent or unrecognized values preserve the legacy exhaustive upper-bound estimate.
    pub strategy: Option<OptimizerStrategy>,
    /// Optional explicit engagement type override (snake_case `EnemyType`; `"auto"` or unset infers).
    pub enemy_type: Option<String>,
    /// When `true`, enables additive Wave Defense engagement context (`waves`).
    pub wave_defense: bool,
}

/// Parses the query string for optimize estimate: ship, hostile, sims, optional max_candidates,
/// optional `below_decks_pool_mode`, ship_tier, ship_level, below_decks_slots, chain_kills_target,
/// strategy, enemy_type, wave_defense.
pub fn parse_optimize_estimate_query(
    query: &str,
) -> Result<OptimizeEstimateQuery, OptimizePayloadError> {
    let mut ship = String::new();
    let mut hostile = String::new();
    let mut sims = DEFAULT_SIMS;
    let mut max_candidates: Option<u32> = None;
    let mut below_decks_pool_mode: Option<String> = None;
    let mut ship_tier: Option<u32> = None;
    let mut ship_level: Option<u32> = None;
    let mut below_decks_slots: Option<u32> = None;
    let mut chain_kills_target: Option<u32> = None;
    let mut strategy: Option<OptimizerStrategy> = None;
    let mut enemy_type: Option<String> = None;
    let mut wave_defense = false;
    for pair in query.split('&') {
        if let Some((key, value)) = pair.split_once('=') {
            let key = key.trim();
            let value = value.trim();
            match key {
                "ship" => ship = value.to_string(),
                "hostile" => hostile = value.to_string(),
                "sims" => sims = value.parse().unwrap_or(DEFAULT_SIMS),
                "max_candidates" => max_candidates = value.parse().ok(),
                "below_decks_pool_mode" => {
                    below_decks_pool_mode = Some(value.to_string());
                }
                "prioritize_below_decks_ability" => {
                    return Err(OptimizePayloadError::Validation(ValidationErrorResponse {
                        status: "error",
                        message: "Validation failed",
                        errors: vec![ValidationIssue {
                            field: "prioritize_below_decks_ability",
                            messages: vec![format!(
                                "{REMOVED_PRIORITIZE_BELOW_DECKS_MSG} (query: below_decks_pool_mode=relaxed)"
                            )],
                        }],
                    }));
                }
                "ship_tier" => ship_tier = value.parse().ok(),
                "ship_level" => ship_level = value.parse().ok(),
                "below_decks_slots" => below_decks_slots = value.parse().ok(),
                "chain_kills_target" => {
                    chain_kills_target = value
                        .parse::<u32>()
                        .ok()
                        .map(|kt| kt.clamp(1, MAX_CHAIN_KILLS_TARGET));
                }
                "strategy" => {
                    if is_supported_strategy_name(value) {
                        let owned = value.to_string();
                        strategy = Some(parse_strategy(Some(&owned)));
                    }
                }
                "enemy_type" => {
                    if !value.is_empty() {
                        enemy_type = Some(value.to_string());
                    }
                }
                "wave_defense" => {
                    wave_defense = value.eq_ignore_ascii_case("true") || value == "1";
                }
                _ => {}
            }
        }
    }
    if let Err(msg) =
        crate::data::officer_eligibility::parse_optional_enemy_type(enemy_type.as_deref())
    {
        return Err(OptimizePayloadError::Validation(ValidationErrorResponse {
            status: "error",
            message: "Validation failed",
            errors: vec![ValidationIssue {
                field: "enemy_type",
                messages: vec![msg],
            }],
        }));
    }
    let mode = below_decks_pool_mode
        .as_deref()
        .and_then(crate::data::heuristics::BelowDecksPoolMode::parse_api_str)
        .unwrap_or(crate::data::heuristics::BelowDecksPoolMode::Strict);
    Ok(OptimizeEstimateQuery {
        ship,
        hostile,
        sims,
        max_candidates,
        below_decks_pool_mode: mode,
        ship_tier,
        ship_level,
        below_decks_slots,
        chain_kills_target,
        strategy,
        enemy_type,
        wave_defense,
    })
}

#[cfg(test)]
mod below_decks_relax_tests {
    use super::{
        below_decks_pool_mode_resolved, relax_below_decks_combat_strictness, OptimizeRequest,
    };
    use crate::data::heuristics::BelowDecksPoolMode;

    fn req_from_json(s: &str) -> OptimizeRequest {
        serde_json::from_str(s).expect("json")
    }

    #[test]
    fn strict_when_pool_mode_absent() {
        let r = req_from_json(r#"{"ship":"s","hostile":"h"}"#);
        assert!(!relax_below_decks_combat_strictness(&r));
        assert_eq!(
            below_decks_pool_mode_resolved(&r),
            BelowDecksPoolMode::Strict
        );
    }

    #[test]
    fn relax_when_pool_mode_relaxed() {
        let r = req_from_json(r#"{"ship":"s","hostile":"h","below_decks_pool_mode":"relaxed"}"#);
        assert!(relax_below_decks_combat_strictness(&r));
        assert_eq!(
            below_decks_pool_mode_resolved(&r),
            BelowDecksPoolMode::Relaxed
        );
    }

    #[test]
    fn pool_mode_scored_resolves() {
        let r = req_from_json(r#"{"ship":"s","hostile":"h","below_decks_pool_mode":"scored"}"#);
        assert_eq!(
            below_decks_pool_mode_resolved(&r),
            BelowDecksPoolMode::Scored
        );
        assert!(!relax_below_decks_combat_strictness(&r));
    }

    #[test]
    fn pool_mode_unknown_value_falls_back_to_strict() {
        let r = req_from_json(r#"{"ship":"s","hostile":"h","below_decks_pool_mode":"unknown"}"#);
        assert_eq!(
            below_decks_pool_mode_resolved(&r),
            BelowDecksPoolMode::Strict
        );
    }
}

#[cfg(test)]
mod parse_optimize_body_tests {
    use super::{parse_optimize_estimate_query, parse_optimize_request_body, OptimizePayloadError};

    #[test]
    fn rejects_removed_prioritize_in_json_body() {
        let err = parse_optimize_request_body(
            r#"{"ship":"s","hostile":"h","prioritize_below_decks_ability":false}"#,
        )
        .unwrap_err();
        match err {
            OptimizePayloadError::Validation(v) => {
                assert!(v
                    .errors
                    .iter()
                    .any(|e| e.field == "prioritize_below_decks_ability"));
            }
            other => panic!("expected validation, got {other:?}"),
        }
    }

    #[test]
    fn rejects_removed_prioritize_in_estimate_query() {
        let err =
            parse_optimize_estimate_query("ship=s&hostile=h&prioritize_below_decks_ability=false")
                .unwrap_err();
        match err {
            OptimizePayloadError::Validation(v) => {
                assert!(v
                    .errors
                    .iter()
                    .any(|e| e.field == "prioritize_below_decks_ability"));
            }
            other => panic!("expected validation, got {other:?}"),
        }
    }

    #[test]
    fn estimate_query_pool_mode_relaxed() {
        use crate::data::heuristics::BelowDecksPoolMode;
        let q = parse_optimize_estimate_query("ship=s&hostile=h&below_decks_pool_mode=relaxed")
            .expect("parse");
        assert_eq!(q.below_decks_pool_mode, BelowDecksPoolMode::Relaxed);
    }

    #[test]
    fn estimate_query_pool_mode_scored() {
        use crate::data::heuristics::BelowDecksPoolMode;
        let q = parse_optimize_estimate_query("ship=s&hostile=h&below_decks_pool_mode=scored")
            .expect("parse");
        assert_eq!(q.below_decks_pool_mode, BelowDecksPoolMode::Scored);
    }

    #[test]
    fn estimate_query_pool_mode_strict_default_when_absent() {
        use crate::data::heuristics::BelowDecksPoolMode;
        let q = parse_optimize_estimate_query("ship=s&hostile=h").expect("parse");
        assert_eq!(q.below_decks_pool_mode, BelowDecksPoolMode::Strict);
    }

    #[test]
    fn estimate_query_pool_mode_unknown_falls_back_to_strict() {
        use crate::data::heuristics::BelowDecksPoolMode;
        let q = parse_optimize_estimate_query("ship=s&hostile=h&below_decks_pool_mode=garbage")
            .expect("parse");
        assert_eq!(q.below_decks_pool_mode, BelowDecksPoolMode::Strict);
    }

    #[test]
    fn estimate_query_chain_kills_target_absent_by_default() {
        let q = parse_optimize_estimate_query("ship=s&hostile=h").expect("parse");
        assert_eq!(q.chain_kills_target, None);
    }

    #[test]
    fn estimate_query_chain_kills_target_parses() {
        let q =
            parse_optimize_estimate_query("ship=s&hostile=h&chain_kills_target=7").expect("parse");
        assert_eq!(q.chain_kills_target, Some(7));
    }

    #[test]
    fn estimate_query_chain_kills_target_clamps_to_the_request_body_bounds() {
        use super::MAX_CHAIN_KILLS_TARGET;
        let over = parse_optimize_estimate_query("ship=s&hostile=h&chain_kills_target=9999")
            .expect("parse");
        assert_eq!(over.chain_kills_target, Some(MAX_CHAIN_KILLS_TARGET));
        let under =
            parse_optimize_estimate_query("ship=s&hostile=h&chain_kills_target=0").expect("parse");
        assert_eq!(under.chain_kills_target, Some(1));
    }

    #[test]
    fn estimate_query_chain_kills_target_ignores_garbage() {
        let q = parse_optimize_estimate_query("ship=s&hostile=h&chain_kills_target=lots")
            .expect("parse");
        assert_eq!(q.chain_kills_target, None);
    }

    #[test]
    fn estimate_query_strategy_parses_known_and_ignores_unknown() {
        use crate::optimizer::OptimizerStrategy;
        let p =
            parse_optimize_estimate_query("ship=s&hostile=h&strategy=portfolio").expect("parse");
        assert_eq!(p.strategy, Some(OptimizerStrategy::Portfolio));
        let t = parse_optimize_estimate_query("ship=s&hostile=h&strategy=tiered").expect("parse");
        assert_eq!(t.strategy, Some(OptimizerStrategy::Tiered));
        let u = parse_optimize_estimate_query("ship=s&hostile=h&strategy=bogus").expect("parse");
        assert_eq!(u.strategy, None);
    }
}

#[cfg(test)]
mod search_effort_tests {
    use super::{validate_request, OptimizeRequest};
    use crate::data::data_registry::DataRegistry;

    #[test]
    fn objective_history_separates_goals_and_preserves_legacy_keys() {
        let mut request: OptimizeRequest =
            serde_json::from_str(r#"{"ship":"s","hostile":"h","optimize_cache_key":" legacy "}"#)
                .unwrap();
        assert_eq!(request.history_key().as_deref(), Some("legacy"));
        request.objective = crate::optimizer::OptimizationObjective::RoundOne;
        let round_one = request.history_key();
        request.objective = crate::optimizer::OptimizationObjective::WinRate;
        assert_ne!(request.history_key(), round_one);
        request.optimize_cache_key = Some("x".repeat(super::MAX_OPTIMIZE_CACHE_KEY_BYTES));
        assert!(super::validate_optimize_cache_key(
            &request.history_key().unwrap()
        ));
    }

    fn issues_for(effort: &str) -> Vec<&'static str> {
        let registry = DataRegistry::load().expect("registry loads");
        let request: OptimizeRequest = serde_json::from_str(&format!(
            r#"{{"ship":"uss_saladin","hostile":"2918121098","strategy":"portfolio","search_effort":"{effort}"}}"#
        ))
        .expect("json");
        match validate_request(&registry, &request, 100) {
            Ok(()) => Vec::new(),
            Err(super::OptimizePayloadError::Validation(e)) => {
                e.errors.iter().map(|i| i.field).collect()
            }
            Err(other) => panic!("unexpected error {other:?}"),
        }
    }

    #[test]
    fn search_effort_accepts_standard_and_deep_only() {
        assert!(!issues_for("standard").contains(&"search_effort"));
        assert!(!issues_for("deep").contains(&"search_effort"));
        assert!(issues_for("turbo").contains(&"search_effort"));
        assert!(issues_for("Deep").contains(&"search_effort"));
    }

    #[test]
    fn search_effort_is_optional() {
        let request: OptimizeRequest =
            serde_json::from_str(r#"{"ship":"s","hostile":"h"}"#).expect("json");
        assert!(request.search_effort.is_none());
    }
}
