//! Officer eligibility matrix: per-ability, per-scenario combat verdicts sourced from the
//! community cheat-sheet (`data/upstream/cheat-sheet/raw-officers-*.csv`), normalized by
//! `cargo run --bin import_officer_eligibility` into [`DEFAULT_ELIGIBILITY_MATRIX_PATH`].
//!
//! The matrix is keyed by **upstream ability id** ([`crate::data::officer::OfficerAbility::ability_id`],
//! == the CSV's `AbilityID`). Each ability carries a verdict per combat scenario:
//!
//! - [`EligibilityVerdict::Works`] (`✅`) — ability functions against that target.
//! - [`EligibilityVerdict::Conditional`] (`✴️`) — functions only if in-combat conditions are met
//!   (morale up, target burning, …). The combat engine already resolves these dynamically, so
//!   eligibility treats them as *eligible*; they only drive interpretability.
//! - [`EligibilityVerdict::DoesNotWork`] (`➖`) — does nothing against that target (non-combat/loot,
//!   PvP-only, anti-armada vs non-armada, …). This is the signal the optimizer hard-filters on.
//!
//! Two consumers: [`is_eligible_for_optimization`] (hard pool filter, all seats) and
//! [`seat_best_verdict`] (simulate interpretability).
//!
//! An ability with no matrix row (officers newer than the cheat sheet) gets a verdict derived from
//! its own canonical conditions, see [`derived_verdict_for_tags`]. Below-decks seats without any
//! matrix row also keep the legacy heuristic in [`crate::data::heuristics`].

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::combat::effect_spec_compile::compile_condition;
use crate::combat::types::{CombatGameContext, EnemyType, EnemyTypes, OpponentKind, ShipType};
use crate::combat::AbilityCondition;
use crate::data::hostile::HostileRecord;
use crate::data::officer::{Officer, OfficerAbility};
use crate::lcars::{lcars_condition_to_spec, map_canonical_condition_token, LcarsCondition};

pub const DEFAULT_ELIGIBILITY_MATRIX_PATH: &str = "data/officers/eligibility_matrix.json";

/// Whether an ability functions against a given target category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum EligibilityVerdict {
    /// `✅` — works.
    Works,
    /// `✴️` — works only if in-combat conditions are met.
    Conditional,
    /// `➖` — does not work against this target.
    DoesNotWork,
}

impl EligibilityVerdict {
    /// Higher = more functional. Used to pick the best verdict across a seat's abilities.
    fn rank(self) -> u8 {
        match self {
            EligibilityVerdict::Works => 2,
            EligibilityVerdict::Conditional => 1,
            EligibilityVerdict::DoesNotWork => 0,
        }
    }
}

/// One scenario cell: the verdict plus the cheat-sheet's reason text (the gating condition for
/// `✴️`, or the non-combat modifier name for `➖`).
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ScenarioVerdict {
    pub verdict: EligibilityVerdict,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Eligibility for one officer ability across all scenarios.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AbilityEligibility {
    pub ability_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_officer_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_officer_id: Option<String>,
    /// `CM` | `OA` | `BDA` (cheat-sheet ability type), kept for debugging/coverage reports.
    pub ability_type: String,
    /// `captain` | `officer` | `below_decks` (our slot vocabulary; mapped from `ability_type`).
    pub slot: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conditional_reason: Option<String>,
    /// Keyed by [`EligibilityScenario::as_key`] (12 combat scenarios + `loot` + `utility`).
    pub scenarios: BTreeMap<String, ScenarioVerdict>,
}

/// The full matrix as loaded from `eligibility_matrix.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, schemars::JsonSchema)]
pub struct EligibilityMatrix {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub imported_at: Option<String>,
    #[serde(default)]
    pub abilities: BTreeMap<String, AbilityEligibility>,
}

impl EligibilityMatrix {
    pub fn ability(&self, ability_id: &str) -> Option<&AbilityEligibility> {
        self.abilities.get(ability_id)
    }

    pub fn scenario_verdict(
        &self,
        ability_id: &str,
        scenario: EligibilityScenario,
    ) -> Option<&ScenarioVerdict> {
        self.abilities
            .get(ability_id)
            .and_then(|a| a.scenarios.get(scenario.as_key()))
    }
}

/// The 14 cheat-sheet columns: the 12 combat [`EnemyType`] scenarios plus `Loot` and `Utility`
/// (which are informational only — not real combat targets).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EligibilityScenario {
    PvpSpace,
    PvpStation,
    RedMovingSpace,
    Waves,
    MissionBosses,
    QTrial,
    SoloArmadas,
    GroupArmadas,
    Assaults,
    InvadingEntities,
    OutpostArmadas,
    OutpostRetaliationAttackers,
    Loot,
    Utility,
}

impl EligibilityScenario {
    pub const ALL: [EligibilityScenario; 14] = [
        EligibilityScenario::PvpSpace,
        EligibilityScenario::PvpStation,
        EligibilityScenario::RedMovingSpace,
        EligibilityScenario::Waves,
        EligibilityScenario::MissionBosses,
        EligibilityScenario::QTrial,
        EligibilityScenario::SoloArmadas,
        EligibilityScenario::GroupArmadas,
        EligibilityScenario::Assaults,
        EligibilityScenario::InvadingEntities,
        EligibilityScenario::OutpostArmadas,
        EligibilityScenario::OutpostRetaliationAttackers,
        EligibilityScenario::Loot,
        EligibilityScenario::Utility,
    ];

    /// JSON key used in [`AbilityEligibility::scenarios`]. The 12 combat keys match
    /// [`EnemyType`]'s `snake_case` serialization.
    pub fn as_key(self) -> &'static str {
        match self {
            EligibilityScenario::PvpSpace => "pvp_space",
            EligibilityScenario::PvpStation => "pvp_station",
            EligibilityScenario::RedMovingSpace => "red_moving_space",
            EligibilityScenario::Waves => "waves",
            EligibilityScenario::MissionBosses => "mission_bosses",
            EligibilityScenario::QTrial => "q_trial",
            EligibilityScenario::SoloArmadas => "solo_armadas",
            EligibilityScenario::GroupArmadas => "group_armadas",
            EligibilityScenario::Assaults => "assaults",
            EligibilityScenario::InvadingEntities => "invading_entities",
            EligibilityScenario::OutpostArmadas => "outpost_armadas",
            EligibilityScenario::OutpostRetaliationAttackers => "outpost_retaliation_attackers",
            EligibilityScenario::Loot => "loot",
            EligibilityScenario::Utility => "utility",
        }
    }

    /// Cheat-sheet CSV column header (paired `_Reason` column adds the suffix).
    pub fn csv_tag_column(self) -> &'static str {
        match self {
            EligibilityScenario::PvpSpace => "Tag_PvPinSpace",
            EligibilityScenario::PvpStation => "Tag_PvPStation",
            EligibilityScenario::RedMovingSpace => "Tag_NonArmadaHostiles",
            EligibilityScenario::Waves => "Tag_WaveDefense",
            EligibilityScenario::MissionBosses => "Tag_MissionBosses",
            EligibilityScenario::QTrial => "Tag_QTrial",
            EligibilityScenario::SoloArmadas => "Tag_SoloArmadas",
            EligibilityScenario::GroupArmadas => "Tag_GroupArmadas",
            EligibilityScenario::Assaults => "Tag_Assaults",
            EligibilityScenario::InvadingEntities => "Tag_InvadingEntities",
            EligibilityScenario::OutpostArmadas => "Tag_OutpostArmadas",
            EligibilityScenario::OutpostRetaliationAttackers => "Tag_OutpostRetaliators",
            EligibilityScenario::Loot => "Tag_Loot",
            EligibilityScenario::Utility => "Tag_Utility",
        }
    }

    /// Map a combat [`EnemyType`] to its scenario column. Exhaustive on purpose: adding an
    /// `EnemyType` variant must force an update here.
    pub fn from_enemy_type(et: EnemyType) -> EligibilityScenario {
        match et {
            EnemyType::PvpSpace => EligibilityScenario::PvpSpace,
            EnemyType::PvpStation => EligibilityScenario::PvpStation,
            EnemyType::RedMovingSpace => EligibilityScenario::RedMovingSpace,
            EnemyType::Waves => EligibilityScenario::Waves,
            EnemyType::MissionBosses => EligibilityScenario::MissionBosses,
            EnemyType::QTrial => EligibilityScenario::QTrial,
            EnemyType::GroupArmadas => EligibilityScenario::GroupArmadas,
            EnemyType::SoloArmadas => EligibilityScenario::SoloArmadas,
            EnemyType::InvadingEntities => EligibilityScenario::InvadingEntities,
            EnemyType::Assaults => EligibilityScenario::Assaults,
            EnemyType::OutpostArmadas => EligibilityScenario::OutpostArmadas,
            EnemyType::OutpostRetaliationAttackers => {
                EligibilityScenario::OutpostRetaliationAttackers
            }
        }
    }
}

/// Parse a cheat-sheet cell glyph into a verdict. Handles the multi-codepoint `✴️`
/// (U+2734 U+FE0F) and a bare U+2734. Returns `None` for empty/unrecognized cells.
pub fn verdict_from_glyph(cell: &str) -> Option<EligibilityVerdict> {
    let t = cell.trim();
    if t.is_empty() {
        return None;
    }
    if t.contains('\u{2705}') {
        Some(EligibilityVerdict::Works)
    } else if t.contains('\u{2734}') {
        Some(EligibilityVerdict::Conditional)
    } else if t.contains('\u{2796}') {
        Some(EligibilityVerdict::DoesNotWork)
    } else {
        None
    }
}

/// Load the eligibility matrix from JSON. Returns `None` (with a warning) on a missing or
/// malformed file — the feature degrades gracefully to the legacy heuristics.
pub fn load_eligibility_matrix<P: AsRef<Path>>(path: P) -> Option<EligibilityMatrix> {
    let path = path.as_ref();
    let raw = fs::read_to_string(path).ok()?;
    match serde_json::from_str::<EligibilityMatrix>(&raw) {
        Ok(matrix) => Some(matrix),
        Err(e) => {
            eprintln!(
                "warning: failed to parse eligibility matrix at {}: {e}",
                path.display()
            );
            None
        }
    }
}

/// Best (most functional) verdict across all of `officer`'s abilities in `slot`, for `enemy`,
/// with the reason string that produced it. `Works` > `Conditional` > `DoesNotWork`.
///
/// Returns `None` when the matrix has no entry for any of the slot's abilities — a coverage gap
/// the caller should resolve via the legacy heuristic. Abilities with no `ability_id` or no
/// matrix row are skipped (a missing row never makes a seat ineligible on its own).
pub fn seat_best_verdict(
    matrix: &EligibilityMatrix,
    officer: &Officer,
    slot: &str,
    enemy: EnemyType,
) -> Option<(EligibilityVerdict, Option<String>)> {
    seat_best_verdict_for_tags(matrix, officer, slot, &[enemy])
}

/// Best (most functional) verdict across all of `officer`'s abilities in `slot` across ANY
/// active engagement tag in `enemies` (`Works` > `Conditional` > `DoesNotWork`).
///
/// Used for additive engagements such as `[RedMovingSpace, Waves]` or `[GroupArmadas, Waves]`
/// so neither wave-only officers nor armada/hostile officers are pruned by single-tag lookup.
/// Abilities without a matrix row contribute [`derived_verdict_for_tags`].
pub fn seat_best_verdict_for_tags(
    matrix: &EligibilityMatrix,
    officer: &Officer,
    slot: &str,
    enemies: &[EnemyType],
) -> Option<(EligibilityVerdict, Option<String>)> {
    best_verdict(
        matrix_seat_verdict(matrix, officer, slot, enemies),
        derived_seat_verdict(Some(matrix), officer, slot, enemies),
    )
}

fn active_tags(enemies: &[EnemyType]) -> &[EnemyType] {
    if enemies.is_empty() {
        &[EnemyType::RedMovingSpace]
    } else {
        enemies
    }
}

type SeatVerdict = Option<(EligibilityVerdict, Option<String>)>;

/// Keeps `a` on equal rank.
fn best_verdict(a: SeatVerdict, b: SeatVerdict) -> SeatVerdict {
    match (a, b) {
        (Some(a), Some(b)) => Some(if b.0.rank() > a.0.rank() { b } else { a }),
        (a, b) => a.or(b),
    }
}

fn seat_abilities<'a>(
    officer: &'a Officer,
    slot: &'a str,
) -> impl Iterator<Item = (&'a str, &'a OfficerAbility)> {
    officer
        .abilities
        .iter()
        .filter(move |a| a.slot.eq_ignore_ascii_case(slot))
        .filter_map(|a| Some((a.ability_id.as_deref()?, a)))
}

fn matrix_seat_verdict(
    matrix: &EligibilityMatrix,
    officer: &Officer,
    slot: &str,
    enemies: &[EnemyType],
) -> SeatVerdict {
    let mut best = None;
    for (id, _) in seat_abilities(officer, slot) {
        for &enemy in active_tags(enemies) {
            let scenario = EligibilityScenario::from_enemy_type(enemy);
            if let Some(sv) = matrix.scenario_verdict(id, scenario) {
                best = best_verdict(best, Some((sv.verdict, sv.reason.clone())));
            }
        }
    }
    best
}

fn derived_seat_verdict(
    matrix: Option<&EligibilityMatrix>,
    officer: &Officer,
    slot: &str,
    enemies: &[EnemyType],
) -> SeatVerdict {
    seat_abilities(officer, slot)
        .filter(|(id, _)| matrix.is_none_or(|m| m.ability(id).is_none()))
        .fold(None, |best, (_, ability)| {
            let sv = derived_verdict_for_tags(ability, enemies);
            best_verdict(best, Some((sv.verdict, sv.reason)))
        })
}

/// What an engagement fixes before any fight starts. `None` means the tags alone do not fix it.
struct ScenarioFacts {
    opponent: OpponentKind,
    engagement: EnemyTypes,
    attacker_is_defending: Option<bool>,
}

impl ScenarioFacts {
    fn from_tags(enemies: &[EnemyType]) -> Self {
        let engagement = EnemyTypes::new(active_tags(enemies).to_vec());
        let opponent = if engagement.contains(EnemyType::PvpStation) {
            OpponentKind::PlayerStation
        } else if engagement.contains(EnemyType::PvpSpace) {
            OpponentKind::PlayerShip
        } else {
            OpponentKind::NpcHostile
        };
        // Retaliators attack the ship that holds the outpost; other fights leave the role open.
        let attacker_is_defending = engagement
            .contains(EnemyType::OutpostRetaliationAttackers)
            .then_some(true);
        Self {
            opponent,
            engagement,
            attacker_is_defending,
        }
    }

    fn is_armada(&self) -> bool {
        [
            EnemyType::GroupArmadas,
            EnemyType::SoloArmadas,
            EnemyType::OutpostArmadas,
        ]
        .into_iter()
        .any(|tag| self.engagement.contains(tag))
    }

    /// Three-valued evaluation of a compiled condition tree: `Some(true)` / `Some(false)` hold for
    /// every fight of this engagement, `None` depends on the target, ship, crew or combat state.
    fn evaluate(&self, condition: &AbilityCondition) -> Option<bool> {
        use AbilityCondition as C;
        let pvp = self.opponent.is_player();
        match condition {
            C::LiteralBool(v) => Some(*v),
            C::DefenderIsNpcHostile => Some(!pvp),
            C::DefenderIsPlayerShip => Some(pvp),
            C::EngagementIncludes(tag) => Some(self.engagement.contains(*tag)),
            C::DefenderShipTypeIs(ShipType::Armada) => Some(self.is_armada()),
            C::DefenderShipTypeIs(_) if self.is_armada() => Some(false),
            C::DefenderHostileTagsAllPresent { .. } if pvp => Some(false),
            C::CombatBattleTypeAny(allowed) => {
                let id_in = |context| {
                    derive_combat_battle_type_id(self.opponent, &self.engagement, context)
                        .is_some_and(|id| allowed.contains(&id))
                };
                // Only player-ship fights change battle type with the (unfixed) game context.
                let open = id_in(CombatGameContext::OpenSpace);
                (open == id_in(CombatGameContext::MiningNode)).then_some(open)
            }
            C::AttackerIsDefending => self.attacker_is_defending,
            C::AttackerIsAttacking => self.attacker_is_defending.map(|d| !d),
            C::Not(inner) => self.evaluate(inner).map(|v| !v),
            C::And(parts) => kleene_and(parts.iter().map(|p| self.evaluate(p))),
            C::Or(parts) => {
                kleene_and(parts.iter().map(|p| self.evaluate(p).map(|v| !v))).map(|v| !v)
            }
            _ => None,
        }
    }
}

fn kleene_and(values: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let mut result = Some(true);
    for value in values {
        match value {
            Some(false) => return Some(false),
            None => result = None,
            Some(true) => {}
        }
    }
    result
}

fn compile_lcars(condition: &LcarsCondition) -> Option<AbilityCondition> {
    compile_condition(&lcars_condition_to_spec(condition).ok()?).ok()
}

/// `battle_types=[2, 5, 6]` from canonical ability attributes.
fn attribute_battle_types(attributes: &str) -> Option<Vec<u32>> {
    let (_, after) = attributes.split_once("battle_types=")?;
    let (list, _) = after.trim_start().strip_prefix('[')?.split_once(']')?;
    list.split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(|t| t.parse().ok())
        .collect()
}

fn attribute_game_context(attributes: &str) -> Option<CombatGameContext> {
    attributes.split(',').find_map(|part| {
        let (key, value) = part.split_once('=')?;
        (key.trim() == "game_context").then(|| CombatGameContext::from_data_slug(value.trim()))?
    })
}

/// Evaluate one canonical condition token. Tokens that only gate on the target's faction or level,
/// hull health, or anything the simulator does not map, stay undecided (never excluding).
fn evaluate_token(facts: &ScenarioFacts, ability: &OfficerAbility, token: &str) -> Option<bool> {
    let attributes = ability.attributes.as_deref().unwrap_or_default();
    let compiled = |token| {
        map_canonical_condition_token(token)
            .as_ref()
            .and_then(compile_lcars)
    };
    match token.trim() {
        t @ ("CombatBattleType" | "CombatBattleTypeOrPolaronSquadron") => {
            let battle = AbilityCondition::CombatBattleTypeAny(attribute_battle_types(attributes)?);
            let condition = if t == "CombatBattleTypeOrPolaronSquadron" {
                AbilityCondition::Or(vec![battle, compiled("EnemyPolaronSquadron")?])
            } else {
                battle
            };
            facts.evaluate(&condition)
        }
        // The overworld context is chosen per request, not fixed by the engagement; only a player
        // opponent can be met on a node, so NPC engagements stay open too.
        "CombatGameContext" => {
            attribute_game_context(attributes)?;
            None
        }
        t => facts.evaluate(&compiled(t)?),
    }
}

/// Verdict derived from an ability's own canonical conditions, evaluated jointly over all of
/// `enemies`: `DoesNotWork` only when a condition is definitely false, `Works` when all of them are
/// definitely true, otherwise `Conditional`. The ability's modifier is ignored on purpose.
/// The reason lists the conditions that decided the verdict.
pub fn derived_verdict_for_tags(
    ability: &OfficerAbility,
    enemies: &[EnemyType],
) -> ScenarioVerdict {
    let facts = ScenarioFacts::from_tags(enemies);
    let evaluated: Vec<(&str, Option<bool>)> = ability
        .conditions
        .iter()
        .map(|token| (token.trim(), evaluate_token(&facts, ability, token)))
        .collect();
    let failed = evaluated.iter().any(|(_, v)| *v == Some(false));
    let verdict = if failed {
        EligibilityVerdict::DoesNotWork
    } else if evaluated.iter().any(|(_, v)| v.is_none()) {
        EligibilityVerdict::Conditional
    } else {
        EligibilityVerdict::Works
    };
    let reason: Vec<&str> = evaluated
        .iter()
        .filter(|(_, v)| {
            if failed {
                *v == Some(false)
            } else {
                v.is_none()
            }
        })
        .map(|(token, _)| *token)
        .collect();
    ScenarioVerdict {
        verdict,
        reason: (!reason.is_empty()).then(|| reason.join(", ")),
    }
}

/// Derived verdict for one matrix scenario column. The Wave Defense column is additive over moving
/// hostiles, as in [`resolve_combat_context`]. `None` for the non-combat `loot` / `utility` columns.
pub fn derived_scenario_verdict(
    ability: &OfficerAbility,
    scenario: EligibilityScenario,
) -> Option<ScenarioVerdict> {
    let enemy = enemy_type_from_str(scenario.as_key())?;
    let tags = match enemy {
        EnemyType::Waves => vec![EnemyType::RedMovingSpace, EnemyType::Waves],
        other => vec![other],
    };
    Some(derived_verdict_for_tags(ability, &tags))
}

/// Matrix-shaped row derived from canonical conditions, for abilities the matrix does not list.
pub fn derived_ability_eligibility(
    officer: &Officer,
    ability: &OfficerAbility,
) -> Option<AbilityEligibility> {
    let ability_id = ability.ability_id.clone()?;
    let ability_type = match ability.slot.as_str() {
        "captain" => "CM",
        "officer" => "OA",
        "below_decks" => "BDA",
        _ => return None,
    };
    Some(AbilityEligibility {
        ability_id,
        source_officer_id: officer.source_officer_id.clone(),
        canonical_officer_id: Some(officer.id.clone()),
        ability_type: ability_type.to_string(),
        slot: ability.slot.clone(),
        conditional_reason: None,
        scenarios: EligibilityScenario::ALL
            .into_iter()
            .filter_map(|s| {
                Some((
                    s.as_key().to_string(),
                    derived_scenario_verdict(ability, s)?,
                ))
            })
            .collect(),
    })
}

/// Hard eligibility gate for the optimizer (all seats). An officer is eligible in `slot` against
/// `enemy` unless *every* one of its abilities in that seat does not work (matrix verdict, or the
/// derived verdict for abilities without a matrix row).
///
/// Seats without any matrix row also apply the legacy heuristic: below-decks defers to
/// [`crate::data::heuristics::is_below_decks_eligible_for_optimization`].
pub fn is_eligible_for_optimization(
    officer: &Officer,
    slot: &str,
    enemy: EnemyType,
    matrix: Option<&EligibilityMatrix>,
    pvp_mode: bool,
) -> bool {
    is_eligible_for_optimization_for_tags(officer, slot, &[enemy], matrix, pvp_mode)
}

/// Multi-tag variant of [`is_eligible_for_optimization`] with any-tag-eligible semantics.
pub fn is_eligible_for_optimization_for_tags(
    officer: &Officer,
    slot: &str,
    enemies: &[EnemyType],
    matrix: Option<&EligibilityMatrix>,
    pvp_mode: bool,
) -> bool {
    // Always-on curation opt-out (overrides the functional matrix below), per seat and mode:
    // an officer banned for this (seat, mode) is never simulated there, even if its ability
    // technically `works`. This is distinct from the matrix's "does it function?" question and
    // suppresses weak-but-functional officers. Source: data/optimizer/officer_ban_list.csv.
    if crate::data::officer_ban::is_banned(&officer.id, slot, pvp_mode) {
        return false;
    }
    let listed = matrix.and_then(|m| matrix_seat_verdict(m, officer, slot, enemies));
    let has_row = listed.is_some();
    let verdict = best_verdict(listed, derived_seat_verdict(matrix, officer, slot, enemies));
    if verdict.is_some_and(|(v, _)| v == EligibilityVerdict::DoesNotWork) {
        return false;
    }
    if !has_row && slot.eq_ignore_ascii_case("below_decks") {
        crate::data::heuristics::is_below_decks_eligible_for_optimization(officer, pvp_mode)
    } else {
        true
    }
}

/// Parse an explicit `enemy_type` request string (snake_case, matching [`EnemyType`]'s
/// serialization) into one of the 12 combat scenarios. Returns `None` for unknown values.
pub fn enemy_type_from_str(s: &str) -> Option<EnemyType> {
    match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        "pvp_space" => Some(EnemyType::PvpSpace),
        "pvp_station" => Some(EnemyType::PvpStation),
        "red_moving_space" => Some(EnemyType::RedMovingSpace),
        "waves" => Some(EnemyType::Waves),
        "mission_bosses" => Some(EnemyType::MissionBosses),
        "q_trial" => Some(EnemyType::QTrial),
        "solo_armadas" => Some(EnemyType::SoloArmadas),
        "group_armadas" => Some(EnemyType::GroupArmadas),
        "assaults" => Some(EnemyType::Assaults),
        "invading_entities" => Some(EnemyType::InvadingEntities),
        "outpost_armadas" => Some(EnemyType::OutpostArmadas),
        "outpost_retaliation_attackers" => Some(EnemyType::OutpostRetaliationAttackers),
        _ => None,
    }
}

/// Validate an optional API `enemy_type` parameter at the request boundary.
///
/// `None`, empty/whitespace, and `"auto"` (case-insensitive) mean "infer from target" (`Ok(None)`).
/// Known snake_case [`EnemyType`] slugs return `Ok(Some(et))`. Any other non-empty string returns
/// `Err(...)` so client typos fail fast with HTTP 400 instead of silently defaulting to hostiles.
pub fn parse_optional_enemy_type(raw: Option<&str>) -> Result<Option<EnemyType>, String> {
    let Some(s) = raw else {
        return Ok(None);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    enemy_type_from_str(trimmed).map(Some).ok_or_else(|| {
        format!(
            "unknown enemy_type {trimmed:?}; expected one of auto, pvp_space, pvp_station, \
             red_moving_space, waves, mission_bosses, q_trial, solo_armadas, group_armadas, \
             assaults, invading_entities, outpost_armadas, outpost_retaliation_attackers"
        )
    })
}

/// Validate an optional API `game_context` parameter at the request boundary.
///
/// `None`, empty/whitespace, `"open_space"`, `"space"`, and `"default"` return `Ok(CombatGameContext::OpenSpace)`.
/// Known tactical contexts (`"station"`, `"capture_node"`, `"mining_node"`, `"takeover"`) return `Ok(...)`.
/// Any other non-empty string returns `Err(...)` so client typos fail fast with HTTP 400.
pub fn parse_optional_game_context(raw: Option<&str>) -> Result<CombatGameContext, String> {
    let Some(s) = raw else {
        return Ok(CombatGameContext::OpenSpace);
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(CombatGameContext::OpenSpace);
    }
    CombatGameContext::from_data_slug(trimmed).ok_or_else(|| {
        format!(
            "unknown game_context {trimmed:?}; expected one of open_space, station, \
             capture_node, mining_node, takeover"
        )
    })
}

/// Derive the verified STFC `CombatBattleType` numeric id for canonical `CombatBattleType`
/// (`combat_battle_type_any`) gating.
///
/// Verified against all 17 `CombatBattleType` officer abilities in `data/officers/officers.canonical.json`
/// and every scenario column in `data/officers/eligibility_matrix.json`:
/// - `[17, 18, 2, 5, 6, 9]` (TMP Sulu, TMP Uhura, V'Ger Ilia): non-Armada Hostiles (`2`),
///   Outpost Armadas (`17`), and Outpost Retaliation Attackers (`18`).
/// - `[2, 3, 5, 6, 7, 8, 9]` (Data, Worf, Tasha Yar bridge): non-player targets including
///   Red/Wave Hostiles (`2`), Mission Bosses & Q's Trial (`3`), Group Armadas & Invading
///   Entities (`7`), and Solo Armadas (`8`).
/// - `[3]` (Tasha Yar captain): Mission Bosses & Q's Trial (`3`).
/// - `[4]` (Airiam, Cap. Tilly, Culber, Emp. Georgiou, K'Bisch, TOS Chekov, Tyler): PvP on a
///   Capture Node or Mining Node (`4`).
/// - `1` (open-space / station PvP): known PvP battle type that matches none of the PvE/node lists.
/// - `None` (Alliance Assaults): unverified native battle-type id — fails closed with diagnostic.
pub fn derive_combat_battle_type_id(
    opponent_kind: OpponentKind,
    engagement_enemy_types: &EnemyTypes,
    game_context: CombatGameContext,
) -> Option<u32> {
    if opponent_kind.is_player() {
        return match (opponent_kind, game_context) {
            (
                OpponentKind::PlayerShip,
                CombatGameContext::CaptureNode | CombatGameContext::MiningNode,
            ) => Some(4),
            _ => Some(1),
        };
    }

    // Check specific base PvE modes before generic `Waves` / `RedMovingSpace` so additive
    // compositions like `[GroupArmadas, Waves]` retain their armada battle type (`7`).
    if engagement_enemy_types.contains(EnemyType::OutpostArmadas) {
        Some(17)
    } else if engagement_enemy_types.contains(EnemyType::OutpostRetaliationAttackers) {
        Some(18)
    } else if engagement_enemy_types.contains(EnemyType::SoloArmadas) {
        Some(8)
    } else if engagement_enemy_types.contains(EnemyType::GroupArmadas)
        || engagement_enemy_types.contains(EnemyType::InvadingEntities)
    {
        Some(7)
    } else if engagement_enemy_types.contains(EnemyType::MissionBosses)
        || engagement_enemy_types.contains(EnemyType::QTrial)
    {
        Some(3)
    } else if engagement_enemy_types.contains(EnemyType::Assaults) {
        None
    } else if engagement_enemy_types.contains(EnemyType::RedMovingSpace)
        || engagement_enemy_types.contains(EnemyType::Waves)
    {
        Some(2)
    } else {
        None
    }
}

/// Upstream Q-Continuum faction id (`loca_id: 72000`; Q's Trial encounters).
pub use crate::data::hostile::Q_CONTINUUM_FACTION_ID;

/// Infer the intrinsic base [`EnemyType`] of an NPC hostile from its catalog fields.
///
/// Delegates to [`HostileRecord::inferred_base_enemy_type`] so runtime resolution and catalog
/// normalization share a single verified precedence table (explicit `engagement_enemy_types`,
/// `is_outpost` → `OutpostArmadas`, verified Outpost Retaliators →
/// `OutpostRetaliationAttackers`, curated Solo Armadas including Q-Continuum Borg Type 03.0–03.2 →
/// `SoloArmadas`, curated Q-Continuum Group Armadas (Borg Polygon 1.0–1.2) → `GroupArmadas`,
/// remaining Q-Continuum → `QTrial`, `upstream_ship_type == 1` → `GroupArmadas`,
/// `upstream_ship_type` in `{3, 6}` → `MissionBosses`, else `RedMovingSpace`).
pub fn infer_base_hostile_enemy_type(hostile: Option<&HostileRecord>) -> EnemyType {
    hostile.map_or(
        EnemyType::RedMovingSpace,
        HostileRecord::inferred_base_enemy_type,
    )
}

/// Single source of truth for resolved combat engagement context, shared identically by the
/// combat engine (`SimulationConfig`), officer eligibility pool pruning, building/consumable
/// gates, and optimizer cache fingerprinting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCombatContext {
    /// High-level opponent category (`NpcHostile`, `PlayerShip`, or `PlayerStation`).
    pub opponent_kind: OpponentKind,
    /// Primary engagement tag for display/reporting (`Waves` when wave defense is explicitly active).
    pub primary_enemy_type: EnemyType,
    /// Complete deduplicated set of active engagement tags (e.g. `[RedMovingSpace, Waves]` or
    /// `[GroupArmadas, Waves]` in Wave Defense).
    pub engagement_enemy_types: EnemyTypes,
    /// Reconciled combat [`ShipType`] for the defender:
    /// - `{GroupArmadas, SoloArmadas, OutpostArmadas}` → `Some(ShipType::Armada)`
    /// - Other PvE modes (`RedMovingSpace`, `QTrial`, `MissionBosses`, `OutpostRetaliationAttackers`,
    ///   `InvadingEntities`, `Assaults`) → hull-derived triangle/survey class (`h.ship_type()`)
    /// - PvP → defending ship's hull class (when provided).
    pub combat_defender_ship_type: Option<ShipType>,
    /// True when the defender counts as an Outpost (for Outpost weapon damage bonuses).
    pub defender_is_outpost: bool,
    /// True when the defender counts as an Armada hostile (Group, Solo, or Outpost Armada — for
    /// Armada Control Center and non-armada hostile exclusions).
    pub defender_is_armada_hostile: bool,
    /// Verified STFC `CombatBattleType` id derived for this scenario (`None` when unverified, e.g. Assaults).
    pub combat_battle_type_id: Option<u32>,
    /// Tactical overworld context (`OpenSpace`, `Station`, `CaptureNode`, `MiningNode`, `Takeover`).
    pub combat_game_context: CombatGameContext,
    /// True when the attacker combatant is in the defending role (`SelfDefending`).
    pub attacker_is_defending: bool,
    /// True when the attacker combatant is docked at / defending its station (`SelfAtStation`).
    pub attacker_at_station: bool,
}

impl ResolvedCombatContext {
    /// Canonical sorted `snake_case` engagement keys for deterministic cache fingerprinting.
    pub fn canonical_engagement_keys(&self) -> Vec<&'static str> {
        let mut keys: Vec<&'static str> = self
            .engagement_enemy_types
            .0
            .iter()
            .map(|&et| crate::combat::types::enemy_type_to_key(et))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    pub fn is_wave_defense(&self) -> bool {
        self.engagement_enemy_types.contains(EnemyType::Waves)
    }
}

/// Resolve the unified [`ResolvedCombatContext`] from target metadata and optional user overrides.
///
/// - **Wave Defense is additive:** Setting `wave_defense = true` OR `explicit_enemy_type = Some(Waves)`
///   composes `[base_pve_type, EnemyType::Waves]` (e.g. `[RedMovingSpace, Waves]` on normal hostiles
///   or `[GroupArmadas, Waves]` on armada wave targets) so `EnemyHostile`, `TargetNotArmada`,
///   faction/hull-class gates, and `SelfAtWaveDefenseChallenge` all fire together.
/// - **Override reconciliation:** Overriding to `{GroupArmadas, SoloArmadas, OutpostArmadas}` sets
///   `combat_defender_ship_type = Some(ShipType::Armada)` so `TargetIsArmada` fires and
///   `TargetNotArmada` does not; overriding to a non-armada PvE mode restores the hostile's hull
///   triangle/survey class (`h.ship_type()`).
/// - **Outpost retaliation implies defending:** see [`resolve_combat_context_with_tactical`].
pub fn resolve_combat_context(
    explicit_enemy_type: Option<EnemyType>,
    wave_defense: bool,
    is_pvp_target: bool,
    hostile: Option<&HostileRecord>,
    defender_ship_class: Option<ShipType>,
) -> ResolvedCombatContext {
    resolve_combat_context_with_tactical(
        explicit_enemy_type,
        wave_defense,
        is_pvp_target,
        hostile,
        defender_ship_class,
        CombatGameContext::OpenSpace,
        false,
        false,
    )
}

/// Full combat-context resolver including tactical overworld context (`game_context`) and
/// attacker role/station flags (`attacker_is_defending`, `attacker_at_station`).
#[allow(clippy::too_many_arguments)]
pub fn resolve_combat_context_with_tactical(
    explicit_enemy_type: Option<EnemyType>,
    wave_defense: bool,
    is_pvp_target: bool,
    hostile: Option<&HostileRecord>,
    defender_ship_class: Option<ShipType>,
    combat_game_context: CombatGameContext,
    attacker_is_defending: bool,
    explicit_attacker_at_station: bool,
) -> ResolvedCombatContext {
    let attacker_at_station =
        explicit_attacker_at_station || combat_game_context == CombatGameContext::Station;
    match explicit_enemy_type {
        Some(EnemyType::PvpStation) => {
            let engagement_enemy_types = EnemyTypes::single(EnemyType::PvpStation);
            let combat_battle_type_id = derive_combat_battle_type_id(
                OpponentKind::PlayerStation,
                &engagement_enemy_types,
                combat_game_context,
            );
            return ResolvedCombatContext {
                opponent_kind: OpponentKind::PlayerStation,
                primary_enemy_type: EnemyType::PvpStation,
                engagement_enemy_types,
                combat_defender_ship_type: defender_ship_class
                    .or_else(|| hostile.map(HostileRecord::ship_type)),
                defender_is_outpost: false,
                defender_is_armada_hostile: false,
                combat_battle_type_id,
                combat_game_context,
                attacker_is_defending,
                attacker_at_station,
            };
        }
        Some(EnemyType::PvpSpace) => {
            let engagement_enemy_types = EnemyTypes::single(EnemyType::PvpSpace);
            let combat_battle_type_id = derive_combat_battle_type_id(
                OpponentKind::PlayerShip,
                &engagement_enemy_types,
                combat_game_context,
            );
            return ResolvedCombatContext {
                opponent_kind: OpponentKind::PlayerShip,
                primary_enemy_type: EnemyType::PvpSpace,
                engagement_enemy_types,
                combat_defender_ship_type: defender_ship_class
                    .or_else(|| hostile.map(HostileRecord::ship_type)),
                defender_is_outpost: false,
                defender_is_armada_hostile: false,
                combat_battle_type_id,
                combat_game_context,
                attacker_is_defending,
                attacker_at_station,
            };
        }
        None if is_pvp_target => {
            let engagement_enemy_types = EnemyTypes::single(EnemyType::PvpSpace);
            let combat_battle_type_id = derive_combat_battle_type_id(
                OpponentKind::PlayerShip,
                &engagement_enemy_types,
                combat_game_context,
            );
            return ResolvedCombatContext {
                opponent_kind: OpponentKind::PlayerShip,
                primary_enemy_type: EnemyType::PvpSpace,
                engagement_enemy_types,
                combat_defender_ship_type: defender_ship_class
                    .or_else(|| hostile.map(HostileRecord::ship_type)),
                defender_is_outpost: false,
                defender_is_armada_hostile: false,
                combat_battle_type_id,
                combat_game_context,
                attacker_is_defending,
                attacker_at_station,
            };
        }
        _ => {}
    }

    let inferred_base = infer_base_hostile_enemy_type(hostile);
    let (base, waves_active) = match explicit_enemy_type {
        Some(EnemyType::Waves) => (
            if inferred_base == EnemyType::Waves {
                EnemyType::RedMovingSpace
            } else {
                inferred_base
            },
            true,
        ),
        Some(other) => (other, wave_defense),
        None => {
            let inferred_waves = hostile
                .and_then(|h| h.engagement_enemy_types.as_ref())
                .is_some_and(|tags| tags.contains(EnemyType::Waves));
            let clean_base = if inferred_base == EnemyType::Waves {
                EnemyType::RedMovingSpace
            } else {
                inferred_base
            };
            (clean_base, wave_defense || inferred_waves)
        }
    };

    // Retaliators attack the ship that is holding the outpost, so the player is always the
    // defender there (`SelfDefending`), whatever the request says.
    let attacker_is_defending =
        attacker_is_defending || base == EnemyType::OutpostRetaliationAttackers;

    let mut tags = vec![base];
    if explicit_enemy_type.is_none() {
        if let Some(curated) = hostile.and_then(|h| h.engagement_enemy_types.as_ref()) {
            for &tag in &curated.0 {
                if !tags.contains(&tag) {
                    tags.push(tag);
                }
            }
        }
    }
    if waves_active && !tags.contains(&EnemyType::Waves) {
        tags.push(EnemyType::Waves);
    }

    let is_armada_mode = matches!(
        base,
        EnemyType::GroupArmadas | EnemyType::SoloArmadas | EnemyType::OutpostArmadas
    );
    let defender_is_outpost = base == EnemyType::OutpostArmadas
        || (explicit_enemy_type.is_none() && hostile.is_some_and(|h| h.is_outpost));
    let defender_is_armada_hostile = is_armada_mode;
    let combat_defender_ship_type = if is_armada_mode {
        Some(ShipType::Armada)
    } else if let Some(h) = hostile {
        Some(h.ship_type())
    } else {
        defender_ship_class
    };

    let primary_enemy_type =
        if waves_active && matches!(explicit_enemy_type, None | Some(EnemyType::Waves)) {
            EnemyType::Waves
        } else {
            base
        };

    let engagement_enemy_types = EnemyTypes::new(tags);
    let combat_battle_type_id = derive_combat_battle_type_id(
        OpponentKind::NpcHostile,
        &engagement_enemy_types,
        combat_game_context,
    );

    ResolvedCombatContext {
        opponent_kind: OpponentKind::NpcHostile,
        primary_enemy_type,
        engagement_enemy_types,
        combat_defender_ship_type,
        defender_is_outpost,
        defender_is_armada_hostile,
        combat_battle_type_id,
        combat_game_context,
        attacker_is_defending,
        attacker_at_station,
    }
}

/// Resolve the combat scenario for an optimize/simulate run. An explicit, parseable
/// `enemy_type` always wins; otherwise infer from the target via [`resolve_combat_context`].
pub fn resolve_enemy_type(
    explicit: Option<&str>,
    is_pvp: bool,
    hostile: Option<&HostileRecord>,
) -> EnemyType {
    let parsed = explicit.and_then(enemy_type_from_str);
    resolve_combat_context(parsed, false, is_pvp, hostile, None).primary_enemy_type
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::officer::OfficerAbility;

    fn ability(slot: &str, ability_id: Option<&str>) -> OfficerAbility {
        OfficerAbility {
            slot: slot.to_string(),
            ability_id: ability_id.map(str::to_string),
            conditions: vec![],
            trigger: None,
            modifier: None,
            attributes: None,
            description: None,
            chance_by_rank: vec![],
            value_by_rank: vec![],
            state_mask: 0,
        }
    }

    fn officer(abilities: Vec<OfficerAbility>) -> Officer {
        Officer {
            id: "test-officer".to_string(),
            source_officer_id: Some("123".to_string()),
            name: "Test".to_string(),
            slot: None,
            group: None,
            abilities,
        }
    }

    fn matrix_with(
        ability_id: &str,
        scenario: EligibilityScenario,
        verdict: EligibilityVerdict,
    ) -> EligibilityMatrix {
        let mut scenarios = BTreeMap::new();
        scenarios.insert(
            scenario.as_key().to_string(),
            ScenarioVerdict {
                verdict,
                reason: Some("because".to_string()),
            },
        );
        let mut abilities = BTreeMap::new();
        abilities.insert(
            ability_id.to_string(),
            AbilityEligibility {
                ability_id: ability_id.to_string(),
                source_officer_id: None,
                canonical_officer_id: None,
                ability_type: "CM".to_string(),
                slot: "captain".to_string(),
                conditional_reason: None,
                scenarios,
            },
        );
        EligibilityMatrix {
            abilities,
            ..Default::default()
        }
    }

    #[test]
    fn glyph_parsing_covers_all_three_states() {
        assert_eq!(verdict_from_glyph("✅"), Some(EligibilityVerdict::Works));
        // ✴️ = U+2734 U+FE0F (variation selector)
        assert_eq!(
            verdict_from_glyph("✴️"),
            Some(EligibilityVerdict::Conditional)
        );
        // bare U+2734 with no variation selector
        assert_eq!(
            verdict_from_glyph("\u{2734}"),
            Some(EligibilityVerdict::Conditional)
        );
        assert_eq!(
            verdict_from_glyph("➖"),
            Some(EligibilityVerdict::DoesNotWork)
        );
        assert_eq!(
            verdict_from_glyph("  ➖ "),
            Some(EligibilityVerdict::DoesNotWork)
        );
        assert_eq!(verdict_from_glyph(""), None);
        assert_eq!(verdict_from_glyph("?"), None);
    }

    #[test]
    fn scenario_keys_and_enemy_type_mapping_round_trip() {
        // q_trial is the new key and must be present.
        assert_eq!(EligibilityScenario::QTrial.as_key(), "q_trial");
        assert_eq!(
            EligibilityScenario::from_enemy_type(EnemyType::QTrial),
            EligibilityScenario::QTrial
        );
        // NonArmadaHostiles column maps to red_moving_space.
        assert_eq!(
            EligibilityScenario::RedMovingSpace.csv_tag_column(),
            "Tag_NonArmadaHostiles"
        );
        assert_eq!(
            EligibilityScenario::from_enemy_type(EnemyType::RedMovingSpace).as_key(),
            "red_moving_space"
        );
        // OutpostRetaliators column maps to the long enum key.
        assert_eq!(
            EligibilityScenario::OutpostRetaliationAttackers.csv_tag_column(),
            "Tag_OutpostRetaliators"
        );
    }

    #[test]
    fn does_not_work_excludes_conditional_and_works_do_not() {
        let m = matrix_with(
            "a1",
            EligibilityScenario::MissionBosses,
            EligibilityVerdict::DoesNotWork,
        );
        let o = officer(vec![ability("captain", Some("a1"))]);
        assert!(!is_eligible_for_optimization(
            &o,
            "captain",
            EnemyType::MissionBosses,
            Some(&m),
            false
        ));

        let m = matrix_with(
            "a1",
            EligibilityScenario::MissionBosses,
            EligibilityVerdict::Conditional,
        );
        assert!(is_eligible_for_optimization(
            &o,
            "captain",
            EnemyType::MissionBosses,
            Some(&m),
            false
        ));

        let m = matrix_with(
            "a1",
            EligibilityScenario::MissionBosses,
            EligibilityVerdict::Works,
        );
        assert!(is_eligible_for_optimization(
            &o,
            "captain",
            EnemyType::MissionBosses,
            Some(&m),
            false
        ));
    }

    #[test]
    fn seat_eligible_when_any_officer_ability_works() {
        // officer slot can hold two abilities; eligible if not all DoesNotWork.
        let mut scenarios_bad = BTreeMap::new();
        scenarios_bad.insert(
            EligibilityScenario::RedMovingSpace.as_key().to_string(),
            ScenarioVerdict {
                verdict: EligibilityVerdict::DoesNotWork,
                reason: None,
            },
        );
        let mut scenarios_good = BTreeMap::new();
        scenarios_good.insert(
            EligibilityScenario::RedMovingSpace.as_key().to_string(),
            ScenarioVerdict {
                verdict: EligibilityVerdict::Works,
                reason: None,
            },
        );
        let mut abilities = BTreeMap::new();
        abilities.insert(
            "bad".to_string(),
            AbilityEligibility {
                ability_id: "bad".to_string(),
                source_officer_id: None,
                canonical_officer_id: None,
                ability_type: "OA".to_string(),
                slot: "officer".to_string(),
                conditional_reason: None,
                scenarios: scenarios_bad,
            },
        );
        abilities.insert(
            "good".to_string(),
            AbilityEligibility {
                ability_id: "good".to_string(),
                source_officer_id: None,
                canonical_officer_id: None,
                ability_type: "OA".to_string(),
                slot: "officer".to_string(),
                conditional_reason: None,
                scenarios: scenarios_good,
            },
        );
        let m = EligibilityMatrix {
            abilities,
            ..Default::default()
        };
        let o = officer(vec![
            ability("officer", Some("bad")),
            ability("officer", Some("good")),
        ]);
        assert!(is_eligible_for_optimization(
            &o,
            "officer",
            EnemyType::RedMovingSpace,
            Some(&m),
            false
        ));
    }

    #[test]
    fn coverage_gap_captain_defaults_eligible() {
        let m = EligibilityMatrix::default();
        let o = officer(vec![ability("captain", Some("unknown-id"))]);
        // No matrix entry → captain seat falls back to eligible.
        assert!(is_eligible_for_optimization(
            &o,
            "captain",
            EnemyType::RedMovingSpace,
            Some(&m),
            false
        ));
    }

    #[test]
    fn resolve_enemy_type_prefers_explicit_then_infers() {
        // Explicit, valid value wins — even over the PvP flag.
        assert_eq!(
            resolve_enemy_type(Some("mission_bosses"), false, None),
            EnemyType::MissionBosses
        );
        assert_eq!(
            resolve_enemy_type(Some("q_trial"), true, None),
            EnemyType::QTrial
        );
        // Invalid explicit value → fall through to inference.
        assert_eq!(
            resolve_enemy_type(Some("garbage"), true, None),
            EnemyType::PvpSpace
        );
        assert_eq!(resolve_enemy_type(None, true, None), EnemyType::PvpSpace);
        assert_eq!(
            resolve_enemy_type(None, false, None),
            EnemyType::RedMovingSpace
        );
        assert_eq!(enemy_type_from_str("PVP_Space"), Some(EnemyType::PvpSpace));
        assert_eq!(enemy_type_from_str("nope"), None);
    }

    #[test]
    fn ban_list_overrides_matrix_works_verdict() {
        // Quark is captain-banned in both modes in officer_ban_list.csv.
        let mut o = officer(vec![ability("captain", Some("x"))]);
        o.id = "quark-2fd57b".to_string();

        // The matrix says the captain ability WORKS in both PvP and PvE.
        let mut scenarios = BTreeMap::new();
        for scn in [
            EligibilityScenario::PvpSpace,
            EligibilityScenario::RedMovingSpace,
        ] {
            scenarios.insert(
                scn.as_key().to_string(),
                ScenarioVerdict {
                    verdict: EligibilityVerdict::Works,
                    reason: None,
                },
            );
        }
        let mut abilities = BTreeMap::new();
        abilities.insert(
            "x".to_string(),
            AbilityEligibility {
                ability_id: "x".to_string(),
                source_officer_id: None,
                canonical_officer_id: None,
                ability_type: "CM".to_string(),
                slot: "captain".to_string(),
                conditional_reason: None,
                scenarios,
            },
        );
        let m = EligibilityMatrix {
            abilities,
            ..Default::default()
        };

        // The always-on ban overrides the matrix `works` verdict, in both modes.
        assert!(!is_eligible_for_optimization(
            &o,
            "captain",
            EnemyType::PvpSpace,
            Some(&m),
            true
        ));
        assert!(!is_eligible_for_optimization(
            &o,
            "captain",
            EnemyType::RedMovingSpace,
            Some(&m),
            false
        ));
    }

    /// Runtime context a fight in this resolved engagement starts with.
    fn combat_context(resolved: &ResolvedCombatContext) -> crate::combat::CombatContext {
        let pvp = resolved.opponent_kind.is_player();
        crate::combat::CombatContext {
            round_index: 1,
            defender_hull_pct: 1.0,
            defender_shield_pct: 1.0,
            attacker_hull_pct: 1.0,
            attacker_hull_pct_of_fight_start: None,
            attacker_shield_pct: 1.0,
            attacker_morale_active: false,
            defender_morale_active: false,
            defender_burning_active: false,
            defender_hull_breach_active: false,
            attacker_burning_active: false,
            attacker_hull_breach_active: false,
            defender_assimilated_active: false,
            defender_faction: crate::combat::OpponentFactionTag::Unknown,
            attacker_owner_faction: crate::combat::OpponentFactionTag::Unknown,
            defender_hull_faction_id: 0,
            defender_hull_grade: 0,
            defender_ship_type: resolved
                .combat_defender_ship_type
                .unwrap_or(ShipType::Battleship),
            attacker_ship_type: ShipType::Explorer,
            attacker_ship_id: std::sync::Arc::from("test_ship"),
            defender_is_npc_hostile: !pvp,
            defender_is_player_ship: pvp,
            attacker_tal_assigned_captain_or_bridge: false,
            defender_hostile_tag_mask: 0,
            engagement_enemy_types: std::sync::Arc::new(resolved.engagement_enemy_types.clone()),
            combat_battle_type_id: resolved.combat_battle_type_id,
            defender_level: None,
            combat_game_context: resolved.combat_game_context,
            attacker_is_defending: resolved.attacker_is_defending,
            attacker_at_station: resolved.attacker_at_station,
        }
    }

    /// The specification of per-engagement officer condition gates. Sources: the shipped cheat
    /// sheet and the stfc.phd officer library per-target status.
    #[test]
    fn engagement_condition_truth_table() {
        use EnemyType::*;
        // Columns: moving, group, solo, invading, waves (+moving), Q's Trial, mission boss,
        // outpost armada, outpost retaliator, assault.
        let columns = [
            RedMovingSpace,
            GroupArmadas,
            SoloArmadas,
            InvadingEntities,
            Waves,
            QTrial,
            MissionBosses,
            OutpostArmadas,
            OutpostRetaliationAttackers,
            Assaults,
        ];
        let table = [
            ("EnemyHostile", "1111110000"),
            ("TargetIsArmada", "0110000000"),
            ("EnemyArmada", "0110000000"),
            ("TargetIsArmadaOrInvadingEntity", "0111000000"),
            ("TargetNotArmada", "1001111111"),
            ("TargetNotASB", "1111111110"),
            ("EnemyNotToaTrialHostile", "1111101111"),
            ("EnemyNonArmadaHostileOrOutpost", "1000100110"),
        ];
        for (token, row) in table {
            let lcars = map_canonical_condition_token(token).expect(token);
            let condition = compile_lcars(&lcars).expect(token);
            let mut ability = ability("officer", Some("x"));
            ability.conditions = vec![token.to_string()];
            for (enemy, expected) in columns.into_iter().zip(row.chars()) {
                let waves = enemy == Waves;
                let resolved = resolve_combat_context(
                    Some(enemy),
                    false,
                    false,
                    None,
                    Some(ShipType::Battleship),
                );
                assert_eq!(resolved.is_wave_defense(), waves);
                let expected = expected == '1';
                assert_eq!(
                    condition.evaluate(&combat_context(&resolved)),
                    expected,
                    "{token} @ {enemy:?}"
                );
                // The pool filter's derived verdict agrees with the simulator.
                let derived =
                    derived_verdict_for_tags(&ability, &resolved.engagement_enemy_types.0);
                assert_eq!(
                    derived.verdict != EligibilityVerdict::DoesNotWork,
                    expected,
                    "derived {token} @ {enemy:?}"
                );
            }
            // Additive wave tags keep the base engagement's answer.
            let armada_waves = resolve_combat_context(Some(GroupArmadas), true, false, None, None);
            assert_eq!(
                condition.evaluate(&combat_context(&armada_waves)),
                row.chars().nth(1) == Some('1'),
                "{token} @ group armada waves"
            );
        }
    }

    #[test]
    fn condition_gates_against_players_are_unchanged() {
        let resolved = resolve_combat_context(None, false, true, None, Some(ShipType::Battleship));
        let context = combat_context(&resolved);
        for (token, expected) in [
            ("EnemyHostile", false),
            ("TargetNotArmada", true),
            ("TargetNotASB", true),
            ("EnemyNotToaTrialHostile", true),
            ("TargetIsArmada", false),
        ] {
            let lcars = map_canonical_condition_token(token).expect(token);
            let condition = compile_lcars(&lcars).expect(token);
            assert_eq!(condition.evaluate(&context), expected, "{token}");
        }
    }

    #[test]
    fn outpost_retaliation_always_has_the_player_defending() {
        let resolve = |enemy| resolve_combat_context(Some(enemy), false, false, None, None);
        assert!(resolve(EnemyType::OutpostRetaliationAttackers).attacker_is_defending);
        assert!(!resolve(EnemyType::OutpostArmadas).attacker_is_defending);
        assert!(!resolve(EnemyType::RedMovingSpace).attacker_is_defending);
    }

    #[test]
    fn real_wave_only_hostile_resolves_to_moving_space_plus_waves() {
        // Romulan Intruder: wave-defense loca with no systems.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/hostiles");
        let record = crate::data::hostile::load_hostile_record(&dir, "287240").expect("record");
        let resolved = resolve_combat_context(None, false, false, Some(&record), None);
        assert_eq!(
            resolved.engagement_enemy_types,
            EnemyTypes::new(vec![EnemyType::RedMovingSpace, EnemyType::Waves])
        );
    }

    #[test]
    fn ability_without_matrix_row_is_judged_by_its_conditions() {
        let matrix = EligibilityMatrix::default();
        let mut a = ability("captain", Some("new"));
        a.conditions = vec![
            "SelfAtWaveDefenseChallenge".to_string(),
            "EnemyHostile".to_string(),
            "EnemyBattleship".to_string(),
        ];
        let o = officer(vec![a]);
        let eligible = |tags: &[EnemyType]| {
            is_eligible_for_optimization_for_tags(&o, "captain", tags, Some(&matrix), false)
        };
        // Joint evaluation: neither tag alone satisfies both gates on a normal hostile.
        assert!(eligible(&[EnemyType::RedMovingSpace, EnemyType::Waves]));
        assert!(!eligible(&[EnemyType::RedMovingSpace]));
        assert!(!eligible(&[EnemyType::GroupArmadas, EnemyType::Waves]));
        assert_eq!(
            seat_best_verdict_for_tags(
                &matrix,
                &o,
                "captain",
                &[EnemyType::RedMovingSpace, EnemyType::Waves],
            ),
            Some((
                EligibilityVerdict::Conditional,
                Some("EnemyBattleship".to_string())
            ))
        );
    }

    #[test]
    fn derived_verdicts_use_battle_type_and_leave_unfixed_facts_open() {
        let verdict = |token: &str, attributes: &str, enemy| {
            let mut a = ability("officer", Some("x"));
            a.conditions = vec![token.to_string()];
            a.attributes = Some(attributes.to_string());
            derived_verdict_for_tags(&a, &[enemy]).verdict
        };
        use EligibilityVerdict::{Conditional, DoesNotWork, Works};
        use EnemyType::{GroupArmadas, PvpSpace, RedMovingSpace};
        let battle = "battle_types=[2, 5, 6]";
        assert_eq!(verdict("CombatBattleType", battle, RedMovingSpace), Works);
        assert_eq!(
            verdict("CombatBattleType", battle, GroupArmadas),
            DoesNotWork
        );
        assert_eq!(
            verdict("CombatBattleType", "battle_types=[4]", PvpSpace),
            Conditional
        );
        for token in [
            "SelfDefending",
            "SelfAtStation",
            "EnemyHullFaction",
            "NotAToken",
        ] {
            assert_eq!(verdict(token, "", RedMovingSpace), Conditional, "{token}");
        }
    }
}
