//! Generate a single LCARS monolith (`officers.lcars.yaml`) from officers.canonical.json.
//! Run: cargo run --bin generate_lcars [-- path/to/officers.canonical.json] [--output data/officers]
//!   [--summary data/upstream/data-stfc-space/summary-officer.json]
//!   [--translations data/upstream/data-stfc-space/translations-officer_buffs.json]
//!   [--officer-data-dir data/upstream/data-stfc-space/officers]
//! Output: `<output_dir>/officers.lcars.yaml` (all officers, sorted by id).
//!
//! When `--summary` and `--translations` point at data-stfc-space exports, ability block names are
//! resolved from `officer_ability_name` rows (`loca_id` in summary matches `id` in translations).
//!
//! Canonical `conditions` strings are mapped to LCARS when they match resolver-supported mechanics
//! (enemy/self hull class, armada synonyms, `TargetNotArmada` → LCARS `not`, burning/hull breach,
//! morale, opponent kind, `EnemyHullFaction` via attributes `faction_id`). Unmapped tokens are skipped with a stderr line; emitted conditions may
//! be weaker than in-game (subset `and`). Token mapping is implemented in
//! `kobayashi::lcars::canonical_conditions` (`map_canonical_condition_token`, `canonical_conditions_to_lcars`).
//!
//! **`HullRepair` (cheat-sheet / canonical):** STFC uses trigger `RoundEnd` for “repair hull damage
//! taken last round”; Kobayashi applies that heal at **round start** as `stat_modify` /
//! `hull_hp_repair_prev_round` (resolver `HullRegenPrevRoundFraction`). Regenerated LCARS therefore
//! uses `on_round_start` for this modifier regardless of canonical trigger string.
//!
//! **`Accuracy`:** `MultiplyAdd` with **no** canonical `conditions` and **no** `attributes` maps to
//! passive `stat_modify` / `multiply` with per-rank `1.0 + value` (resolver `accuracy_cb_mult` for
//! hostile dodge / pierce precompute). Rows with officer-stat attributes, non-`MultiplyAdd`
//! operations, or gated conditions stay `accuracy:unmapped` until modeled.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::data::combat_effect_spec::OfficerStat;
use crate::lcars::canonical_conditions::{lcars_cond_base, lcars_not, lcars_or};
use crate::lcars::{
    canonical_conditions_to_lcars, map_canonical_condition_token, LcarsAbility, LcarsCondition,
    LcarsDuration, LcarsEffect, LcarsFile, LcarsLevelStats, LcarsOfficer, LcarsScaling,
};

/// Canonical/source paths (CWD-relative) consumed by [`build_officer_model_default`] at runtime.
pub const DEFAULT_INPUT: &str = "data/officers/officers.canonical.json";
pub const DEFAULT_SUMMARY: &str = "data/upstream/data-stfc-space/summary-officer.json";
pub const DEFAULT_TRANSLATIONS: &str =
    "data/upstream/data-stfc-space/translations-officer_buffs.json";
pub const DEFAULT_OFFICER_DATA_DIR: &str = "data/upstream/data-stfc-space/officers";

const COMPUTER_PRECISION: &str = "4283269593";
const POWERED_ARMOR: &str = "193818243";
const ECLIPSE_HULL_FACTION_ID: i64 = 1750120904;

type BuildResult = Result<Vec<LcarsOfficer>, Box<dyn std::error::Error + Send + Sync>>;

/// Build the officer model in-process from canonical JSON (+ upstream stats and translation names).
/// Returns the same `Vec<LcarsOfficer>` (sorted by id) that parsing the generated
/// `officers.lcars.yaml` monolith used to produce — the monolith is no longer a runtime artifact.
/// `skip_names` omits ability display-name resolution (summary/translations not read).
pub fn build_officer_model(
    canonical_path: &Path,
    summary_path: &Path,
    translations_path: &Path,
    officer_data_dir: &Path,
    skip_names: bool,
) -> BuildResult {
    let raw = fs::read_to_string(canonical_path)?;
    let parsed: CanonicalFile = serde_json::from_str(&raw)?;
    let upstream_stats_by_officer =
        load_upstream_officer_stats(officer_data_dir, &parsed.officers)?;

    let mut name_ctx = if skip_names {
        NameResolveContext {
            summary_by_officer: HashMap::new(),
            name_by_loca: HashMap::new(),
            upstream_stats_by_officer: HashMap::new(),
        }
    } else {
        load_name_resolve_context(summary_path, translations_path)?
    };
    name_ctx.upstream_stats_by_officer = upstream_stats_by_officer;

    let (officers_by_faction, _names_resolved) =
        convert_officers_to_lcars(parsed.officers, &name_ctx);
    let mut all_officers: Vec<LcarsOfficer> = officers_by_faction.into_values().flatten().collect();
    all_officers.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(all_officers)
}

/// [`build_officer_model`] using the default CWD-relative data paths (the runtime entry point).
pub fn build_officer_model_default() -> BuildResult {
    build_officer_model(
        Path::new(DEFAULT_INPUT),
        Path::new(DEFAULT_SUMMARY),
        Path::new(DEFAULT_TRANSLATIONS),
        Path::new(DEFAULT_OFFICER_DATA_DIR),
        false,
    )
}

/// [`build_officer_model_default`] wrapped in an [`LcarsFile`] — the in-process replacement for
/// `load_lcars_file("data/officers/officers.lcars.yaml")` now that the monolith is not committed.
pub fn build_officer_model_file_default(
) -> Result<LcarsFile, Box<dyn std::error::Error + Send + Sync>> {
    Ok(LcarsFile {
        officers: build_officer_model_default()?,
    })
}
const SHIELD_MAX_FRACTION_ABILITY_IDS: &[&str] = &[
    "1513489186", // Black Ops M'Benga: per-round SHP restore vs non-armada hostiles.
    "1608351478", // Eurydice: chance-gated 5% max SHP restore on own shield depletion (<= L70).
    "3196098481", // Seska: per-round SHP restore vs non-armada hostiles.
    "3634862157", // SNW M'Benga: per-round SHP restore vs non-armada hostiles.
    "3851967764", // Caleb Mir: per-round SHP restore vs Outposts / non-armada hostiles.
    "1166619300", // Genesis Lythe: per-round SHP restore in Wave Defense.
];

#[derive(Debug, Deserialize)]
struct CanonicalFile {
    officers: Vec<CanonicalOfficer>,
}

#[derive(Debug, Deserialize)]
struct CanonicalOfficer {
    id: String,
    name: String,
    #[serde(default)]
    faction: Option<String>,
    #[serde(default)]
    group: Option<String>,
    #[serde(default)]
    rarity: Option<String>,
    #[serde(default, rename = "slot")]
    _slot: Option<String>,
    #[serde(default)]
    source_officer_id: Option<String>,
    /// Reviewed stfc.space detail for synergy only, independent of native CoreStats.
    #[serde(default)]
    synergy_source: Option<crate::data::native_officer_core_stats::UpstreamByteBindings>,
    #[serde(default)]
    abilities: Vec<CanonicalAbility>,
}

#[derive(Debug, Clone, Deserialize)]
struct CanonicalAbility {
    #[serde(default)]
    ability_id: Option<String>,
    #[serde(default)]
    slot: String,
    #[serde(default)]
    trigger: Option<String>,
    #[serde(default)]
    modifier: Option<String>,
    #[serde(default)]
    operation: Option<String>,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    attributes: Option<String>,
    #[serde(default, rename = "description")]
    _description: Option<String>,
    #[serde(default)]
    chance_by_rank: Vec<f64>,
    #[serde(default)]
    value_by_rank: Vec<f64>,
    /// Game condition tokens (PascalCase strings). Mapped to LCARS where supported.
    #[serde(default)]
    conditions: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SummaryOfficer {
    id: u64,
    #[serde(default)]
    captain_ability: Option<SummaryAbility>,
    #[serde(default)]
    ability: Option<SummaryAbility>,
    #[serde(default)]
    below_decks_ability: Option<SummaryAbility>,
}

#[derive(Debug, Deserialize)]
struct SummaryAbility {
    id: u64,
    loca_id: u64,
}

#[derive(Debug, Deserialize)]
struct TranslationRow {
    id: Option<u64>,
    key: String,
    text: String,
}

#[derive(Debug, Clone)]
struct UpstreamOfficerStats {
    stats: Vec<LcarsLevelStats>,
    max_level_by_rank: Vec<u32>,
    synergy: Option<UpstreamOfficerSynergy>,
}

#[derive(Debug, Clone)]
struct UpstreamOfficerSynergy {
    identity: crate::data::synergy::OfficerSynergyIdentity,
    captain: Option<UpstreamCaptainAbility>,
}

#[derive(Debug, Clone, Deserialize)]
struct UpstreamCaptainAbility {
    id: u64,
    values: Vec<UpstreamCaptainValue>,
    #[serde(default)]
    ranked_is_value_chance: Option<u32>,
}

#[derive(Debug, Clone, Deserialize)]
struct UpstreamCaptainValue {
    value: f64,
    chance: f64,
}

#[derive(Debug, Deserialize)]
struct UpstreamOfficer {
    #[serde(default)]
    stats: Vec<LcarsLevelStats>,
    #[serde(default)]
    ranks: Vec<UpstreamOfficerRank>,
    #[serde(default)]
    synergy_id: Option<u64>,
    #[serde(default)]
    class: Option<u32>,
    #[serde(default)]
    captain_ability: Option<UpstreamCaptainAbility>,
}

#[derive(Debug, Deserialize)]
struct UpstreamOfficerRank {
    rank: u8,
    max_level: u32,
}

struct NameResolveContext {
    summary_by_officer: HashMap<u64, SummaryOfficer>,
    name_by_loca: HashMap<u64, String>,
    upstream_stats_by_officer: HashMap<u64, UpstreamOfficerStats>,
}

fn load_name_resolve_context(
    summary_path: &Path,
    translations_path: &Path,
) -> Result<NameResolveContext, Box<dyn std::error::Error + Send + Sync>> {
    let mut summary_by_officer: HashMap<u64, SummaryOfficer> = HashMap::new();
    if summary_path.is_file() {
        let raw = fs::read_to_string(summary_path)?;
        let list: Vec<SummaryOfficer> = serde_json::from_str(&raw)?;
        for o in list {
            summary_by_officer.insert(o.id, o);
        }
    } else {
        eprintln!(
            "Warning: summary not found at {} — ability names will use placeholders.",
            summary_path.display()
        );
    }

    let mut name_by_loca: HashMap<u64, String> = HashMap::new();
    if translations_path.is_file() {
        let raw = fs::read_to_string(translations_path)?;
        let rows: Vec<TranslationRow> = serde_json::from_str(&raw)?;
        for row in rows {
            if row.key != "officer_ability_name" {
                continue;
            }
            let Some(id) = row.id else {
                continue;
            };
            name_by_loca
                .entry(id)
                .or_insert_with(|| row.text.trim().to_string());
        }
    } else {
        eprintln!(
            "Warning: translations not found at {} — ability names will use placeholders.",
            translations_path.display()
        );
    }

    Ok(NameResolveContext {
        summary_by_officer,
        name_by_loca,
        upstream_stats_by_officer: HashMap::new(),
    })
}

fn load_upstream_officer_stats(
    officer_data_dir: &Path,
    officers: &[CanonicalOfficer],
) -> Result<HashMap<u64, UpstreamOfficerStats>, Box<dyn std::error::Error + Send + Sync>> {
    let synergy_sources: HashMap<_, _> = officers
        .iter()
        .filter_map(|o| {
            Some((
                parse_numeric_id(o.source_officer_id.as_deref()?)?,
                o.synergy_source.as_ref()?,
            ))
        })
        .collect();
    let mut out: HashMap<u64, UpstreamOfficerStats> = HashMap::new();
    if !officer_data_dir.is_dir() {
        eprintln!(
            "Warning: upstream officer data dir not found at {} — LCARS officer stats omitted.",
            officer_data_dir.display()
        );
        return Ok(out);
    }

    let entries = match fs::read_dir(officer_data_dir) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!(
                "Warning: upstream officer stats directory at {} could not be read — LCARS abilities will load without upstream stat rows: {error}",
                officer_data_dir.display()
            );
            return Ok(out);
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                eprintln!(
                    "Warning: an upstream officer stats directory entry under {} could not be read and was skipped: {error}",
                    officer_data_dir.display()
                );
                continue;
            }
        };
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(parse_numeric_id)
        else {
            continue;
        };
        let raw = match fs::read(&path) {
            Ok(raw) => raw,
            Err(error) => {
                eprintln!(
                    "Warning: upstream officer stats file {} could not be read — that officer will load without upstream stat rows: {error}",
                    path.display()
                );
                continue;
            }
        };
        let native_source_matches =
            crate::data::native_officer_core_stats::upstream_source_matches_native_snapshot(
                id, &raw,
            );
        // Officers newer than the native snapshot can have separately reviewed
        // group/class and captain samples. Never use this to substitute base stats.
        let synergy_source_matches = native_source_matches
            || synergy_sources
                .get(&id)
                .is_some_and(|binding| binding.matches(&raw));
        let parsed: UpstreamOfficer = match serde_json::from_slice(&raw) {
            Ok(parsed) => parsed,
            Err(error) => {
                eprintln!(
                    "Warning: malformed upstream officer stats file {} was skipped — that officer will load without upstream stat rows: {error}",
                    path.display()
                );
                continue;
            }
        };
        let mut stats = parsed.stats;
        // The exact byte binding includes the generator-validated native ID.
        // Leave ignored custom ID fields as tolerant as the legacy loader.
        if native_source_matches {
            for row in &mut stats {
                if let Some(native) =
                    crate::data::native_officer_core_stats::stats_for_native_officer(id, row.level)
                {
                    row.attack = f64::from(native.attack);
                    row.defense = f64::from(native.defense);
                    row.health = f64::from(native.health);
                }
                // Unknown native IDs/levels retain the existing upstream row.
                // Hand-authored LCARS rows bypass this source-only boundary.
            }
        }
        stats.sort_by_key(|s| s.level);

        let mut max_level_by_rank: Vec<u32> = Vec::new();
        for rank in parsed.ranks {
            if rank.rank == 0 {
                continue;
            }
            let idx = (rank.rank as usize).saturating_sub(1);
            if max_level_by_rank.len() <= idx {
                max_level_by_rank.resize(idx + 1, 0);
            }
            max_level_by_rank[idx] = rank.max_level;
        }

        if !stats.is_empty() || !max_level_by_rank.is_empty() {
            out.insert(
                id,
                UpstreamOfficerStats {
                    stats,
                    max_level_by_rank,
                    synergy: parsed
                        .synergy_id
                        .zip(parsed.class)
                        .filter(|_| synergy_source_matches)
                        .map(|(group_id, officer_class)| UpstreamOfficerSynergy {
                            identity: crate::data::synergy::OfficerSynergyIdentity {
                                group_id,
                                officer_class,
                            },
                            captain: parsed.captain_ability,
                        }),
                },
            );
        }
    }

    Ok(out)
}

fn faction_to_filename(faction: &str) -> String {
    let normalized = faction
        .to_lowercase()
        .replace([' ', '-'], "_")
        .replace("section_31", "section31");
    match normalized.as_str() {
        "" | "unknown" | "faction" => "independent".to_string(),
        _ => normalized,
    }
}

fn convert_officers_to_lcars(
    officers: Vec<CanonicalOfficer>,
    ctx: &NameResolveContext,
) -> (HashMap<String, Vec<LcarsOfficer>>, u64) {
    let mut by_faction: HashMap<String, Vec<LcarsOfficer>> = HashMap::new();
    let mut names_resolved: u64 = 0;

    for officer in officers {
        let faction_key = officer.faction.as_deref().unwrap_or("Unknown");
        let faction_key = faction_to_filename(faction_key);

        let (lcars, n) = convert_officer(officer, ctx);
        names_resolved += n;
        by_faction.entry(faction_key).or_default().push(lcars);
    }

    (by_faction, names_resolved)
}

fn parse_numeric_id(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Ok(v) = s.parse::<u64>() {
        return Some(v);
    }
    if let Ok(f) = s.parse::<f64>() {
        let u = f as u64;
        if f >= 0.0 && (f - u as f64).abs() < 1.0 {
            return Some(u);
        }
    }
    None
}

fn loca_for_game_ability(summary: &SummaryOfficer, game_ability_id: u64) -> Option<u64> {
    if let Some(a) = &summary.captain_ability {
        if a.id == game_ability_id {
            return Some(a.loca_id);
        }
    }
    if let Some(a) = &summary.ability {
        if a.id == game_ability_id {
            return Some(a.loca_id);
        }
    }
    if let Some(a) = &summary.below_decks_ability {
        if a.id == game_ability_id {
            return Some(a.loca_id);
        }
    }
    None
}

fn resolve_ability_display_name(
    ability: &CanonicalAbility,
    summary: Option<&SummaryOfficer>,
    ctx: &NameResolveContext,
) -> Option<String> {
    let aid = ability.ability_id.as_deref()?;
    let game_id = parse_numeric_id(aid)?;
    let so = summary?;
    let loca = loca_for_game_ability(so, game_id)?;
    let name = ctx.name_by_loca.get(&loca).cloned()?;
    if name.is_empty() {
        return None;
    }
    Some(name)
}

fn ability_block_name(
    seat_label: &str,
    abilities: &[CanonicalAbility],
    summary: Option<&SummaryOfficer>,
    ctx: &NameResolveContext,
    officer_name: &str,
) -> (String, bool) {
    for a in abilities {
        if let Some(n) = resolve_ability_display_name(a, summary, ctx) {
            return (n, true);
        }
    }
    (format!("{} ({})", officer_name, seat_label), false)
}

fn convert_officer(o: CanonicalOfficer, ctx: &NameResolveContext) -> (LcarsOfficer, u64) {
    let summary = o
        .source_officer_id
        .as_deref()
        .and_then(parse_numeric_id)
        .and_then(|id| ctx.summary_by_officer.get(&id));
    let upstream = o
        .source_officer_id
        .as_deref()
        .and_then(parse_numeric_id)
        .and_then(|id| ctx.upstream_stats_by_officer.get(&id));

    let mut captain_abs: Vec<CanonicalAbility> = Vec::new();
    let mut bridge_abs: Vec<CanonicalAbility> = Vec::new();
    let mut below_abs: Vec<CanonicalAbility> = Vec::new();

    for ability in o.abilities {
        match ability.slot.to_lowercase().as_str() {
            "captain" => captain_abs.push(ability),
            "officer" => bridge_abs.push(ability),
            "below" | "below_decks" => below_abs.push(ability),
            _ => bridge_abs.push(ability),
        }
    }

    let mut names_resolved: u64 = 0;

    let captain_ability = if !captain_abs.is_empty() {
        let effects: Vec<LcarsEffect> = captain_abs
            .iter()
            .filter_map(|a| {
                if o.synergy_source.is_some() {
                    // The two synergy increments are never rank values, even if
                    // the source changed or is missing. Keep only the base then.
                    let mut base = a.clone();
                    base.value_by_rank.truncate(1);
                    base.chance_by_rank.truncate(1);
                    convert_ability_to_effect(&base, &o.name)
                } else {
                    convert_ability_to_effect(a, &o.name)
                }
            })
            .collect();
        let (name, ok) = ability_block_name("Captain", &captain_abs, summary, ctx, &o.name);
        if ok {
            names_resolved += 1;
        }
        Some(LcarsAbility { name, effects })
    } else {
        None
    };

    let bridge_ability = if !bridge_abs.is_empty() {
        let effects: Vec<LcarsEffect> = bridge_abs
            .iter()
            .filter_map(|a| convert_ability_to_effect(a, &o.name))
            .collect();
        let (name, ok) = ability_block_name("Bridge", &bridge_abs, summary, ctx, &o.name);
        if ok {
            names_resolved += 1;
        }
        Some(LcarsAbility { name, effects })
    } else {
        None
    };

    let below_decks_ability = if !below_abs.is_empty() {
        let effects: Vec<LcarsEffect> = below_abs
            .iter()
            .filter_map(|a| convert_ability_to_effect(a, &o.name))
            .collect();
        let (name, ok) = ability_block_name("Below Decks", &below_abs, summary, ctx, &o.name);
        if ok {
            names_resolved += 1;
        }
        Some(LcarsAbility { name, effects })
    } else {
        None
    };

    let native_synergy = upstream.and_then(|u| u.synergy.as_ref()).map(|source| {
        let mut variants = Vec::new();
        if let (Some(captain), Some(base)) = (&source.captain, &captain_ability) {
            let admitted = captain_abs.iter().any(|a| captain_source_matches(a, captain));
            if admitted {
                for left in 0..3 {
                    for right in 0..3 {
                        let effects = captain_abs.iter().filter_map(|a| {
                            if captain_source_matches(a, captain) {
                                let mut selected = a.clone();
                                let sum = |pick: fn(&UpstreamCaptainValue) -> f64| {
                                    pick(&captain.values[0])
                                        + if left == 0 { 0.0 } else { pick(&captain.values[left]) }
                                        + if right == 0 { 0.0 } else { pick(&captain.values[right]) }
                                };
                                selected.value_by_rank = if captain.ranked_is_value_chance == Some(1) {
                                    // Chance-scaled captain synergy (e.g. Harcourt Fenton Mudd, Arix):
                                    // values[0].value is the fixed effect magnitude while synergy adds chance.
                                    vec![captain.values[0].value]
                                } else {
                                    vec![sum(|v| v.value)]
                                };
                                selected.chance_by_rank = vec![sum(|v| v.chance).clamp(0.0, 1.0)];
                                convert_ability_to_effect(&selected, &o.name)
                            } else {
                                convert_ability_to_effect(a, &o.name)
                            }
                        }).collect();
                        variants.push(LcarsAbility { name: base.name.clone(), effects });
                    }
                }
            } else {
                eprintln!("Warning: officer synergy for {} ({}) is unsupported: canonical captain ID/value/chance does not match the upstream captain source; retaining existing resolution", o.name, o.id);
            }
        }
        crate::lcars::NativeOfficerSynergy {
            identity: source.identity,
            source_captain_ability: if variants.is_empty() { None } else { captain_ability.clone() },
            captain_variants: variants,
        }
    });
    if captain_ability.is_some() && native_synergy.is_none() {
        eprintln!("Warning: officer synergy for {} ({}) is unsupported: missing byte-bound native officer group/class source; retaining existing resolution", o.name, o.id);
    }

    (
        LcarsOfficer {
            id: o.id,
            name: o.name,
            faction: o.faction,
            rarity: o.rarity,
            group: o.group,
            native_synergy,
            captain_ability,
            bridge_ability,
            below_decks_ability,
            stats: upstream.map(|s| s.stats.clone()).unwrap_or_default(),
            max_level_by_rank: upstream
                .map(|s| s.max_level_by_rank.clone())
                .unwrap_or_default(),
        },
        names_resolved,
    )
}

/// The captain slot is a native SynergyBuffData source, unlike an officer rank
/// curve. Require the upstream captain join and all three native-reachable
/// samples, rather than inferring semantics from length. Canonical sources may
/// omit unreachable indices 3/4; any additional supplied samples must match.
fn captain_source_matches(a: &CanonicalAbility, source: &UpstreamCaptainAbility) -> bool {
    if a.slot != "captain"
        || a.ability_id.as_deref().and_then(parse_numeric_id) != Some(source.id)
        || !matches!(source.ranked_is_value_chance, Some(0 | 1))
        || source.values.len() < 3
        || a.value_by_rank.len() < 3
        || a.chance_by_rank.len() < 3
        || a.value_by_rank.len().max(a.chance_by_rank.len()) > source.values.len()
    {
        return false;
    }
    let count = a.value_by_rank.len().max(a.chance_by_rank.len());
    (0..count).all(|i| {
        let v = source.values.get(i).map(|v| v.value).unwrap_or(0.0);
        let c = source.values.get(i).map(|v| v.chance).unwrap_or(0.0);
        v.is_finite()
            && c.is_finite()
            && (0.0..=1.0).contains(&c)
            && a.value_by_rank.get(i).is_none_or(|x| *x == v)
            && a.chance_by_rank.get(i).is_none_or(|x| *x == c)
    })
}

/// Maps one canonical `value_by_rank` sample to the numeric stored in LCARS `value` / `scaling.values`
/// (same rules as [map_modifier] for [MappedEffect::StatModify]).
fn transform_canonical_to_lcars_value(modifier: &str, op: &str, val: f64) -> f64 {
    match modifier {
        "CritChance" => val,
        "CritDamage" => {
            if op.eq_ignore_ascii_case("MultiplyAdd") {
                1.0 + val
            } else {
                val
            }
        }
        "AllDamage" => {
            if op.eq_ignore_ascii_case("MultiplyAdd") {
                1.0 + val
            } else {
                val
            }
        }
        "OfficerStatAttack" | "OfficerStatDefense" => val,
        "OfficerStatAll" | "OfficerStatHealth" => {
            if op.eq_ignore_ascii_case("MultiplySub") || op.eq_ignore_ascii_case("MultiplyBaseSub")
            {
                -val
            } else {
                val
            }
        }
        "AllDefenses" => {
            if op.eq_ignore_ascii_case("MultiplySub") {
                -val
            } else {
                val
            }
        }
        "ArmorPiercing" | "AllPiercing" => val,
        "ShieldHPMax" | "HullHPMax" => 1.0 + val,
        "ApexShred" | "ApexBarrier" => val,
        "IsolyticDamage" | "IsolyticDefense" => val,
        "IsolyticCascade" | "IsolyticCascadeDamage" => val,
        // Shots bonus is applied as additive fraction B_shots in the engine (`1.0 + B_shots` multiplier).
        "ShotsPerAttack" => val,
        "ShieldHPRepair"
        | "ShieldRegen"
        | "ShieldRepairPrevRound"
        | "HullHPRepair"
        | "HullRegen"
        | "HullRepair" => val,
        _ => val,
    }
}

fn effect_condition_from_canonical(
    a: &CanonicalAbility,
    officer_name: &str,
    ability_label: &str,
) -> Option<LcarsCondition> {
    let attrs = a.attributes.as_deref().unwrap_or("");
    let wants_hull_faction = a
        .conditions
        .iter()
        .any(|c| c.trim().eq_ignore_ascii_case("EnemyHullFaction"));
    let include_squadrons = a.conditions.iter().any(|c| {
        c.trim()
            .eq_ignore_ascii_case("CombatBattleTypeOrPolaronSquadron")
    });
    let wants_combat_battle_type = include_squadrons
        || a.conditions
            .iter()
            .any(|c| c.trim().eq_ignore_ascii_case("CombatBattleType"));
    let wants_combat_game_context = a
        .conditions
        .iter()
        .any(|c| c.trim().eq_ignore_ascii_case("CombatGameContext"));
    let wants_target_max_level = a
        .conditions
        .iter()
        .any(|c| c.trim().eq_ignore_ascii_case("TargetMaxLevel"));
    let wants_hull_health_below_start = a.conditions.iter().any(|c| {
        c.trim()
            .eq_ignore_ascii_case("HullHealthBelowStartOfCombat")
    });
    let wants_hull_health_below = a
        .conditions
        .iter()
        .any(|c| c.trim().eq_ignore_ascii_case("HullHealthBelow"));
    let wants_hull_health_above = a
        .conditions
        .iter()
        .any(|c| c.trim().eq_ignore_ascii_case("HullHealthAbove"));
    let filtered: Vec<String> = a
        .conditions
        .iter()
        .filter(|c| {
            let t = c.trim();
            !t.eq_ignore_ascii_case("EnemyHullFaction")
                && !t.eq_ignore_ascii_case("CombatBattleType")
                && !t.eq_ignore_ascii_case("CombatBattleTypeOrPolaronSquadron")
                && !t.eq_ignore_ascii_case("CombatGameContext")
                && !t.eq_ignore_ascii_case("TargetMaxLevel")
                && !t.eq_ignore_ascii_case("HullHealthBelowStartOfCombat")
                && !t.eq_ignore_ascii_case("HullHealthBelow")
                && !t.eq_ignore_ascii_case("HullHealthAbove")
        })
        .cloned()
        .collect();
    let mut conditions: Vec<LcarsCondition> =
        canonical_conditions_to_lcars(&filtered, officer_name, ability_label)
            .into_iter()
            .collect();
    // Miles O'Brien ("For 3 rounds") and FCM Data's captain maneuver ("for 2 rounds") grant shots
    // only during the opening rounds. Other round-start rows grant again every round.
    if matches!(a.ability_id.as_deref(), Some("3396349483" | "1610205778")) {
        let mut window = lcars_cond_base("round_range");
        window.min = Some(1);
        window.max = num_rounds_from_attributes(a.attributes.as_deref());
        conditions.push(window);
    }
    // Limit the enabled effects to NPC ship fights outside Eclipse without
    // changing the source conditions recorded in the canonical catalog.
    if matches!(
        a.ability_id.as_deref(),
        Some(COMPUTER_PRECISION | POWERED_ARMOR)
    ) {
        conditions.push(lcars_cond_base("defender_is_npc_hostile"));
        let mut eclipse = lcars_cond_base("defender_hull_faction_id");
        eclipse.faction_id = Some(ECLIPSE_HULL_FACTION_ID);
        conditions.push(lcars_not(eclipse));
    }
    let mut failed_gate = filtered
        .iter()
        .any(|token| map_canonical_condition_token(token).is_none());

    if wants_hull_faction {
        match faction_id_from_canonical_attributes(attrs) {
            Some(fid) => conditions.push(LcarsCondition {
                weapon_scope: Default::default(),
                condition_type: "defender_hull_faction_id".to_string(),
                stat: None,
                threshold_pct: None,
                min: None,
                max: None,
                faction: None,
                group: None,
                min_members: None,
                tag: None,
                ship_type: None,
                faction_id: Some(fid),
                ship_id: None,
                enemy_type: None,
                battle_types: None,
                game_context: None,
                conditions: None,
            }),
            None => {
                failed_gate = true;
                eprintln!(
                    "generate_lcars: EnemyHullFaction without parseable faction_id in attributes \
                     (officer {officer_name:?}, ability {ability_label:?})"
                );
            }
        }
    }

    if wants_combat_battle_type {
        match battle_types_from_canonical_attributes(attrs) {
            Some(ids) if !ids.is_empty() => {
                let mut battle = lcars_cond_base("combat_battle_type_any");
                battle.battle_types = Some(ids);
                conditions.push(if include_squadrons {
                    lcars_or(vec![
                        battle,
                        map_canonical_condition_token("EnemyPolaronSquadron")
                            .expect("known Squadron family"),
                    ])
                } else {
                    battle
                });
            }
            _ => {
                failed_gate = true;
                eprintln!(
                    "generate_lcars: CombatBattleType without parseable battle_types in attributes \
                     (officer {officer_name:?}, ability {ability_label:?})"
                );
            }
        }
    }

    if wants_combat_game_context {
        match game_context_from_canonical_attributes(attrs) {
            Some(ctx_slug) => conditions.push(LcarsCondition {
                weapon_scope: Default::default(),
                condition_type: "combat_game_context_is".to_string(),
                stat: None,
                threshold_pct: None,
                min: None,
                max: None,
                faction: None,
                group: None,
                min_members: None,
                tag: None,
                ship_type: None,
                faction_id: None,
                ship_id: None,
                enemy_type: None,
                battle_types: None,
                game_context: Some(ctx_slug),
                conditions: None,
            }),
            None => {
                failed_gate = true;
                eprintln!(
                    "generate_lcars: CombatGameContext without parseable game_context in attributes \
                     (officer {officer_name:?}, ability {ability_label:?})"
                );
            }
        }
    }

    if wants_target_max_level {
        match max_level_from_canonical_attributes(attrs) {
            Some(max_level) => conditions.push(LcarsCondition {
                weapon_scope: Default::default(),
                condition_type: "defender_level_at_most".to_string(),
                stat: None,
                threshold_pct: None,
                min: None,
                max: Some(max_level),
                faction: None,
                group: None,
                min_members: None,
                tag: None,
                ship_type: None,
                faction_id: None,
                ship_id: None,
                enemy_type: None,
                battle_types: None,
                game_context: None,
                conditions: None,
            }),
            None => {
                failed_gate = true;
                eprintln!(
                    "generate_lcars: TargetMaxLevel without parseable max_level in attributes \
                     (officer {officer_name:?}, ability {ability_label:?})"
                );
            }
        }
    }

    for token in [
        (wants_hull_health_above, "HullHealthAbove"),
        (
            wants_hull_health_below_start,
            "HullHealthBelowStartOfCombat",
        ),
        (wants_hull_health_below, "HullHealthBelow"),
    ]
    .into_iter()
    .filter_map(|(enabled, tok)| enabled.then_some(tok))
    {
        match hull_health_condition_from_canonical_attributes(token, attrs, a.target.as_deref()) {
            Some(mut condition) => {
                // Powered Armor (Arix), Hendorff, Charvanek (RoundStart) and Leslie (RoundEnd)
                // evaluate remaining hull relative to fight-start hull.
                if token == "HullHealthBelowStartOfCombat"
                    && matches!(
                        a.ability_id.as_deref(),
                        Some(POWERED_ARMOR | "1815450665" | "3930256423" | "2079302126")
                    )
                {
                    condition.stat = Some("attacker_hull_pct_of_fight_start".into());
                }
                conditions.push(condition);
            }
            None => {
                failed_gate = true;
                eprintln!(
                    "generate_lcars: {token} without parseable percentage in attributes \
                     (officer {officer_name:?}, ability {ability_label:?})"
                );
            }
        }
    }

    if failed_gate {
        conditions.push(LcarsCondition {
            weapon_scope: Default::default(),
            condition_type: "literal_false".to_string(),
            stat: None,
            threshold_pct: None,
            min: None,
            max: None,
            faction: None,
            group: None,
            min_members: None,
            tag: None,
            ship_type: None,
            faction_id: None,
            ship_id: None,
            enemy_type: None,
            battle_types: None,
            game_context: None,
            conditions: None,
        });
    }

    match conditions.len() {
        0 => None,
        1 => conditions.pop(),
        _ => Some(LcarsCondition {
            weapon_scope: Default::default(),
            condition_type: "and".to_string(),
            stat: None,
            threshold_pct: None,
            min: None,
            max: None,
            faction: None,
            group: None,
            min_members: None,
            tag: None,
            ship_type: None,
            faction_id: None,
            ship_id: None,
            enemy_type: None,
            battle_types: None,
            game_context: None,
            conditions: Some(conditions),
        }),
    }
}

fn convert_ability_to_effect(a: &CanonicalAbility, officer_name: &str) -> Option<LcarsEffect> {
    let modifier = a.modifier.as_deref().unwrap_or("");
    let mapped = map_modifier(modifier, a)?;
    let mapped_trigger = map_trigger(a.trigger.as_deref().unwrap_or("ShipLaunched"));
    let trigger = if matches!(&mapped, MappedEffect::StatModify(ref stat, _, _) if stat == "unsupported_officer_effect")
        && (mapped_trigger == "unknown_trigger" || mapped_trigger.starts_with("unsupported_"))
    {
        // This is an inert diagnostic marker, not an unconditional activation.
        // Preserve the unknown canonical event in source and warn per crew.
        "on_combat_start"
    } else if modifier == "HullRepair" || modifier == "ShieldRepairPrevRound" {
        "on_round_start"
    } else {
        mapped_trigger
    };
    let target = map_target(a);
    let op = a.operation.as_deref().unwrap_or("Add");
    let ability_label = a.ability_id.as_deref().unwrap_or(modifier);
    let cond = effect_condition_from_canonical(a, officer_name, ability_label);

    match mapped {
        MappedEffect::Tag(tag_name) => {
            let chance_scaling = if modifier.eq_ignore_ascii_case("AddRandomState") {
                scaling_for_add_random_state(a.attributes.as_deref(), &a.chance_by_rank)
            } else if a.chance_by_rank.len() > 1 {
                scaling_from_ranks(&[], &a.chance_by_rank, modifier, None)
            } else {
                None
            };
            let chance_field = if a.chance_by_rank.len() == 1 {
                a.chance_by_rank.first().copied()
            } else {
                None
            };
            let duration = if modifier.eq_ignore_ascii_case("AddRandomState") {
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|n| LcarsDuration::Rounds { rounds: n })
                    .unwrap_or(LcarsDuration::Rounds { rounds: 3 })
            } else if modifier.eq_ignore_ascii_case("AllReloadSpeed")
                || modifier.eq_ignore_ascii_case("AllLoadSpeed")
            {
                reload_speed_tag_duration(a)
            } else {
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|n| LcarsDuration::Rounds { rounds: n })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            };
            Some(LcarsEffect {
                effect_type: "tag".to_string(),
                stat: None,
                target: Some(target.to_string()),
                operator: Some(map_lcars_operator(op)),
                value: a.value_by_rank.first().copied(),
                trigger: Some(trigger.to_string()),
                duration: Some(duration),
                scaling: chance_scaling,
                condition: cond.clone(),
                chance: chance_field,
                multiplier: None,
                tag: Some(tag_name),
                accumulate: None,
                decay: None,
            })
        }
        MappedEffect::State(state_type, chance) => {
            let effect_type = match state_type {
                StateType::Morale => "morale",
                StateType::Assimilated => "assimilated",
                StateType::HullBreach => "hull_breach",
                StateType::Burning => "burning",
            };
            // Resolver prefers `chance` over `scaling`; omit fixed chance when ranks vary so
            // `chance_values` / `chance_at_rank` apply.
            let chance_field = if a.chance_by_rank.len() > 1 {
                None
            } else {
                Some(chance)
            };
            Some(LcarsEffect {
                effect_type: effect_type.to_string(),
                stat: None,
                target: Some(target.to_string()),
                operator: None,
                value: None,
                trigger: Some(trigger.to_string()),
                // How long each proc stays on the ship, not when the ability itself expires.
                duration: Some(
                    num_rounds_from_attributes(a.attributes.as_deref())
                        .map(|rounds| LcarsDuration::Rounds { rounds })
                        .unwrap_or(LcarsDuration::Permanent("permanent".to_string())),
                ),
                scaling: scaling_from_ranks(&[], &a.chance_by_rank, "AddState", None),
                condition: cond.clone(),
                chance: chance_field,
                multiplier: None,
                tag: None,
                accumulate: None,
                decay: None,
            })
        }
        MappedEffect::StatModify(stat, operator, value_rank1) => {
            let lcars_values: Vec<f64> = a
                .value_by_rank
                .iter()
                .copied()
                .map(|v| {
                    if matches!(
                        stat.as_str(),
                        "unsupported_officer_effect"
                            | "hull_hp_additive_pool"
                            | "shield_hp_additive_pool"
                            | "weapon_damage_additive_pool"
                            | "hostile_base_defense_stats_reduction"
                            | "cumulative_hostile_base_defense_stats_reduction"
                            | "reactive_bridge_officer_defense"
                            | "hostile_crit_damage_reduction"
                    ) || stat.starts_with("crew_scaled_")
                    {
                        v
                    } else {
                        transform_canonical_to_lcars_value(modifier, op, v)
                    }
                })
                .collect();
            let scaling = scaling_from_ranks(
                &lcars_values,
                &a.chance_by_rank,
                modifier,
                a.attributes.as_deref(),
            );
            let value_field = if lcars_values.len() > 1 {
                None
            } else {
                Some(lcars_values.first().copied().unwrap_or(value_rank1))
            };
            let duration = if stat.starts_with("crew_scaled_") {
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|rounds| LcarsDuration::Rounds { rounds })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            } else if stat == "crit_damage_flat" && stacks_on_damage_taken(a) {
                LcarsDuration::Rounds {
                    rounds: num_rounds_from_attributes(a.attributes.as_deref())?,
                }
            } else if matches!(
                stat.as_str(),
                "shots_per_attack"
                    | "flat_shots"
                    | "base_accuracy_bonus"
                    | "base_shield_piercing_bonus"
                    | "base_dodge_bonus"
                    | "hostile_isolytic_damage_reduction"
            ) {
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|rounds| LcarsDuration::Rounds { rounds })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            } else if stat == "opponent_weapon_damage_reduction"
                && matches!(
                    a.trigger.as_deref(),
                    Some("CombatStart" | "RoundStart" | "HitTaken")
                )
            {
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|rounds| LcarsDuration::Rounds { rounds })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            } else if matches!(
                a.trigger.as_deref(),
                Some("HullDamageTaken" | "ShieldDamageTaken" | "CriticalShotTaken")
            ) || (matches!(stat.as_str(), "apex_barrier" | "crit_chance")
                && a.trigger.as_deref() == Some("HitTaken"))
            {
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|rounds| LcarsDuration::Rounds { rounds })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            } else if matches!(
                stat.as_str(),
                "hostile_crit_chance_reduction" | "hostile_crit_damage_reduction"
            ) && matches!(
                a.trigger.as_deref(),
                Some("CombatStart" | "RoundStart" | "EnemyTakesHit")
            ) {
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|rounds| LcarsDuration::Rounds { rounds })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            } else if matches!(
                stat.as_str(),
                "base_mitigation_stats_bonus" | "base_piercing_stats_bonus"
            ) && a.trigger.as_deref() == Some("RoundStart")
            {
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|rounds| LcarsDuration::Rounds { rounds })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            } else if matches!(
                stat.as_str(),
                "crit_damage" | "crit_damage_flat" | "crit_chance" | "weapon_damage"
            ) && a.trigger.as_deref() == Some("CombatStart")
            {
                // A source-declared combat-start duration applies from round one;
                // the combat compiler preserves it as a round-range condition.
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|rounds| LcarsDuration::Rounds { rounds })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            } else if matches!(
                stat.as_str(),
                "officer_attack" | "officer_defense" | "officer_health" | "officer_stat_all"
            ) {
                // Officer-stat keys keep canonical `num_rounds`. A round-start row with a duration
                // (Kirk, "as long as the ship has Morale") is granted again every round while its
                // gates hold; one without a duration (Kumak) stacks. Other stat_modify effects stay
                // permanent unless handled by a supported duration path.
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|n| LcarsDuration::Rounds { rounds: n })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            } else if matches!(
                stat.as_str(),
                "crit_damage" | "crit_damage_flat" | "crit_chance" | "isolytic_cascade_damage"
            ) && operator == "add"
                && a.trigger.as_deref() == Some("EnemyTakesHit")
            {
                // "Each time you score a hit" bonuses honor canonical `num_rounds`
                // (Seska `num_rounds=4` → per-weapon on-hit stacks with intrinsic 4-round
                // expiry; other timed bonuses use AbilityEffect::OnHitTimedBonus).
                // `HitTaken` (damage-taken) rows and other stats keep their existing
                // permanent-buff approximation.
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|n| LcarsDuration::Rounds { rounds: n })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            } else if matches!(
                stat.as_str(),
                "shield_mitigation" | "shield_mitigation_bypass"
            ) {
                // Honor canonical `num_rounds` (e.g. Harrison `num_rounds=1`, Harry Mudd
                // `num_rounds=2`, Tiza/Vil Winn Adami `num_rounds=3`, Kathryn Janeway /
                // WOK Carol / TOS Uhura `num_rounds=1`).
                num_rounds_from_attributes(a.attributes.as_deref())
                    .map(|n| LcarsDuration::Rounds { rounds: n })
                    .unwrap_or(LcarsDuration::Permanent("permanent".to_string()))
            } else {
                LcarsDuration::Permanent("permanent".to_string())
            };
            Some(LcarsEffect {
                effect_type: "stat_modify".to_string(),
                stat: Some(stat),
                target: Some(target.to_string()),
                operator: Some(operator),
                value: value_field,
                trigger: Some(trigger.to_string()),
                duration: Some(duration),
                scaling,
                condition: cond,
                chance: None,
                multiplier: None,
                tag: None,
                accumulate: None,
                decay: None,
            })
        }
    }
}

enum MappedEffect {
    Tag(String),
    State(StateType, f64),
    StatModify(String, String, f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StateType {
    Morale,
    Assimilated,
    HullBreach,
    Burning,
}

/// Canonical `attributes` use `state=8` (Morale), `state=4` (Hull Breach), etc.
/// Parse the numeric id so `state=2` does not match `state=20`.
/// Parse `faction_id=<i64>` from canonical ability `attributes` (comma-separated `key=value` pairs).
fn faction_id_from_canonical_attributes(raw: &str) -> Option<i64> {
    for part in raw.split(',') {
        let mut it = part.trim().splitn(2, '=');
        let key = it.next()?.trim();
        if !key.eq_ignore_ascii_case("faction_id") {
            continue;
        }
        let val = it.next()?.trim();
        if val.is_empty() {
            return None;
        }
        return val.parse::<i64>().ok();
    }
    None
}

fn percentage_from_canonical_attributes(raw: &str) -> Option<f64> {
    for part in raw.split(',') {
        let mut it = part.trim().splitn(2, '=');
        let key = it.next()?.trim();
        if !key.eq_ignore_ascii_case("percentage") {
            continue;
        }
        let val = it.next()?.trim();
        if val.is_empty() {
            return None;
        }
        let parsed = val.parse::<f64>().ok()?;
        if !parsed.is_finite() {
            return None;
        }
        return Some(parsed.clamp(0.0, 1.0));
    }
    None
}

fn battle_types_from_canonical_attributes(raw: &str) -> Option<Vec<u32>> {
    let lower = raw.to_ascii_lowercase();
    let key = "battle_types=";
    let idx = lower.find(key)?;
    let after = &raw[idx + key.len()..];
    let start = after.find('[')?;
    let rest = &after[start + 1..];
    let end = rest.find(']')?;
    let inner = &rest[..end];
    let mut out = Vec::new();
    for token in inner.split(',') {
        let t = token.trim();
        if t.is_empty() {
            continue;
        }
        let id = t.parse::<u32>().ok()?;
        out.push(id);
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

fn game_context_from_canonical_attributes(raw: &str) -> Option<String> {
    for part in raw.split(',') {
        let mut it = part.trim().splitn(2, '=');
        let key = it.next()?.trim();
        if !key.eq_ignore_ascii_case("game_context") {
            continue;
        }
        let val = it.next()?.trim();
        if let Some(ctx) = crate::combat::CombatGameContext::from_data_slug(val) {
            return Some(ctx.as_data_slug().to_string());
        }
    }
    None
}

fn max_level_from_canonical_attributes(raw: &str) -> Option<u32> {
    for part in raw.split(',') {
        let mut it = part.trim().splitn(2, '=');
        let key = it.next()?.trim();
        if !key.eq_ignore_ascii_case("max_level") {
            continue;
        }
        let val = it.next()?.trim();
        if val.is_empty() {
            return None;
        }
        return val.parse::<u32>().ok();
    }
    None
}

fn officer_stat_from_canonical_attributes(raw: &str) -> Option<OfficerStat> {
    for part in raw.split(',') {
        let mut it = part.trim().splitn(2, '=');
        let key = it.next()?.trim();
        if !key.eq_ignore_ascii_case("officer_stat") {
            continue;
        }
        let val = it.next()?.trim();
        return match val.parse::<u32>().ok()? {
            1 => Some(OfficerStat::Attack),
            2 => Some(OfficerStat::Defense),
            3 => Some(OfficerStat::Health),
            _ => None,
        };
    }
    None
}

fn is_shield_max_fraction_ability(a: &CanonicalAbility) -> bool {
    a.ability_id
        .as_deref()
        .is_some_and(|id| SHIELD_MAX_FRACTION_ABILITY_IDS.contains(&id))
}

fn hull_health_condition_from_canonical_attributes(
    token: &str,
    attrs: &str,
    target: Option<&str>,
) -> Option<LcarsCondition> {
    let threshold_pct = percentage_from_canonical_attributes(attrs)?;
    // Native condition 43 (HullHealthBelow) refers to the opponent's hull;
    // the ability target is the recipient of the effect, not the condition's
    // subject. Chang and Marcus target SelfShip while checking enemy hull,
    // while Dezoc targets EnemyShip with the same native condition.
    let stat = if token.eq_ignore_ascii_case("HullHealthBelow")
        || (!token.eq_ignore_ascii_case("HullHealthBelowStartOfCombat")
            && target.is_some_and(|t| t.to_ascii_lowercase().contains("enemy")))
    {
        "hull_hp"
    } else {
        "attacker_hull_hp"
    };
    let ty = if token.eq_ignore_ascii_case("HullHealthAbove") {
        "stat_above"
    } else {
        "stat_below"
    };
    Some(LcarsCondition {
        weapon_scope: Default::default(),
        condition_type: ty.to_string(),
        stat: Some(stat.to_string()),
        threshold_pct: Some(threshold_pct),
        min: None,
        max: None,
        faction: None,
        group: None,
        min_members: None,
        tag: None,
        ship_type: None,
        faction_id: None,
        ship_id: None,
        enemy_type: None,
        battle_types: None,
        game_context: None,
        conditions: None,
    })
}

/// Parse `multi_state=[8, 4, 2]` from canonical ability attributes.
/// Integers are STFC state ids (8=Morale, 4=HullBreach, 2=Burning, 64=Assimilated); used as relative weights.
pub(crate) fn multi_state_from_attributes(raw: Option<&str>) -> Option<Vec<u32>> {
    let raw = raw?;
    let start = raw
        .find("multi_state=[")
        .or_else(|| raw.find("multi_state =["))?;
    let after_bracket = start + raw[start..].find('[')? + 1;
    let close = raw[after_bracket..].find(']')? + after_bracket;
    let inner = raw[after_bracket..close].trim();
    let ids: Vec<u32> = inner
        .split(',')
        .filter_map(|s| s.trim().parse::<u32>().ok())
        .collect();
    if ids.is_empty() {
        None
    } else {
        Some(ids)
    }
}

/// LCARS scaling for `AddRandomState`: rank proc chances + `multi_state` weight ids in `values`.
fn scaling_for_add_random_state(
    attributes: Option<&str>,
    chance_by_rank: &[f64],
) -> Option<LcarsScaling> {
    let state_ids = multi_state_from_attributes(attributes).unwrap_or_else(|| vec![8, 4, 2]);
    let max_rank = chance_by_rank.len().max(state_ids.len()).max(1) as u8;
    Some(LcarsScaling {
        base: None,
        per_rank: None,
        max_rank: Some(max_rank),
        base_chance: None,
        values: Some(state_ids.into_iter().map(|n| n as f64).collect()),
        chance_values: if chance_by_rank.len() > 1 {
            Some(chance_by_rank.to_vec())
        } else {
            None
        },
        officer_stat: None,
    })
}

/// Parse `num_rounds=N` from canonical ability `attributes` (comma-separated `key=value` pairs).
fn stacks_on_damage_taken(a: &CanonicalAbility) -> bool {
    if a.trigger.as_deref() != Some("HitTaken") {
        return false;
    }
    if a.attributes.as_deref().is_some_and(|attributes| {
        attributes
            .split(',')
            .any(|attribute| attribute.trim() == "stack_on_damage_taken=1")
    }) {
        return true;
    }
    // Live-verified on Byr Ch'Kelrer (2757146314, num_rounds=4) in S.S. Revenant vs Borg Type
    // 03.2 logs (12 active stacks = +0.60 crit dmg raising crit mult from 12.015x to 12.80x) and
    // shared by Tom Paris OA (2246984954, num_rounds=1, explicit "(cumulative)").
    a.modifier.as_deref() == Some("CritDamage")
        && a.operation
            .as_deref()
            .is_some_and(|op| op.eq_ignore_ascii_case("Add"))
        && a.target.as_deref() == Some("SelfShip")
        && num_rounds_from_attributes(a.attributes.as_deref()).is_some()
}

fn num_rounds_from_attributes(raw: Option<&str>) -> Option<u32> {
    let raw = raw?;
    for part in raw.split(',') {
        let mut it = part.trim().splitn(2, '=');
        let key = it.next()?.trim();
        if !key.eq_ignore_ascii_case("num_rounds") {
            continue;
        }
        let val = it.next()?.trim();
        if val.is_empty() {
            return None;
        }
        let n: u32 = val.parse().ok()?;
        return Some(n.max(1));
    }
    None
}

fn add_state_type_from_attributes(raw: &str) -> Option<StateType> {
    let attrs = raw.to_lowercase();
    if let Some(idx) = attrs.find("state=") {
        let rest = &attrs[idx + "state=".len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if let Ok(id) = digits.parse::<u32>() {
            return match id {
                8 => Some(StateType::Morale),
                64 => Some(StateType::Assimilated),
                4 => Some(StateType::HullBreach),
                2 => Some(StateType::Burning),
                _ => None,
            };
        }
    }
    if attrs.contains("state8") || attrs.contains("morale") {
        return Some(StateType::Morale);
    }
    if attrs.contains("state64") || attrs.contains("assimilat") {
        return Some(StateType::Assimilated);
    }
    if attrs.contains("state4") || attrs.contains("hullbreach") {
        return Some(StateType::HullBreach);
    }
    if attrs.contains("state2") || attrs.contains("burning") {
        return Some(StateType::Burning);
    }
    None
}

/// Verified `op 5` (`MultiplyBaseAdd`) crew-stat-scaled (`officer_stat=1/2/3`) `SelfShip`
/// abilities. Backed by live battle-log verification across all four channels:
/// - Defenses (`AllDefenses`, `ShipArmor`, `Shields` Shield Deflection, `ShipDodge`): `PRE_ALL`
/// - Piercing (`AllPiercing`, `ArmorPiercing`, `ShieldPiercing`, `Accuracy`): `PRE_ALL`
/// - Shield repair (`ShieldHPRepair`): direct flat `coeff * effective_crew_stat`
/// - Weapon damage (`AllDamage`): `POST_ALL` pre-crit per-shot `coeff * effective_crew_stat`
///
/// Unverified triggers (e.g. `CriticalShotFired` Honorguard Worf) and enemy-targeted
/// `MultiplyBaseSub` abilities return `None` and stay quarantined.
fn crew_scaled_op5_stat_name(modifier: &str, a: &CanonicalAbility) -> Option<&'static str> {
    let op = a.operation.as_deref().unwrap_or("");
    if !op.eq_ignore_ascii_case("MultiplyBaseAdd") {
        return None;
    }
    a.attributes
        .as_deref()
        .and_then(officer_stat_from_canonical_attributes)?;
    if !matches!(a.target.as_deref(), Some("SelfShip" | "SelfAllShips")) {
        return None;
    }
    let trigger = a.trigger.as_deref()?;
    match modifier {
        "AllDefenses"
            if matches!(
                trigger,
                "CombatStart" | "RoundStart" | "HullDamageTaken" | "HitTaken"
            ) =>
        {
            Some("crew_scaled_all_defenses")
        }
        "ShipArmor" if matches!(trigger, "CombatStart" | "RoundStart") => Some("crew_scaled_armor"),
        "Shields" if matches!(trigger, "CombatStart" | "RoundStart") => {
            Some("crew_scaled_shield_deflection")
        }
        "ShipDodge" if matches!(trigger, "CombatStart" | "RoundStart") => Some("crew_scaled_dodge"),
        "AllPiercing"
            if matches!(
                trigger,
                "CombatStart" | "RoundStart" | "HitTaken" | "EnemyTakesHit"
            ) =>
        {
            Some("crew_scaled_all_piercing")
        }
        "ArmorPiercing" if matches!(trigger, "CombatStart" | "RoundStart") => {
            Some("crew_scaled_armor_piercing")
        }
        "ShieldPiercing" if matches!(trigger, "CombatStart" | "RoundStart") => {
            Some("crew_scaled_shield_piercing")
        }
        "Accuracy" if matches!(trigger, "CombatStart" | "RoundStart") => {
            Some("crew_scaled_accuracy")
        }
        "ShieldHPRepair" if trigger == "RoundStart" => Some("crew_scaled_shield_repair"),
        "AllDamage" if matches!(trigger, "CombatStart" | "RoundStart") => {
            Some("crew_scaled_weapon_damage")
        }
        _ => None,
    }
}

/// Verified `op 6` (`MultiplyBaseSub`) crew-stat-scaled (`officer_stat=1/2/3`) `EnemyShip`
/// abilities:
/// - `ShieldHPRepair`: flat enemy shield drain per trigger (verified against 2026-11-26 Fight C
///   + 1-round reset captures; Ent-E Troi `370,176 = 8 × effective_crew_attack`).
/// - `AllDefenses` (`RoundStart` and `EnemyTakesHit`): cumulative flat reduction to opponent
///   Armor, Shield Deflection, and Dodge (RoundStart verified against 2026-12-29 T10 L50 S.S.
///   Revenant vs L58 Borg Type 03.2 for Toli; EnemyTakesHit per-weapon-attack stepping verified
///   against 2026-12-29 T9 L45 Stella vs L40 Exchange High Security Vault for Changeling Kira).
fn crew_scaled_op6_stat_name(modifier: &str, a: &CanonicalAbility) -> Option<&'static str> {
    let op = a.operation.as_deref().unwrap_or("");
    if !op.eq_ignore_ascii_case("MultiplyBaseSub") {
        return None;
    }
    a.attributes
        .as_deref()
        .and_then(officer_stat_from_canonical_attributes)?;
    if !matches!(a.target.as_deref(), Some("EnemyShip" | "EnemyAllShips")) {
        return None;
    }
    let trigger = a.trigger.as_deref()?;
    match modifier {
        "ShieldHPRepair"
            if matches!(trigger, "RoundStart" | "EnemyTakesHit" | "HullDamageTaken") =>
        {
            Some("crew_scaled_enemy_shield_drain")
        }
        "AllDefenses" if matches!(trigger, "RoundStart" | "EnemyTakesHit") => {
            Some("crew_scaled_enemy_all_defenses_sub")
        }
        _ => None,
    }
}

fn map_modifier(modifier: &str, a: &CanonicalAbility) -> Option<MappedEffect> {
    let val = a.value_by_rank.first().copied().unwrap_or(0.0);
    let op = a.operation.as_deref().unwrap_or("Add");
    let chance = a.chance_by_rank.first().copied().unwrap_or(1.0);

    if let Some(crew_stat_key) =
        crew_scaled_op5_stat_name(modifier, a).or_else(|| crew_scaled_op6_stat_name(modifier, a))
    {
        return Some(MappedEffect::StatModify(
            crew_stat_key.into(),
            "add".into(),
            val,
        ));
    }

    // These source abilities require combat operations or target/trigger
    // semantics not yet represented by the runtime. Retain their coefficients
    // and proc chances for per-crew diagnostics instead of applying a known
    // wrong damage, mitigation or regeneration proxy.
    let crew_scaled = a
        .attributes
        .as_deref()
        .and_then(officer_stat_from_canonical_attributes)
        .is_some();
    let supported_ortegas_defense = modifier == "AllDefenses"
        && a.ability_id.as_deref() == Some("2416006584")
        && op.eq_ignore_ascii_case("MultiplyBaseAdd")
        && a.attributes
            .as_deref()
            .and_then(officer_stat_from_canonical_attributes)
            == Some(OfficerStat::Health);
    let supported_charvanek_armor_piercing = modifier == "ArmorPiercing"
        && a.ability_id.as_deref() == Some("2825675256")
        && op.eq_ignore_ascii_case("MultiplyBaseAdd")
        && a.attributes
            .as_deref()
            .and_then(officer_stat_from_canonical_attributes)
            == Some(OfficerStat::Health);
    let supported_self_armor_piercing = modifier == "ArmorPiercing"
        && op.eq_ignore_ascii_case("MultiplyAdd")
        && a.target.as_deref() == Some("SelfShip")
        && matches!(
            a.trigger.as_deref(),
            Some("ShipLaunched" | "CombatStart" | "RoundStart" | "EnemyTakesHit")
        )
        && !crew_scaled
        && !a.chance_by_rank.is_empty()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let supported_enemy_armor_piercing_reduction = modifier == "ArmorPiercing"
        && op.eq_ignore_ascii_case("MultiplySub")
        && a.target.as_deref() == Some("EnemyShip")
        && matches!(a.trigger.as_deref(), Some("CombatStart" | "RoundStart"))
        && !crew_scaled
        && !a.chance_by_rank.is_empty()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let supported_enemy_piercing_reduction = modifier == "AllPiercing"
        && op.eq_ignore_ascii_case("MultiplySub")
        && a.target.as_deref() == Some("EnemyShip")
        && a.trigger.as_deref() == Some("CombatStart")
        && !crew_scaled
        && !a.chance_by_rank.is_empty()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let supported_self_all_piercing = modifier == "AllPiercing"
        && op.eq_ignore_ascii_case("MultiplyAdd")
        && a.target.as_deref() == Some("SelfShip")
        && matches!(
            a.trigger.as_deref(),
            Some("ShipLaunched" | "CombatStart" | "RoundStart")
        )
        && !crew_scaled
        && !a.chance_by_rank.is_empty()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let supported_self_all_defenses = modifier == "AllDefenses"
        && op.eq_ignore_ascii_case("MultiplyAdd")
        && a.target.as_deref() == Some("SelfShip")
        && !crew_scaled
        && !a.chance_by_rank.is_empty()
        && ((a.trigger.as_deref() == Some("CombatStart")
            && a.chance_by_rank
                .iter()
                .all(|chance| *chance > 0.0 && *chance <= 1.0))
            || (matches!(a.trigger.as_deref(), Some("ShipLaunched" | "RoundStart"))
                && a.chance_by_rank.iter().all(|chance| *chance == 1.0)));
    let supported_enemy_all_defenses_reduction = modifier == "AllDefenses"
        && op.eq_ignore_ascii_case("MultiplySub")
        && a.target.as_deref() == Some("EnemyShip")
        && !crew_scaled
        && !a.chance_by_rank.is_empty()
        && ((a.trigger.as_deref() == Some("CombatStart")
            && a.chance_by_rank
                .iter()
                .all(|chance| *chance > 0.0 && *chance <= 1.0))
            || (a.trigger.as_deref() == Some("RoundStart")
                && a.chance_by_rank.iter().all(|chance| *chance == 1.0)));
    let supported_reactive_bridge_officer_defense = modifier == "OfficerStatDefense"
        && op.eq_ignore_ascii_case("MultiplyAdd")
        && a.target.as_deref() == Some("SelfBridge")
        && a.trigger.as_deref() == Some("HitTaken")
        && !crew_scaled
        && !a.value_by_rank.is_empty()
        && a.chance_by_rank.len() == a.value_by_rank.len()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let supported_hendorff_hull_below_start = supported_self_all_defenses
        && a.ability_id.as_deref() == Some("1815450665")
        && a.trigger.as_deref() == Some("RoundStart")
        && a.conditions.as_slice() == ["HullHealthBelowStartOfCombat"]
        && a.attributes
            .as_deref()
            .and_then(percentage_from_canonical_attributes)
            .is_some();
    let supported_launch_officer_stat = matches!(
        modifier,
        "OfficerStatAttack" | "OfficerStatDefense" | "OfficerStatHealth" | "OfficerStatAll"
    ) && matches!(
        a.target.as_deref(),
        Some("SelfAll" | "SelfBridge" | "SelfCaptain" | "SelfOfficer")
    ) && a.trigger.as_deref() == Some("ShipLaunched")
        && op.eq_ignore_ascii_case("MultiplyAdd")
        && !crew_scaled
        && a.attributes
            .as_deref()
            .is_none_or(|attrs| attrs.trim().is_empty())
        && !a.value_by_rank.is_empty()
        && a.chance_by_rank.len() == a.value_by_rank.len()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let supported_powered_armor = modifier == "ShipArmor"
        && a.ability_id.as_deref() == Some(POWERED_ARMOR)
        && a.target.as_deref() == Some("SelfShip")
        && a.trigger.as_deref() == Some("RoundStart")
        && op.eq_ignore_ascii_case("MultiplyAdd")
        && a.conditions.as_slice() == ["HullHealthBelowStartOfCombat"]
        && a.attributes
            .as_deref()
            .and_then(percentage_from_canonical_attributes)
            .is_some()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let guaranteed =
        !a.chance_by_rank.is_empty() && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let declared_rounds = num_rounds_from_attributes(a.attributes.as_deref());
    // Self-ship percentage on one raw stat (`MultVal` pool), without crew-stat scaling.
    let self_raw_stat_bonus = op.eq_ignore_ascii_case("MultiplyAdd")
        && a.target.as_deref() == Some("SelfShip")
        && !crew_scaled
        && guaranteed;
    let at_combat_begin = matches!(a.trigger.as_deref(), Some("ShipLaunched" | "CombatStart"));
    let at_round_start = a.trigger.as_deref() == Some("RoundStart");
    let supported_enemy_weapon_damage_reduction = modifier == "AllDamage"
        && op.eq_ignore_ascii_case("MultiplySub")
        && matches!(a.target.as_deref(), Some("EnemyShip" | "EnemyAllShips"))
        && matches!(
            a.trigger.as_deref(),
            Some("CombatStart" | "RoundStart" | "HitTaken")
        )
        && !crew_scaled
        && !a.chance_by_rank.is_empty()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let supported_charvanek_hull_below_start = modifier == "AddState"
        && a.ability_id.as_deref() == Some("3930256423")
        && a.target.as_deref() == Some("EnemyShip")
        && a.trigger.as_deref() == Some("RoundStart")
        && a.conditions.as_slice() == ["HullHealthBelowStartOfCombat"]
        && a.attributes
            .as_deref()
            .and_then(percentage_from_canonical_attributes)
            .is_some();
    let supported_leslie_hull_below_start = modifier == "HullHPRepair"
        && a.ability_id.as_deref() == Some("2079302126")
        && a.target.as_deref() == Some("SelfShip")
        && a.trigger.as_deref() == Some("RoundEnd")
        && op.eq_ignore_ascii_case("MultiplyAdd")
        && !crew_scaled
        && a.conditions.iter().any(|c| {
            c.trim()
                .eq_ignore_ascii_case("HullHealthBelowStartOfCombat")
        })
        && a.attributes
            .as_deref()
            .and_then(percentage_from_canonical_attributes)
            .is_some()
        && !a.chance_by_rank.is_empty()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let supported_enemy_hull_max_drain = modifier == "HullHPRepair"
        && op.eq_ignore_ascii_case("MultiplySub")
        && matches!(a.target.as_deref(), Some("EnemyShip" | "EnemyAllShips"))
        && a.trigger.as_deref() == Some("RoundStart")
        && !crew_scaled
        && !a.chance_by_rank.is_empty()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    let supported_enemy_crit_damage_reduction = modifier == "CritDamage"
        && matches!(a.target.as_deref(), Some("EnemyShip" | "EnemyAllShips"))
        && matches!(a.trigger.as_deref(), Some("CombatStart" | "RoundStart"))
        && (op.eq_ignore_ascii_case("Sub") || op.eq_ignore_ascii_case("MultiplySub"))
        && !crew_scaled
        && !stacks_on_damage_taken(a)
        && !a.chance_by_rank.is_empty()
        && a.chance_by_rank.iter().all(|chance| *chance == 1.0);
    // The generic crit modifiers run before the roll. They cannot grant a
    // stack after a qualifying critical weapon, or reduce an opponent's
    // crit damage outside the verified damage-taken stack or CombatStart/RoundStart CDR paths.
    let unsupported_critical_shot_modifier = matches!(modifier, "CritChance" | "CritDamage")
        && a.trigger.as_deref() == Some("CriticalShotFired");
    let unsupported_enemy_crit_damage = modifier == "CritDamage"
        && a.target
            .as_deref()
            .is_some_and(|target| target.starts_with("Enemy"))
        && !(stacks_on_damage_taken(a) && op == "Sub")
        && !supported_enemy_crit_damage_reduction;
    let unsupported_source_pattern = (matches!(modifier, "OfficerStatAttack" | "OfficerStatDefense")
        && !supported_launch_officer_stat
        && !supported_reactive_bridge_officer_defense)
        || unsupported_critical_shot_modifier
        || unsupported_enemy_crit_damage
        || (modifier == "ArmorPiercing"
            && !supported_charvanek_armor_piercing
            && !supported_self_armor_piercing
            && !supported_enemy_armor_piercing_reduction)
        || (modifier == "AllPiercing"
            && !supported_enemy_piercing_reduction
            && !supported_self_all_piercing)
        || (modifier == "AllDefenses"
            && !supported_ortegas_defense
            && !supported_self_all_defenses
            && !supported_enemy_all_defenses_reduction)
        // Enemy weapon damage reductions outside the verified CombatStart/RoundStart
        // opponent-weapon pool path (e.g. SelfDefending-only Carol or HitTaken Mudd)
        // stay quarantined with diagnostics.
        || (modifier == "AllDamage"
            && op.eq_ignore_ascii_case("MultiplySub")
            && matches!(a.target.as_deref(), Some("EnemyShip" | "EnemyAllShips"))
            && !supported_enemy_weapon_damage_reduction)
        // Flat Add officer-stat rows (e.g. Origins trio) and non-launch seat-scoped rows
        // stay quarantined until verified.
        || (matches!(modifier, "OfficerStatAll" | "OfficerStatHealth")
            && ((matches!(
                a.target.as_deref(),
                Some("SelfCaptain" | "SelfBridge" | "SelfOfficer")
            ) && !supported_launch_officer_stat)
                || op.eq_ignore_ascii_case("Add")))
        || (crew_scaled && op.eq_ignore_ascii_case("MultiplyBaseAdd")
            && matches!(modifier, "AllDamage" | "ShieldPiercing" | "Shields"))
        // Crew-scaled enemy shield drains (e.g. Michael Burnham HullDamageTaken officer_stat=1)
        // require a verified officer-stat-scaled shield removal path; stay quarantined.
        || (crew_scaled && op.eq_ignore_ascii_case("MultiplyBaseSub")
            && matches!(modifier, "ShieldHPRepair" | "ShieldRegen"))
        // The start-relative hull condition is bound only for verified round-start/round-end paths
        // (Powered Armor, Hendorff, Charvanek, and Leslie).
        || (!supported_powered_armor
            && !supported_hendorff_hull_below_start
            && !supported_charvanek_hull_below_start
            && !supported_leslie_hull_below_start
            && a.conditions.iter().any(|condition| {
                condition
                    .trim()
                    .eq_ignore_ascii_case("HullHealthBelowStartOfCombat")
            }))
        // Enemy hull drains outside the verified RoundStart max-hull drain path (Tal, Severus)
        // stay quarantined with diagnostics.
        || (matches!(modifier, "HullHPRepair" | "HullRegen")
            && !supported_enemy_hull_max_drain
            && a.target.as_deref().is_some_and(|target| target.to_ascii_lowercase().contains("enemy"))
            && (op.eq_ignore_ascii_case("MultiplySub") || op.eq_ignore_ascii_case("MultiplyBaseSub")));
    if unsupported_source_pattern || matches!(a.ability_id.as_deref(), Some("4289717791")) {
        return Some(MappedEffect::StatModify(
            "unsupported_officer_effect".into(),
            "add".into(),
            val,
        ));
    }

    let result = match modifier {
        "CritChance"
            if matches!(a.target.as_deref(), Some("EnemyShip" | "EnemyAllShips"))
                && op.eq_ignore_ascii_case("Sub")
                && matches!(
                    a.trigger.as_deref(),
                    Some("CombatStart" | "RoundStart" | "CriticalShotTaken" | "EnemyTakesHit")
                ) =>
        {
            // Opponent critical chance is a different combat stat from our
            // own chance. Carry a positive reduction to the inbound path.
            MappedEffect::StatModify("hostile_crit_chance_reduction".into(), "add".into(), val)
        }
        "CritChance" if a.target.as_deref().is_some_and(|t| t.starts_with("Enemy")) => {
            // Other enemy-crit timings/operators do not have a supported
            // target-aware consumer; do not turn them into our crit bonus.
            MappedEffect::StatModify("unsupported_officer_effect".into(), "add".into(), val)
        }
        "CritChance" => MappedEffect::StatModify("crit_chance".into(), "add".into(), val),
        // Native `CritDamage` with `Sub` (Gaila, TOS Spock, Vil Winn Adami) subtracts additive
        // percentage points from the opponent's critical damage bonus; `MultiplySub` (Gossa)
        // applies a multiplicative reduction fraction to the opponent's critical damage bonus.
        "CritDamage" if supported_enemy_crit_damage_reduction => {
            let operator = if op.eq_ignore_ascii_case("MultiplySub") {
                "multiply_sub"
            } else {
                "sub"
            };
            MappedEffect::StatModify("hostile_crit_damage_reduction".into(), operator.into(), val)
        }
        // Native `CritDamage` with `MultiplyAdd` (e.g. Jean-Luc Picard) scales the critical
        // multiplier; `Add`/`Sub` rows contribute additive percentage points in the flat pool.
        "CritDamage" if op.eq_ignore_ascii_case("MultiplyAdd") => {
            MappedEffect::StatModify("crit_damage".into(), "multiply".into(), 1.0 + val)
        }
        "CritDamage" => {
            let operation = if stacks_on_damage_taken(a) && op == "Sub" { "sub" } else { "add" };
            MappedEffect::StatModify("crit_damage_flat".into(), operation.into(), val)
        }
        "AllDamage" if supported_enemy_weapon_damage_reduction => {
            MappedEffect::StatModify("opponent_weapon_damage_reduction".into(), "add".into(), val)
        }
        "AllDamage"
            if op.eq_ignore_ascii_case("MultiplyAdd")
                && a.trigger.as_deref() == Some("ShipLaunched")
                && a.target.as_deref() == Some("SelfShip")
                && a.conditions.is_empty()
                && a.attributes.as_deref().is_none_or(|s| s.trim().is_empty())
                && a.chance_by_rank.iter().all(|chance| *chance == 1.0) =>
        {
            // Native launch-time MULT weapon-damage percentages (e.g. SNW D'Chok
            // +3000%, Beckett Mariner +180%, Carol +40%) join research/building/crew
            // Attack in the single `1 + MULT` pool rather than multiplying it again.
            MappedEffect::StatModify("weapon_damage_additive_pool".into(), "add".into(), val)
        }
        "AllDamage" => {
            let (op_str, v) = if op.eq_ignore_ascii_case("MultiplyAdd") {
                ("multiply", 1.0 + val)
            } else {
                ("add", val)
            };
            MappedEffect::StatModify("weapon_damage".into(), op_str.into(), v)
        }
        "OfficerStatAttack" if supported_launch_officer_stat => {
            // Crew Attack is a rating input for ship breakpoints; seat scope is preserved on target.
            MappedEffect::StatModify("officer_attack".into(), "add".into(), val)
        }
        // Accuracy, Shield Piercing, Armor and Dodge percentages each join the shared raw pool of
        // their own stat. A round-start row without a duration stacks every round.
        "Accuracy" if self_raw_stat_bonus && (at_combat_begin || at_round_start) => {
            let stat = if at_round_start && declared_rounds.is_none() {
                "cumulative_base_accuracy_bonus"
            } else {
                "base_accuracy_bonus"
            };
            MappedEffect::StatModify(stat.into(), "add".into(), val)
        }
        "ShieldPiercing" if self_raw_stat_bonus && at_combat_begin => {
            MappedEffect::StatModify("base_shield_piercing_bonus".into(), "add".into(), val)
        }
        "OfficerStatDefense" if supported_launch_officer_stat => {
            MappedEffect::StatModify("officer_defense".into(), "add".into(), val)
        }
        "OfficerStatDefense" if supported_reactive_bridge_officer_defense => {
            MappedEffect::StatModify("reactive_bridge_officer_defense".into(), "add".into(), val)
        }
        "ShipArmor" if supported_powered_armor || (self_raw_stat_bonus && at_combat_begin) => {
            MappedEffect::StatModify("base_armor_bonus".into(), "add".into(), val)
        }
        "ShipDodge"
            if self_raw_stat_bonus
                && (at_combat_begin
                    || (a.trigger.as_deref() == Some("ShieldsDepleted")
                        && declared_rounds.is_none())) =>
        {
            MappedEffect::StatModify("base_dodge_bonus".into(), "add".into(), val)
        }
        "ShipDodge"
            if op.eq_ignore_ascii_case("MultiplySub")
                && a.target.as_deref() == Some("EnemyShip")
                && a.trigger.as_deref() == Some("RoundEnd")
                && !crew_scaled
                && guaranteed
                && declared_rounds.is_none() =>
        {
            // Mara: every eligible round end removes more of the target's base Dodge.
            MappedEffect::StatModify(
                "cumulative_hostile_base_dodge_reduction".into(),
                "add".into(),
                val,
            )
        }
        "OfficerStatHealth" => {
            if op.eq_ignore_ascii_case("MultiplyAdd") {
                MappedEffect::StatModify("officer_health".into(), "add".into(), val)
            } else if op.eq_ignore_ascii_case("MultiplySub")
                || op.eq_ignore_ascii_case("MultiplyBaseSub")
            {
                MappedEffect::StatModify("officer_health".into(), "add".into(), -val)
            } else {
                MappedEffect::StatModify("officer_health".into(), "multiply".into(), val)
            }
        }
        "OfficerStatAll" => {
            let (operator, v) = if op.eq_ignore_ascii_case("MultiplySub")
                || op.eq_ignore_ascii_case("MultiplyBaseSub")
            {
                ("add".to_string(), -val)
            } else if op.eq_ignore_ascii_case("MultiplyAdd") {
                ("add".to_string(), val)
            } else {
                ("multiply".to_string(), val)
            };
            MappedEffect::StatModify("officer_stat_all".into(), operator, v)
        }
        "AllReloadSpeed" | "AllLoadSpeed" => MappedEffect::Tag(map_allreloadspeed_tag(a, op)),
        "CptManeuverEffect" => {
            let target = map_target(a);
            let operator = map_lcars_operator(a.operation.as_deref().unwrap_or("Add"));
            let stat = if target == "enemy" {
                "opponent_captain_maneuver"
            } else {
                "captain_maneuver_effect"
            };
            MappedEffect::StatModify(stat.into(), operator, val)
        }
        "AddRandomState" => MappedEffect::Tag("addrandomstate:unmapped".into()),
        "OffAbilityEffect" => MappedEffect::Tag("offabilityeffect:unmapped".into()),
        "AllDefenses" => {
            if a.ability_id.as_deref() == Some("2416006584")
                && op.eq_ignore_ascii_case("MultiplyBaseAdd")
                && a.attributes.as_deref().and_then(officer_stat_from_canonical_attributes)
                    == Some(OfficerStat::Health)
            {
                // SNW Ortegas: the coefficient applies to total crew Health at
                // combat start. Keep it deferred until the scenario has profile
                // and crew-stat conditions; it is not a percentage of Armor.
                MappedEffect::StatModify("base_mitigation_stats_per_crew_health".into(), "add".into(), val)
            } else if supported_self_all_defenses {
                let is_cumulative = a.trigger.as_deref() == Some("RoundStart")
                    && num_rounds_from_attributes(a.attributes.as_deref()).is_none();
                let stat = if is_cumulative {
                    "cumulative_base_mitigation_stats_bonus"
                } else {
                    "base_mitigation_stats_bonus"
                };
                MappedEffect::StatModify(stat.into(), "add".into(), val)
            } else if supported_enemy_all_defenses_reduction {
                let is_cumulative = a.trigger.as_deref() == Some("RoundStart")
                    && num_rounds_from_attributes(a.attributes.as_deref()).is_none();
                let stat = if is_cumulative {
                    "cumulative_hostile_base_defense_stats_reduction"
                } else {
                    "hostile_base_defense_stats_reduction"
                };
                MappedEffect::StatModify(stat.into(), "add".into(), val)
            } else if op.eq_ignore_ascii_case("MultiplySub") || op.eq_ignore_ascii_case("MultiplyBaseSub")
            {
                MappedEffect::StatModify("shield_mitigation".into(), "add".into(), -val)
            } else {
                MappedEffect::StatModify("armor".into(), "add".into(), val)
            }
        }
        "ArmorPiercing" if supported_charvanek_armor_piercing => {
            // Charvanek's bridge ability scales raw Armor Piercing by total
            // crew Health, resolved after profile and setup conditions.
            MappedEffect::StatModify("base_armor_piercing_per_crew_health".into(), "add".into(), val)
        }
        "ArmorPiercing" if supported_self_armor_piercing => {
            MappedEffect::StatModify("base_armor_piercing_bonus".into(), "add".into(), val)
        }
        "ArmorPiercing" if supported_enemy_armor_piercing_reduction => {
            MappedEffect::StatModify(
                "hostile_base_armor_piercing_reduction".into(),
                "add".into(),
                val,
            )
        }
        "AllPiercing" if supported_enemy_piercing_reduction => {
            MappedEffect::StatModify("hostile_base_piercing_stats_reduction".into(), "add".into(), val)
        }
        "AllPiercing" if supported_self_all_piercing => {
            let is_cumulative = a.trigger.as_deref() == Some("RoundStart")
                && num_rounds_from_attributes(a.attributes.as_deref()).is_none();
            let stat = if is_cumulative {
                "cumulative_base_piercing_stats_bonus"
            } else {
                "base_piercing_stats_bonus"
            };
            MappedEffect::StatModify(stat.into(), "add".into(), val)
        }
        "ArmorPiercing" | "AllPiercing" => {
            MappedEffect::StatModify("unsupported_officer_effect".into(), "add".into(), val)
        }
        "ShieldHPMax" | "HullHPMax"
            if op.eq_ignore_ascii_case("MultiplyAdd")
                && a.trigger.as_deref() == Some("ShipLaunched")
                && a.target.as_deref() == Some("SelfShip")
                && a.conditions.is_empty()
                && a.attributes.as_deref().is_none_or(|s| s.trim().is_empty())
                && a.chance_by_rank.iter().all(|chance| *chance == 1.0) =>
        {
            // Native launch-time MULT percentages join research/building/crew
            // Health in one pool. Retain the fraction separately from genuine
            // final multipliers and conditional/timed max-HP effects.
            let stat = if modifier == "HullHPMax" {
                "hull_hp_additive_pool"
            } else {
                "shield_hp_additive_pool"
            };
            MappedEffect::StatModify(stat.into(), "add".into(), val)
        }
        "ShieldHPMax" => MappedEffect::StatModify("shield_hp".into(), "multiply".into(), 1.0 + val),
        "Shields" => MappedEffect::StatModify("shield_hp".into(), "multiply".into(), val),
        "HullHPMax" => MappedEffect::StatModify("hull_hp".into(), "multiply".into(), 1.0 + val),
        "ApexShred" => MappedEffect::StatModify("apex_shred".into(), "add".into(), val),
        "ApexBarrier" => {
            let op_str = if op.eq_ignore_ascii_case("MultiplyAdd") {
                "multiply"
            } else {
                "add"
            };
            MappedEffect::StatModify("apex_barrier".into(), op_str.into(), val)
        }
        "CriticalMitigation" | "CritMitigationRating" => {
            MappedEffect::StatModify("crit_mitigation_rating".into(), "add".into(), val)
        }
        "InfusionCapacitors" => {
            MappedEffect::StatModify("infusion_capacitors".into(), "add".into(), val)
        }
        "InfusionCapacitorSpike" => {
            MappedEffect::StatModify("infusion_capacitor_spike".into(), "add".into(), val)
        }
        "PolaronMitigation" => {
            MappedEffect::StatModify("polaron_mitigation".into(), "add".into(), val)
        }
        "PolaronMitigationMultiplier" => {
            MappedEffect::StatModify("polaron_mitigation_multiplier".into(), "add".into(), val)
        }
        "ShieldMitigation" => {
            if op.eq_ignore_ascii_case("MultiplySub")
                && matches!(a.target.as_deref(), Some("EnemyShip" | "EnemyAllShips"))
            {
                MappedEffect::StatModify("shield_mitigation_bypass".into(), "sub".into(), val)
            } else {
                MappedEffect::StatModify(
                    "shield_mitigation".into(),
                    map_lcars_operator(op),
                    val,
                )
            }
        }
        "IsolyticDamage" => MappedEffect::StatModify("isolytic_damage".into(), "add".into(), val),
        // SNW Pelia: less Isolytic Damage taken, on top of the Isolytic Defense division.
        "IsolyticDefense"
            if op.eq_ignore_ascii_case("Sub")
                && a.target.as_deref() == Some("EnemyShip")
                && (at_combat_begin || at_round_start)
                && guaranteed =>
        {
            MappedEffect::StatModify("hostile_isolytic_damage_reduction".into(), "add".into(), val)
        }
        "IsolyticDefense"
            if op.eq_ignore_ascii_case("Add") && a.target.as_deref() == Some("SelfShip") =>
        {
            MappedEffect::StatModify("isolytic_defense".into(), "add".into(), val)
        }
        "IsolyticCascade" | "IsolyticCascadeDamage" => {
            MappedEffect::StatModify("isolytic_cascade_damage".into(), "add".into(), val)
        }
        // `MultiplyAdd` scales a weapon's shots; `Add` grants that many shots to every weapon.
        "ShotsPerAttack" if op.eq_ignore_ascii_case("MultiplyAdd") => {
            MappedEffect::StatModify("shots_per_attack".into(), "add".into(), val)
        }
        "ShotsPerAttack" if op.eq_ignore_ascii_case("Add") => {
            MappedEffect::StatModify("flat_shots".into(), "add".into(), val)
        }
        "ArmadaLoot" => MappedEffect::Tag("armadaloot:non_combat".into()),
        "ShieldHPRepair" | "ShieldRegen" => MappedEffect::StatModify(
            if is_shield_max_fraction_ability(a) {
                "shield_regen_max_fraction".into()
            } else {
                "shield_regen".into()
            },
            // Honor canonical operation: enemy drains are `MultiplySub`/`MultiplyBaseSub` (→ `sub`,
            // compiled to DefenderShieldDrainPerRound); self repairs are `MultiplyAdd`/`Add`.
            // Hardcoding `add` here was wrong for drains (only SNW Sam Kirk was hand-fixed).
            map_lcars_operator(a.operation.as_deref().unwrap_or("Add")),
            val,
        ),
        // Fraction of hull damage taken last round; engine applies at round start.
        "HullRepair" => {
            MappedEffect::StatModify("hull_hp_repair_prev_round".into(), "add".into(), val)
        }
        // Fraction of gross shield damage taken last round; engine applies at round start.
        "ShieldRepairPrevRound" => {
            MappedEffect::StatModify("shield_hp_repair_prev_round".into(), "add".into(), val)
        }
        "HullHPRepair" | "HullRegen" if supported_leslie_hull_below_start => {
            MappedEffect::StatModify("hull_hp_repair_max_fraction".into(), "add".into(), val)
        }
        "HullHPRepair" | "HullRegen" if supported_enemy_hull_max_drain => {
            MappedEffect::StatModify("defender_hull_max_drain_per_round".into(), "add".into(), val)
        }
        "HullHPRepair" | "HullRegen" => MappedEffect::StatModify(
            "hull_hp_repair".into(),
            // Honor canonical operation (enemy hull drains use `MultiplySub`/`MultiplyBaseSub`).
            map_lcars_operator(a.operation.as_deref().unwrap_or("Add")),
            val,
        ),
        "AddState" => {
            let attrs = a.attributes.as_deref().unwrap_or("");
            match add_state_type_from_attributes(attrs) {
                Some(st) => MappedEffect::State(st, chance),
                None => MappedEffect::Tag(format!("add_state:{}", modifier.to_lowercase())),
            }
        }
        // Modifiers known to be out-of-combat (economy, travel, post-combat rewards, loot drops,
        // ability-side resources). Adding to this list is preferred to the `:unmapped` fallback —
        // it removes them from `validate_data --coverage` noise so combat-relevant drops surface.
        // Verify a candidate is non-combat (i.e. has no in-fight effect on damage / hull / shield /
        // hit chance / proc chance) before adding it here.
        "MiningRate"
        | "MiningReward"
        | "CargoCapacity"
        | "CargoProtection"
        | "FactionPointsGain"
        | "PveChestLootMultiplierLimitedResources"
        | "HostileLoot"
        | "CombatScavenger"
        | "SkillCloakingDuration"
        | "SkillCloakingCooldown"
        | "SkillCuttingBeamPvPBaseDamagePercentage"
        | "SkillCuttingBeamAbilityCost"
        | "Omega13Cooldown"
        | "VoyagerAsaCE"
        | "WarpSpeed"
        | "WarpDistance"
        | "ImpulseSpeed"
        | "JumpAndTowCostEff"
        | "RepairTime"
        | "RepairCostsPost"
        | "CombatXPReward"
        | "CombatPveRewards"
        | "CombatDilithiumReward"
        | "CombatParsteelReward"
        | "CombatTritaniumReward"
        | "TrelliumRewards"
        | "ActianVenomAndNanoprobeLoot"
        | "ArtifactTokenLoot"
        | "BrokenShipPartsLoot"
        | "GornHostileVolatileLoot"
        | "HirogenRelicAndBiotoxinLoot"
        | "WokAugmentAllLootRewards"
        | "XindiHostileLoot"
        // June 2026 batch (Emerald Chain / Starfleet Academy): loot, repair, and overworld
        // cutting-beam economy modifiers with no in-fight effect on damage / hull / shield.
        | "TechnologicalDistinctivenessLoot" // Jirali (bridge): cutting-beam loot.
        | "CuttingBeamCharge" // Jirali (captain): extra Borg Cube cutting-beam charge.
        | "RepairSpeedCascade" // Jirali (below): ship repair-speed cascade.
        | "OutpostMedalsAndPlunderLoot"
        // Update 96 batch (Ra'Ul Reaver / Planetfall): sigma raid proportions & Polaron Ion loot.
        | "SigmaDilithiumRaidProportion" // Rose Harper (bridge): Ra'Ul Reaver sigma-dilithium raid proportion.
        | "SigmaTritaniumRaidProportion" // Toryn (bridge): Ra'Ul Reaver sigma-tritanium raid proportion.
        | "PolaronIonsLoot" => {
            // Planetfall Uhura (below): Polaron Ions loot from Polaron-equipped FKR Hostiles.
            MappedEffect::Tag(format!("{}:non_combat", modifier.to_lowercase()))
        }
        _ => MappedEffect::Tag(format!("{}:unmapped", modifier.to_lowercase())),
    };

    Some(result)
}

fn map_trigger(canonical: &str) -> &'static str {
    match canonical {
        "ShipLaunched" => "passive",
        "CombatStart" => "on_combat_start",
        "RoundStart" => "on_round_start",
        "RoundEnd" => "on_round_end",
        "CriticalShotFired" => "on_critical",
        // Preserve the source distinction so finite post-weapon grants do not
        // get confused with ordinary AttackPhase buffs in the canonical IR.
        "EnemyTakesHit" => "EnemyTakesHit",
        // HitTaken is an incoming hit event; retain the source token so the resolver can
        // place it in DefensePhase instead of the outbound AttackPhase used by on_hit.
        "HitTaken" => "HitTaken",
        // The source event names whose shields went down. The effect may land on either ship
        // (Uhura delays the enemy when her own shields break), so don't infer it from the target.
        "ShieldsDepleted" => "on_own_shield_break",
        "TargetShieldsDepleted" => "on_enemy_shield_break",
        // Incoming weapon-volley triggers resolve in DefensePhase via `ReactiveDamageTaken`
        // (once per qualifying incoming weapon volley at `after_damage_taken`).
        "HullDamageTaken" => "on_hull_damage_taken",
        "ShieldDamageTaken" => "on_shield_damage_taken",
        "CriticalShotTaken" => "on_critical_shot_taken",
        // BattleWon is a post-victory overworld/multi-fight buff (not in-combat Kill).
        // Keep visible to the adapter's unknown-trigger drop report until matching timing exists.
        "BattleWon" => "unsupported_BattleWon",
        "Kill" | "EnemyKilled" => "on_kill",
        // Unknown and out-of-combat triggers must not become unconditional combat passives.
        // The resolver reports and drops this unsupported timing instead.
        _ => "unknown_trigger",
    }
}

fn map_lcars_operator(op: &str) -> String {
    match op.trim().to_ascii_lowercase().as_str() {
        "sub" | "multiplysub" | "multiply_sub" | "mul_sub" => "sub".to_string(),
        "multiplyadd" | "multiply_add" | "mul_add" => "multiply".to_string(),
        "multiply" | "mul" => "multiply".to_string(),
        "set" => "set".to_string(),
        other => other.to_string(),
    }
}

/// STFC `AllReloadSpeed` / `AllLoadSpeed`: enemy `Add` delays defender fire; self `Sub` recharges attacker weapons.
fn map_allreloadspeed_tag(a: &CanonicalAbility, op: &str) -> String {
    let target = map_target(a);
    let op_l = op.trim().to_ascii_lowercase();
    if target == "enemy"
        && (op_l == "add" || op_l == "multiplyadd" || op_l == "multiply_add" || op_l == "mul_add")
    {
        "allreloadspeed:enemy_delay".into()
    } else if target == "self"
        && (op_l == "sub" || op_l == "multiplysub" || op_l == "multiply_sub" || op_l == "mul_sub")
    {
        "allreloadspeed:self_recharge".into()
    } else {
        eprintln!(
            "warning: unmapped AllReloadSpeed/AllLoadSpeed target={target} op={op} officer ability={:?}",
            a.ability_id
        );
        "allreloadspeed:unmapped".into()
    }
}

fn reload_speed_tag_duration(a: &CanonicalAbility) -> LcarsDuration {
    num_rounds_from_attributes(a.attributes.as_deref())
        .map(|n| LcarsDuration::Rounds { rounds: n })
        .or_else(|| {
            a.value_by_rank.first().copied().and_then(|v| {
                if v.is_finite() && (1.0..=10.0).contains(&v) && (v - v.round()).abs() < 1e-9 {
                    Some(LcarsDuration::Rounds {
                        rounds: v.round() as u32,
                    })
                } else {
                    None
                }
            })
        })
        .unwrap_or(LcarsDuration::Rounds { rounds: 1 })
}

fn map_target(a: &CanonicalAbility) -> &'static str {
    let t = a.target.as_deref().unwrap_or("").to_lowercase();
    let is_officer_stat = a
        .modifier
        .as_deref()
        .is_some_and(|m| m.starts_with("OfficerStat"));
    if t.contains("enemybridge") {
        "enemy_bridge"
    } else if t.contains("enemy") {
        "enemy"
    } else if is_officer_stat && t == "selfbridge" {
        "self_bridge"
    } else if is_officer_stat && t == "selfcaptain" {
        "self_captain"
    } else if is_officer_stat && t == "selfofficer" {
        "self_officer"
    } else {
        "self"
    }
}

fn scaling_from_ranks(
    value_by_rank: &[f64],
    chance_by_rank: &[f64],
    _modifier: &str,
    attributes: Option<&str>,
) -> Option<LcarsScaling> {
    if value_by_rank.is_empty() && chance_by_rank.is_empty() {
        return None;
    }

    let max_rank = value_by_rank.len().max(chance_by_rank.len()).max(1) as u8;
    let values = if !value_by_rank.is_empty() {
        Some(value_by_rank.to_vec())
    } else {
        None
    };

    let chance_values = if !chance_by_rank.is_empty() {
        Some(chance_by_rank.to_vec())
    } else {
        None
    };

    Some(LcarsScaling {
        base: None,
        per_rank: None,
        max_rank: Some(max_rank),
        base_chance: None,
        values,
        chance_values,
        officer_stat: if value_by_rank.is_empty() {
            None
        } else {
            attributes.and_then(officer_stat_from_canonical_attributes)
        },
    })
}

#[cfg(test)]
mod build_model_tests {
    use super::*;
    use crate::lcars::LcarsFile;

    #[test]
    fn changed_squadron_source_keeps_upstream_stats_and_only_the_base_captain_value() {
        let dir = std::env::temp_dir().join(format!("officer-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&dir).unwrap();
        let filename = "246324659.json";
        let mut raw = fs::read(Path::new(DEFAULT_OFFICER_DATA_DIR).join(filename)).unwrap();
        // Valid JSON, different bytes. Do not assume a reviewed class or synergy curve.
        raw.push(b' ');
        fs::write(dir.join(filename), raw).unwrap();
        let officers = crate::lcars::index_lcars_officers_by_id(
            build_officer_model(
                Path::new(DEFAULT_INPUT),
                Path::new(DEFAULT_SUMMARY),
                Path::new(DEFAULT_TRANSLATIONS),
                &dir,
                true,
            )
            .unwrap(),
        );
        fs::remove_file(dir.join(filename)).unwrap();
        fs::remove_dir(dir).unwrap();
        let una = "planetfall-una-ef6aea";
        assert!(officers[una].native_synergy.is_none());
        assert_eq!(officers[una].stats_at_level(1).unwrap().attack, 168.0);
        let buffs = crate::lcars::resolve_crew_to_buff_set(
            una,
            &[],
            &[],
            &officers,
            &crate::lcars::ResolveOptions {
                tier: Some(5),
                ..Default::default()
            },
        );
        assert_eq!(
            buffs.crew.seats[0].ability.effect,
            crate::combat::AbilityEffect::PolaronMitigation(200_000.0)
        );
    }

    #[test]
    fn native_captain_synergy_requires_upstream_captain_identity_and_complete_values() {
        let mut canonical: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "slot":"captain", "ability_id":"123", "value_by_rank":[0.4,0.4,0.8],
            "chance_by_rank":[1,1,1]
        }))
        .unwrap();
        let mut source: UpstreamCaptainAbility = serde_json::from_value(serde_json::json!({
            "id":123, "ranked_is_value_chance":0,
            "values":[{"value":0.4,"chance":1},{"value":0.4,"chance":1},
                {"value":0.8,"chance":1},{"value":0,"chance":0},{"value":0,"chance":0}]
        }))
        .unwrap();
        assert!(captain_source_matches(&canonical, &source));
        source.values[4].chance = 1.0;
        assert!(
            captain_source_matches(&canonical, &source),
            "unreachable omitted tail chance does not select a rank"
        );
        canonical.chance_by_rank.extend([0.0, 0.0]);
        assert!(
            !captain_source_matches(&canonical, &source),
            "explicit extra samples must still match"
        );
        canonical.chance_by_rank.truncate(3);
        canonical.slot = "officer".into();
        assert!(
            !captain_source_matches(&canonical, &source),
            "three rank values are not synergy"
        );
        canonical.slot = "captain".into();
        canonical.ability_id = Some("124".into());
        assert!(!captain_source_matches(&canonical, &source));
        canonical.ability_id = Some("123".into());
        canonical.value_by_rank[2] = 0.9;
        assert!(!captain_source_matches(&canonical, &source));
        canonical.value_by_rank[2] = 0.8;
        canonical.chance_by_rank[1] = 0.5;
        assert!(!captain_source_matches(&canonical, &source));
    }

    #[test]
    fn native_captain_synergy_pike_source_variants_resolve_all_seats_without_rank_curves() {
        use crate::combat::AbilityEffect;
        use crate::lcars::{index_lcars_officers_by_id, resolve_crew_to_buff_set, ResolveOptions};
        let mut officers = index_lcars_officers_by_id(build_officer_model_default().unwrap());
        let id_for = |name: &str| {
            officers
                .values()
                .find(|o| o.name == name)
                .unwrap()
                .id
                .clone()
        };
        let captain_key = id_for("Pike");
        let left_key = id_for("Moreau");
        let right_key = id_for("Leslie");
        let captain_id = captain_key.as_str();
        let left_id = left_key.as_str();
        let right_id = right_key.as_str();
        let pike = &officers[captain_id];
        let native = pike
            .native_synergy
            .as_ref()
            .expect("byte-bound native identity");
        assert_eq!(native.identity.group_id, 7);
        assert_eq!(native.identity.officer_class, 1);
        assert_eq!(native.captain_variants.len(), 9);
        let bridge = [left_id.to_string(), right_id.to_string()];
        let boost = |officers: &HashMap<String, LcarsOfficer>, bridge: &[String], rank| {
            let buffs = resolve_crew_to_buff_set(
                captain_id,
                bridge,
                &[],
                officers,
                &ResolveOptions {
                    tier: Some(rank),
                    ..Default::default()
                },
            );
            let boosts: Vec<f64> = buffs
                .crew
                .seats
                .iter()
                .filter_map(|seat| match seat.ability.effect {
                    AbilityEffect::BridgeAbilityEffectivenessBonus(v)
                        if seat.officer_id.as_deref() == Some(captain_id) =>
                    {
                        Some(v)
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(boosts.len(), 1);
            boosts[0]
        };
        for rank in 1..=5 {
            assert!((boost(&officers, &bridge, rank) - 2.0).abs() < 1e-12);
        }
        assert!((boost(&officers, &[], 4) - 0.4).abs() < 1e-12);
        assert!((boost(&officers, &[left_id.into(), left_id.into()], 4) - 1.2).abs() < 1e-12);
        assert!((boost(&officers, &[captain_id.into(), right_id.into()], 4) - 1.2).abs() < 1e-12);
        for left in 0..3 {
            for right in 0..3 {
                for (id, index, different_class) in [(left_id, left, 2), (right_id, right, 3)] {
                    let identity = &mut officers
                        .get_mut(id)
                        .unwrap()
                        .native_synergy
                        .as_mut()
                        .unwrap()
                        .identity;
                    identity.group_id = if index == 0 { 8 } else { 7 };
                    identity.officer_class = if index == 1 { 1 } else { different_class };
                }
                let add = |index| {
                    if index == 0 {
                        0.0
                    } else if index == 1 {
                        0.4
                    } else {
                        0.8
                    }
                };
                assert!(
                    (boost(&officers, &bridge, 4) - (0.4 + add(left) + add(right))).abs() < 1e-12
                );
            }
        }
        // Post-load customization invalidates only the cached captain variants,
        // without requiring callers to know or clear source metadata.
        let source_captain = officers[captain_id].captain_ability.clone().unwrap();
        let mut renamed = source_captain.clone();
        renamed.name = "custom captain".into();
        officers.get_mut(captain_id).unwrap().captain_ability = Some(renamed);
        assert!((boost(&officers, &bridge, 4) - 0.4).abs() < 1e-12);
        let mut same_name_edit = source_captain.clone();
        same_name_edit.effects[0].value = Some(0.65);
        officers.get_mut(captain_id).unwrap().captain_ability = Some(same_name_edit);
        assert!((boost(&officers, &bridge, 4) - 0.65).abs() < 1e-12);
        officers.get_mut(captain_id).unwrap().captain_ability = Some(source_captain);
        assert!((boost(&officers, &bridge, 4) - 2.0).abs() < 1e-12);
        // Missing/mismatched source metadata retains existing base resolution.
        officers.get_mut(captain_id).unwrap().native_synergy = None;
        assert!((boost(&officers, &bridge, 4) - 0.4).abs() < 1e-12);
    }

    /// Safety net for retiring the monolith: the in-process officer model must serialize to the
    /// committed `officers.lcars.yaml` byte-for-byte, so building in-process can't change officer
    /// resolution. (Guarded on the file still existing; once retired, this becomes a no-op.)
    #[test]
    fn build_officer_model_matches_committed_yaml() {
        let path = std::path::Path::new("data/officers/officers.lcars.yaml");
        if !path.exists() {
            return;
        }
        let built = build_officer_model_default().expect("build_officer_model_default");
        let serialized =
            serde_yaml::to_string(&LcarsFile { officers: built }).expect("serialize model");
        let committed = std::fs::read_to_string(path).expect("read committed yaml");
        assert_eq!(
            serialized, committed,
            "in-process officer model must equal the committed officers.lcars.yaml"
        );
    }
}

#[cfg(test)]
mod canonical_condition_tests {
    use super::*;

    #[test]
    fn canonical_event_triggers_do_not_alias_to_different_engine_windows() {
        let effect_for = |canonical: &str, target: &str| LcarsEffect {
            effect_type: "stat_modify".to_string(),
            stat: Some("weapon_damage".to_string()),
            target: Some(target.to_string()),
            operator: Some("add".to_string()),
            value: Some(0.1),
            trigger: Some(map_trigger(canonical).to_string()),
            duration: None,
            scaling: None,
            condition: None,
            chance: None,
            multiplier: None,
            tag: None,
            accumulate: None,
            decay: None,
        };
        let timing_for = |canonical: &str, target: &str| {
            let effect = effect_for(canonical, target);
            crate::lcars::resolver::effect_trigger_timing(&effect)
        };

        let incoming_and_victory = [
            (
                "HullDamageTaken",
                Some(crate::combat::abilities::TimingWindow::DefensePhase),
            ),
            (
                "ShieldDamageTaken",
                Some(crate::combat::abilities::TimingWindow::DefensePhase),
            ),
            (
                "CriticalShotTaken",
                Some(crate::combat::abilities::TimingWindow::DefensePhase),
            ),
            ("BattleWon", None),
            (
                "HitTaken",
                Some(crate::combat::abilities::TimingWindow::DefensePhase),
            ),
            (
                "TargetShieldsDepleted",
                Some(crate::combat::abilities::TimingWindow::ShieldBreak),
            ),
        ];
        let actual = incoming_and_victory
            .iter()
            .map(|(canonical, _)| timing_for(canonical, "self"))
            .collect::<Vec<_>>();
        let expected = incoming_and_victory
            .iter()
            .map(|(_, timing)| *timing)
            .collect::<Vec<_>>();
        assert_eq!(
            actual, expected,
            "canonical trigger timing must preserve event semantics"
        );

        let canonical = "BattleWon";
        let effect = effect_for(canonical, "self");
        let mut report = crate::lcars::effect_spec_adapter::LcarsDropReport::default();
        let spec =
            crate::lcars::effect_spec_adapter::lcars_effect_to_combat_effect_spec_with_report(
                &effect,
                "test-effect",
                "test-officer",
                "test-ability",
                None,
                None,
                0,
                Some(&mut report),
            );
        assert!(
            spec.is_none(),
            "unsupported {canonical} must not compile as another event"
        );
        assert_eq!(report.drops.len(), 1);
        assert_eq!(
            report.drops[0].reason,
            format!("unknown_trigger:unsupported_{canonical}")
        );
    }

    #[test]
    fn unsupported_canonical_trigger_does_not_become_passive() {
        assert_eq!(map_trigger("HullDamageTaken"), "on_hull_damage_taken");
        assert_eq!(map_trigger("BattleWon"), "unsupported_BattleWon");
        assert_eq!(map_trigger("CriticalShotTaken"), "on_critical_shot_taken");
        assert_eq!(map_trigger("ShieldDamageTaken"), "on_shield_damage_taken");
        assert_eq!(map_trigger("ShipRecalled"), "unknown_trigger");
        assert_eq!(map_trigger("HitTaken"), "HitTaken");
        assert_eq!(
            map_trigger("TargetShieldsDepleted"),
            "on_enemy_shield_break"
        );
    }

    #[test]
    fn unknown_condition_is_retained_as_a_fail_closed_gate() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "modifier": "AllDamage",
            "operation": "MultiplyAdd",
            "trigger": "ShipLaunched",
            "target": "SelfShip",
            "conditions": ["FutureConditionToken"],
            "value_by_rank": [0.2]
        }))
        .unwrap();
        let c = effect_condition_from_canonical(&a, "Test", "AllDamage")
            .expect("unknown gate must fail closed");
        assert_eq!(c.condition_type, "literal_false");
    }

    #[test]
    fn malformed_attribute_merged_faction_gate_is_retained_as_false() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "modifier": "AllDamage",
            "operation": "MultiplyAdd",
            "trigger": "CombatStart",
            "target": "SelfShip",
            "conditions": ["EnemyHullFaction"],
            "attributes": "faction_id=oops",
            "value_by_rank": [0.2]
        }))
        .unwrap();
        let c = effect_condition_from_canonical(&a, "Test", "AllDamage")
            .expect("malformed gate must fail closed");
        assert_eq!(c.condition_type, "literal_false");
    }

    #[test]
    fn native_launch_health_percentages_keep_additive_pool_units() {
        for (modifier, stat) in [
            ("HullHPMax", "hull_hp_additive_pool"),
            ("ShieldHPMax", "shield_hp_additive_pool"),
            ("AllDamage", "weapon_damage_additive_pool"),
        ] {
            let mut a: CanonicalAbility = serde_json::from_value(serde_json::json!({
                "slot":"below_decks", "modifier":modifier, "operation":"MultiplyAdd",
                "trigger":"ShipLaunched", "target":"SelfShip", "attributes":"",
                "conditions":[], "chance_by_rank":[1.0, 1.0], "value_by_rank":[1.7, 0.2]
            }))
            .unwrap();
            let effect = convert_ability_to_effect(&a, "Test").unwrap();
            assert_eq!(effect.stat.as_deref(), Some(stat));
            assert_eq!(effect.operator.as_deref(), Some("add"));
            assert_eq!(
                effect.value, None,
                "varying rank values resolve through the curve"
            );
            assert_eq!(
                effect.scaling.as_ref().unwrap().values.as_ref().unwrap(),
                &vec![1.7, 0.2]
            );
            // Do not broaden conditioned, timed, or different native operations
            // into the unconditional launch pool.
            a.conditions = vec!["SelfBattleship".into()];
            assert_ne!(
                convert_ability_to_effect(&a, "Test")
                    .unwrap()
                    .stat
                    .as_deref(),
                Some(stat)
            );
            a.conditions.clear();
            a.trigger = Some("CombatStart".into());
            assert_ne!(
                convert_ability_to_effect(&a, "Test")
                    .unwrap()
                    .stat
                    .as_deref(),
                Some(stat)
            );
            a.trigger = Some("ShipLaunched".into());
            a.operation = Some("MultiplyBaseAdd".into());
            assert_ne!(
                convert_ability_to_effect(&a, "Test")
                    .unwrap()
                    .stat
                    .as_deref(),
                Some(stat)
            );
        }
    }

    #[test]
    fn enemy_all_piercing_subtraction_uses_raw_fraction_channel() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "ability_id":"1471408949", "modifier":"AllPiercing", "operation":"MultiplySub",
            "trigger":"CombatStart", "target":"EnemyShip", "attributes":"max_level=70",
            "conditions":["TargetMaxLevel","EnemyHostile","TargetNotArmada"],
            "value_by_rank":[0.3,0.4,0.5,0.6,0.7], "chance_by_rank":[1,1,1,1,1]
        }))
        .unwrap();
        let effect = convert_ability_to_effect(&a, "Moreau").unwrap();
        assert_eq!(
            effect.stat.as_deref(),
            Some("hostile_base_piercing_stats_reduction")
        );
        assert!(
            effect.condition.is_some(),
            "native level/hostile/Armada gates must survive"
        );
        assert_eq!(
            transform_canonical_to_lcars_value("AllPiercing", "MultiplySub", 0.7),
            0.7
        );
    }

    #[test]
    fn additive_crit_damage_maps_to_flat_bonus_key() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "modifier": "CritDamage",
            "operation": "Add",
            "trigger": "ShipLaunched",
            "target": "SelfShip",
            "value_by_rank": [0.08]
        }))
        .unwrap();
        match map_modifier("CritDamage", &a).expect("mapped") {
            MappedEffect::StatModify(stat, operator, value) => {
                assert_eq!(stat, "crit_damage_flat");
                assert_eq!(operator, "add");
                assert_eq!(value, 0.08);
            }
            _ => panic!("unexpected mapping type"),
        }
    }

    #[test]
    fn officer_stat_multiply_add_is_an_additive_fraction_for_rating_aggregation() {
        for modifier in ["OfficerStatAll", "OfficerStatHealth"] {
            let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
                "modifier": modifier,
                "operation": "MultiplyAdd",
                "trigger": "ShipLaunched",
                "target": "SelfShip",
                "value_by_rank": [0.08]
            }))
            .unwrap();
            match map_modifier(modifier, &a).expect("mapped") {
                MappedEffect::StatModify(_, operator, value) => {
                    assert_eq!(operator, "add", "{modifier} uses additive rating pool");
                    assert_eq!(value, 0.08, "{modifier} stores bonus fraction");
                }
                _ => panic!("unexpected mapping type"),
            }
        }
    }

    #[test]
    fn add_state_canonical_attributes_map_morale() {
        assert_eq!(
            add_state_type_from_attributes("num_rounds=1, state=8"),
            Some(StateType::Morale)
        );
        assert_eq!(
            add_state_type_from_attributes("num_rounds=3, state=4"),
            Some(StateType::HullBreach)
        );
    }

    #[test]
    fn add_state_does_not_treat_state_20_as_burning() {
        assert_eq!(add_state_type_from_attributes("state=20"), None);
    }

    #[test]
    fn faction_id_from_attributes_parses_typical_row() {
        assert_eq!(
            super::faction_id_from_canonical_attributes("faction_id=1750120904, officer_stat=3"),
            Some(1750120904_i64)
        );
        assert_eq!(
            super::faction_id_from_canonical_attributes("officer_stat=3"),
            None
        );
    }

    #[test]
    fn percentage_from_attributes_parses_and_clamps() {
        assert_eq!(
            super::percentage_from_canonical_attributes("percentage=0.7, foo=1"),
            Some(0.7)
        );
        assert_eq!(
            super::percentage_from_canonical_attributes("percentage=2.5"),
            Some(1.0)
        );
        assert_eq!(
            super::percentage_from_canonical_attributes("percentage=-0.2"),
            Some(0.0)
        );
        assert_eq!(super::percentage_from_canonical_attributes("foo=1"), None);
    }

    #[test]
    fn battle_types_from_attributes_parses_and_dedups() {
        assert_eq!(
            super::battle_types_from_canonical_attributes("battle_types=[9, 4, 4, 2]"),
            Some(vec![2, 4, 9])
        );
        assert_eq!(
            super::battle_types_from_canonical_attributes("foo=1,battle_types=[4]"),
            Some(vec![4])
        );
        assert_eq!(super::battle_types_from_canonical_attributes("foo=1"), None);
    }

    #[test]
    fn max_level_from_attributes_parses() {
        assert_eq!(
            super::max_level_from_canonical_attributes("max_level=70"),
            Some(70)
        );
        assert_eq!(
            super::max_level_from_canonical_attributes("foo=1,max_level=51"),
            Some(51)
        );
        assert_eq!(super::max_level_from_canonical_attributes("foo=1"), None);
    }

    #[test]
    fn officer_stat_from_attributes_maps_stfc_ids() {
        assert_eq!(
            super::officer_stat_from_canonical_attributes("num_rounds=1, officer_stat=1"),
            Some(OfficerStat::Attack)
        );
        assert_eq!(
            super::officer_stat_from_canonical_attributes("officer_stat=2"),
            Some(OfficerStat::Defense)
        );
        assert_eq!(
            super::officer_stat_from_canonical_attributes("officer_stat=3"),
            Some(OfficerStat::Health)
        );
        assert_eq!(
            super::officer_stat_from_canonical_attributes("officer_stat=99"),
            None
        );
        assert_eq!(super::officer_stat_from_canonical_attributes("foo=1"), None);
    }

    #[test]
    fn scaling_from_ranks_emits_officer_stat_clause() {
        let scaling = super::scaling_from_ranks(
            &[15.0, 25.0],
            &[1.0, 1.0],
            "AllDefenses",
            Some("officer_stat=3"),
        )
        .expect("scaling");
        assert_eq!(scaling.officer_stat, Some(OfficerStat::Health));
    }

    #[test]
    fn accuracy_percentages_join_the_raw_accuracy_pool() {
        let convert = |patch: serde_json::Value| {
            let mut row = serde_json::json!({
                "ability_id": "869555258",
                "modifier": "Accuracy",
                "operation": "MultiplyAdd",
                "trigger": "RoundStart",
                "target": "SelfShip",
                "chance_by_rank": [1.0, 1.0, 1.0],
                "value_by_rank": [0.15, 0.05, 0.1],
                "conditions": []
            });
            for (key, value) in patch.as_object().unwrap() {
                row[key] = value.clone();
            }
            convert_ability_to_effect(&serde_json::from_value(row).unwrap(), "Spock")
                .expect("effect")
        };
        for (patch, stat, trigger) in [
            // Spock: "at the start of each round" and no duration stacks.
            (
                serde_json::json!({}),
                "cumulative_base_accuracy_bonus",
                "on_round_start",
            ),
            (
                serde_json::json!({"attributes": "num_rounds=1"}),
                "base_accuracy_bonus",
                "on_round_start",
            ),
            // Uhura
            (
                serde_json::json!({"trigger": "ShipLaunched"}),
                "base_accuracy_bonus",
                "passive",
            ),
        ] {
            let e = convert(patch);
            assert_eq!(e.effect_type, "stat_modify");
            assert_eq!(e.stat.as_deref(), Some(stat));
            assert_eq!(e.operator.as_deref(), Some("add"));
            assert_eq!(e.trigger.as_deref(), Some(trigger));
            let vals = e.scaling.as_ref().unwrap().values.as_ref().unwrap();
            assert_eq!(vals, &vec![0.15, 0.05, 0.1]);
        }
        // A chance roll or an enemy target has no reviewed accuracy mapping.
        for patch in [
            serde_json::json!({"chance_by_rank": [0.5, 0.5, 0.5]}),
            serde_json::json!({"target": "EnemyShip"}),
            serde_json::json!({"operation": "MultiplySub"}),
        ] {
            let e = convert(patch);
            assert_eq!(e.effect_type, "tag");
        }
    }

    #[test]
    fn curated_shield_repair_rows_emit_max_fraction_stat() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "ability_id": "3196098481",
            "modifier": "ShieldHPRepair",
            "operation": "MultiplyAdd",
            "trigger": "RoundStart",
            "target": "SelfShip",
            "chance_by_rank": [1.0, 1.0],
            "value_by_rank": [0.12, 0.16],
            "conditions": []
        }))
        .unwrap();
        let e = convert_ability_to_effect(&a, "Seska").expect("effect");
        assert_eq!(e.stat.as_deref(), Some("shield_regen_max_fraction"));

        let ordinary: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "ability_id": "not-curated",
            "modifier": "ShieldHPRepair",
            "operation": "MultiplyAdd",
            "trigger": "RoundStart",
            "target": "SelfShip",
            "chance_by_rank": [1.0],
            "value_by_rank": [10.0],
            "conditions": []
        }))
        .unwrap();
        let e = convert_ability_to_effect(&ordinary, "Other").expect("effect");
        assert_eq!(e.stat.as_deref(), Some("shield_regen"));
    }

    #[test]
    fn enemy_hull_faction_merges_with_mapped_conditions() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "modifier": "AllDamage",
            "operation": "MultiplyAdd",
            "trigger": "CombatStart",
            "target": "SelfShip",
            "conditions": ["EnemyHullFaction", "EnemyHostile"],
            "attributes": "faction_id=1750120904",
            "value_by_rank": [1.0],
            "chance_by_rank": []
        }))
        .unwrap();
        let c = super::effect_condition_from_canonical(&a, "Test", "AllDamage").expect("cond");
        assert_eq!(c.condition_type, "and");
        let kids = c.conditions.as_ref().expect("children");
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0].condition_type, "and", "compound EnemyHostile gate");
        assert_eq!(kids[1].condition_type, "defender_hull_faction_id");
        assert_eq!(kids[1].faction_id, Some(1750120904));
    }

    #[test]
    fn convert_add_state_harry_kim_style_to_morale_lcars() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "modifier": "AddState",
            "attributes": "num_rounds=1, state=8",
            "trigger": "RoundStart",
            "target": "SelfShip",
            "chance_by_rank": [0.1, 0.15, 0.3, 0.6, 1.0],
            "value_by_rank": [1.0, 1.0, 1.0, 1.0, 1.0]
        }))
        .unwrap();
        let e = convert_ability_to_effect(&a, "Harry Kim").expect("maps");
        assert_eq!(e.effect_type, "morale");
        assert_eq!(e.trigger.as_deref(), Some("on_round_start"));
        assert!(e.scaling.is_some());
        assert_eq!(
            e.scaling
                .as_ref()
                .unwrap()
                .chance_values
                .as_ref()
                .unwrap()
                .len(),
            5
        );
    }

    #[test]
    fn hull_repair_maps_to_prev_round_stat_and_round_start() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "slot": "officer",
            "trigger": "RoundEnd",
            "modifier": "HullRepair",
            "operation": "MultiplyAdd",
            "target": "SelfShip",
            "chance_by_rank": [1.0, 1.0, 1.0, 1.0, 1.0],
            "value_by_rank": [0.05, 0.1, 0.15, 0.2, 0.35],
            "conditions": []
        }))
        .unwrap();
        let e = convert_ability_to_effect(&a, "PIC Hugh").expect("effect");
        assert_eq!(e.effect_type, "stat_modify");
        assert_eq!(e.stat.as_deref(), Some("hull_hp_repair_prev_round"));
        assert_eq!(e.trigger.as_deref(), Some("on_round_start"));
        assert!(e.scaling.is_some());
        let vals = e.scaling.as_ref().unwrap().values.as_ref().unwrap();
        assert_eq!(vals.len(), 5);
        assert!((vals[0] - 0.05).abs() < 1e-9);
    }

    #[test]
    fn num_rounds_from_attributes_parses_typical_row() {
        assert_eq!(
            super::num_rounds_from_attributes(Some("num_rounds=2")),
            Some(2)
        );
        assert_eq!(
            super::num_rounds_from_attributes(Some("foo=1, num_rounds=5, bar=2")),
            Some(5)
        );
        assert_eq!(super::num_rounds_from_attributes(Some("")), None);
        assert_eq!(super::num_rounds_from_attributes(None), None);
    }

    #[test]
    fn ortegas_defense_requires_verified_operation_and_officer_stat_source() {
        let source = serde_json::json!({
            "ability_id": "2416006584", "modifier": "AllDefenses",
            "operation": "MultiplyBaseAdd", "trigger": "CombatStart", "target": "SelfShip",
            "attributes": "officer_stat=3", "value_by_rank": [18.0], "chance_by_rank": [1.0]
        });
        let effect = |value| {
            let ability: CanonicalAbility = serde_json::from_value(value).unwrap();
            convert_ability_to_effect(&ability, "SNW Ortegas").unwrap()
        };
        assert_eq!(
            effect(source.clone()).stat.as_deref(),
            Some("crew_scaled_all_defenses")
        );
        let mut wrong_operation = source.clone();
        wrong_operation["operation"] = "MultiplyAdd".into();
        assert_eq!(
            effect(wrong_operation).stat.as_deref(),
            Some("unsupported_officer_effect")
        );
        let mut defense_source = source.clone();
        defense_source["attributes"] = "officer_stat=2".into();
        assert_eq!(
            effect(defense_source).stat.as_deref(),
            Some("crew_scaled_all_defenses")
        );
        let mut missing_source = source;
        missing_source["attributes"] = "".into();
        assert_eq!(
            effect(missing_source).stat.as_deref(),
            Some("unsupported_officer_effect")
        );
    }

    #[test]
    fn multi_state_from_attributes_parses_bracket_list() {
        assert_eq!(
            super::multi_state_from_attributes(Some("multi_state=[8, 4, 2], num_rounds=3")),
            Some(vec![8, 4, 2])
        );
        assert_eq!(
            super::multi_state_from_attributes(Some("multi_state=[4,2,64]")),
            Some(vec![4, 2, 64])
        );
    }

    #[test]
    fn add_random_state_emits_chance_values_and_multi_state_weights() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "modifier": "AddRandomState",
            "operation": "Set",
            "trigger": "RoundStart",
            "target": "EnemyShip",
            "attributes": "multi_state=[8, 4, 2], num_rounds=3",
            "conditions": ["EnemyHostile"],
            "chance_by_rank": [0.4, 0.45, 0.55, 0.75, 1.0],
            "value_by_rank": [1.0, 1.0, 1.0, 1.0, 1.0]
        }))
        .unwrap();
        let e = convert_ability_to_effect(&a, "Zeph").expect("effect");
        assert_eq!(e.tag.as_deref(), Some("addrandomstate:unmapped"));
        let scaling = e.scaling.as_ref().expect("scaling");
        assert_eq!(
            scaling.chance_values.as_ref().unwrap(),
            &vec![0.4, 0.45, 0.55, 0.75, 1.0]
        );
        assert_eq!(scaling.values.as_ref().unwrap(), &vec![8.0, 4.0, 2.0]);
    }

    #[test]
    fn fcm_data_shots_maps_to_lcars_with_round_duration_and_and_condition() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "slot": "captain",
            "trigger": "RoundStart",
            "modifier": "ShotsPerAttack",
            "operation": "MultiplyAdd",
            "target": "SelfShip",
            "attributes": "num_rounds=2",
            "conditions": ["TargetNotSoloArmada", "TargetIsArmada"],
            "chance_by_rank": [1.0, 1.0, 1.0],
            "value_by_rank": [0.4, 0.3, 0.8]
        }))
        .unwrap();
        let e = convert_ability_to_effect(&a, "FCM Data").expect("effect");
        assert_eq!(e.effect_type, "stat_modify");
        assert_eq!(e.stat.as_deref(), Some("shots_per_attack"));
        assert_eq!(e.trigger.as_deref(), Some("on_round_start"));
        match e.duration.as_ref() {
            Some(LcarsDuration::Rounds { rounds }) => assert_eq!(*rounds, 2),
            other => panic!("expected rounds duration, got {other:?}"),
        }
        let cond = e.condition.as_ref().expect("cond");
        assert_eq!(cond.condition_type, "and");
        let kids = cond.conditions.as_ref().expect("kids");
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0].condition_type, "engagement_includes");
        assert_eq!(kids[0].enemy_type.as_deref(), Some("group_armadas"));
        assert_eq!(
            kids[1].condition_type, "and",
            "compound TargetIsArmada gate"
        );
    }

    #[test]
    fn fcm_data_canonical_assigns_shots_to_captain_seat_and_loot_to_bridge() {
        let model = build_officer_model_file_default().expect("default officer model");
        let fcm = model
            .officers
            .iter()
            .find(|o| o.id == "fcm-data-3b9e4d")
            .expect("FCM Data in canonical catalog");
        let cap = fcm
            .captain_ability
            .as_ref()
            .expect("FCM Data captain ability 1610205778");
        assert!(
            cap.effects
                .iter()
                .any(|e| e.stat.as_deref() == Some("shots_per_attack")),
            "expected FCM Data captain_ability to carry shots_per_attack, got {:?}",
            cap.effects
        );
        let bridge = fcm
            .bridge_ability
            .as_ref()
            .expect("FCM Data bridge ability 1470259639");
        assert!(
            bridge
                .effects
                .iter()
                .all(|e| e.stat.as_deref() != Some("shots_per_attack")),
            "FCM Data bridge_ability must not carry captain shots_per_attack: {:?}",
            bridge.effects
        );
        assert!(
            bridge
                .effects
                .iter()
                .any(|e| e.tag.as_deref() == Some("armadaloot:non_combat")),
            "expected FCM Data bridge_ability to retain armadaloot:non_combat, got {:?}",
            bridge.effects
        );
    }

    #[test]
    fn armor_piercing_abilities_route_to_single_axis_or_quarantine_never_shield_pierce() {
        let model = build_officer_model_file_default().expect("default officer model");
        let by_id = |id: &str| {
            model
                .officers
                .iter()
                .find(|o| o.id == id)
                .unwrap_or_else(|| panic!("missing officer {id}"))
        };

        // Verified single-axis ArmorPiercing pool mappings (2026-11-26 Fight E).
        for (officer_id, seat_name, expected_stat) in [
            ("azetbur-7eff22", "bridge", "base_armor_piercing_bonus"),
            ("m-ral-986e7a", "captain", "base_armor_piercing_bonus"),
            (
                "paul-stamets-4aa6ab",
                "bridge",
                "hostile_base_armor_piercing_reduction",
            ),
            ("charvanek-0f1b5c", "bridge", "crew_scaled_armor_piercing"),
            (
                "honorguard-worf-8ac58c",
                "captain",
                "unsupported_officer_effect",
            ),
        ] {
            let officer = by_id(officer_id);
            let ability = match seat_name {
                "captain" => officer.captain_ability.as_ref().expect("captain ability"),
                _ => officer.bridge_ability.as_ref().expect("bridge ability"),
            };
            assert!(
                ability
                    .effects
                    .iter()
                    .all(|e| e.stat.as_deref() != Some("shield_pierce")
                        && e.stat.as_deref() != Some("pierce")),
                "{officer_id} {seat_name} must never emit damage-through shield_pierce: {:?}",
                ability.effects
            );
            assert!(
                ability
                    .effects
                    .iter()
                    .any(|e| e.stat.as_deref() == Some(expected_stat)),
                "{officer_id} {seat_name} should map ArmorPiercing to {expected_stat}: {:?}",
                ability.effects
            );
        }
    }

    #[test]
    fn hull_health_below_targets_opponent_independently_of_effect_recipient() {
        let mut a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "slot": "officer",
            "trigger": "RoundStart",
            "modifier": "AllDamage",
            "operation": "MultiplyAdd",
            "target": "SelfShip",
            "attributes": "percentage=0.6",
            "conditions": ["HullHealthBelow"],
            "chance_by_rank": [1.0],
            "value_by_rank": [0.1]
        }))
        .unwrap();
        let c = super::effect_condition_from_canonical(&a, "Chang", "AllDamage").expect("cond");
        assert_eq!(c.condition_type, "stat_below");
        assert_eq!(c.stat.as_deref(), Some("hull_hp"));
        assert_eq!(c.threshold_pct, Some(0.6));

        a.target = Some("EnemyShip".into());
        let c = super::effect_condition_from_canonical(&a, "Dezoc", "AddState").expect("cond");
        assert_eq!(c.stat.as_deref(), Some("hull_hp"));
    }

    #[test]
    fn hull_health_below_start_and_hull_health_above_merge_with_other_conds() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "slot": "captain",
            "trigger": "RoundStart",
            "modifier": "AddState",
            "operation": "Set",
            "target": "EnemyShip",
            "attributes": "num_rounds=1, percentage=0.3, state=8",
            "conditions": ["EnemyPlayer", "HullHealthBelowStartOfCombat", "HullHealthAbove"],
            "chance_by_rank": [0.8],
            "value_by_rank": [1.0]
        }))
        .unwrap();
        let c = super::effect_condition_from_canonical(&a, "TOS Kirk", "AddState").expect("cond");
        assert_eq!(c.condition_type, "and");
        let kids = c.conditions.as_ref().expect("children");
        assert_eq!(kids.len(), 3);
        assert_eq!(kids[0].condition_type, "defender_is_player_ship");
        assert_eq!(kids[1].condition_type, "stat_above");
        assert_eq!(kids[1].stat.as_deref(), Some("hull_hp"));
        assert_eq!(kids[1].threshold_pct, Some(0.3));
        assert_eq!(kids[2].condition_type, "stat_below");
        assert_eq!(kids[2].stat.as_deref(), Some("attacker_hull_hp"));
        assert_eq!(kids[2].threshold_pct, Some(0.3));
    }

    #[test]
    fn combat_battle_type_merges_to_condition_from_attributes() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "slot": "officer",
            "trigger": "CombatStart",
            "modifier": "AllPiercing",
            "operation": "MultiplyAdd",
            "target": "SelfShip",
            "attributes": "battle_types=[4, 9, 4]",
            "conditions": ["CombatBattleType", "TargetHasHullBreach"],
            "chance_by_rank": [1.0],
            "value_by_rank": [0.1]
        }))
        .unwrap();
        let c = super::effect_condition_from_canonical(&a, "Data", "AllPiercing").expect("cond");
        assert_eq!(c.condition_type, "and");
        let kids = c.conditions.as_ref().expect("children");
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0].condition_type, "defender_hull_breach");
        assert_eq!(kids[1].condition_type, "combat_battle_type_any");
        assert_eq!(kids[1].battle_types, Some(vec![4, 9]));
    }

    #[test]
    fn target_max_level_merges_to_defender_level_condition() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "slot": "captain",
            "trigger": "CombatStart",
            "modifier": "AllDamage",
            "operation": "MultiplyAdd",
            "target": "SelfShip",
            "attributes": "max_level=70",
            "conditions": ["TargetMaxLevel", "EnemyHostile"],
            "chance_by_rank": [1.0],
            "value_by_rank": [0.2]
        }))
        .unwrap();
        let c = super::effect_condition_from_canonical(&a, "Bones", "AllDamage").expect("cond");
        assert_eq!(c.condition_type, "and");
        let kids = c.conditions.as_ref().expect("children");
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0].condition_type, "and", "compound EnemyHostile gate");
        assert_eq!(kids[1].condition_type, "defender_level_at_most");
        assert_eq!(kids[1].max, Some(70));
    }

    #[test]
    fn ent_e_data_isolytic_maps_enemy_hostile_and_target_not_armada() {
        let a: CanonicalAbility = serde_json::from_value(serde_json::json!({
            "slot": "officer",
            "trigger": "CombatStart",
            "modifier": "IsolyticCascadeDamage",
            "operation": "MultiplyAdd",
            "target": "SelfShip",
            "conditions": ["EnemyHostile", " TargetNotArmada"],
            "chance_by_rank": [1.0, 1.0, 1.0, 1.0, 1.0],
            "value_by_rank": [0.1, 0.15, 0.2, 0.3, 0.4]
        }))
        .unwrap();
        let e = convert_ability_to_effect(&a, "Ent-E Data").expect("effect");
        assert_eq!(e.stat.as_deref(), Some("isolytic_cascade_damage"));
        assert_eq!(e.trigger.as_deref(), Some("on_combat_start"));
        let cond = e.condition.as_ref().expect("cond");
        assert_eq!(cond.condition_type, "and");
        let kids = cond.conditions.as_ref().expect("kids");
        assert_eq!(kids.len(), 2);
        assert_eq!(kids[0].condition_type, "and", "compound EnemyHostile gate");
        assert_eq!(kids[1].condition_type, "not");
        let inner = kids[1].conditions.as_ref().expect("not inner")[0].clone();
        assert_eq!(inner.condition_type, "and", "compound TargetIsArmada gate");
    }

    #[test]
    fn validated_batch_officers_compile_while_unverified_rows_stay_quarantined() {
        let model = build_officer_model_file_default().expect("default officer model");
        let officers = &model.officers;

        let toli = officers
            .iter()
            .find(|o| o.id == "toli-2d704a")
            .expect("toli-2d704a");
        let toli_oa = toli.bridge_ability.as_ref().expect("toli bridge ability");
        assert!(
            toli_oa
                .effects
                .iter()
                .all(|e| e.stat.as_deref() != Some("unsupported_officer_effect")),
            "Toli bridge ability must no longer be quarantined: {:?}",
            toli_oa.effects
        );
        let toli_eff = toli_oa
            .effects
            .iter()
            .find(|e| e.stat.as_deref() == Some("crew_scaled_enemy_all_defenses_sub"))
            .expect("Toli must map to crew_scaled_enemy_all_defenses_sub");
        assert_eq!(toli_eff.trigger.as_deref(), Some("on_round_start"));
        assert_eq!(toli_eff.target.as_deref(), Some("enemy"));
        assert!(
            matches!(
                toli_eff.duration,
                Some(crate::lcars::parser::LcarsDuration::Permanent(_))
            ),
            "Toli cumulative RoundStart effect must have Permanent duration, got {:?}",
            toli_eff.duration
        );
        let scaling = toli_eff
            .scaling
            .as_ref()
            .expect("Toli must retain officer_stat_scaling");
        assert_eq!(scaling.officer_stat, Some(OfficerStat::Defense));

        // Changeling Kira (2108234991): live-verified EnemyTakesHit op 6 AllDefenses MultiplyBaseSub
        // compiles to on_hit crew_scaled_enemy_all_defenses_sub using Attack.
        let kira = officers
            .iter()
            .find(|o| o.id == "changeling-kira-666ebe")
            .expect("changeling-kira-666ebe");
        let kira_oa = kira
            .bridge_ability
            .as_ref()
            .expect("changeling kira bridge ability");
        assert!(
            kira_oa
                .effects
                .iter()
                .all(|e| e.stat.as_deref() != Some("unsupported_officer_effect")),
            "Changeling Kira bridge ability must no longer be quarantined: {:?}",
            kira_oa.effects
        );
        let kira_eff = kira_oa
            .effects
            .iter()
            .find(|e| e.stat.as_deref() == Some("crew_scaled_enemy_all_defenses_sub"))
            .expect("Changeling Kira must map to crew_scaled_enemy_all_defenses_sub");
        assert_eq!(kira_eff.trigger.as_deref(), Some("EnemyTakesHit"));
        assert_eq!(kira_eff.target.as_deref(), Some("enemy"));
        assert_eq!(
            kira_eff.scaling.as_ref().and_then(|s| s.officer_stat),
            Some(OfficerStat::Attack)
        );

        // Tal (3206018140) and Severus (1133890335) compile to DefenderHullMaxDrainPerRound,
        // while Barot (different unverified trigger/conditions) stays quarantined.
        let tal = officers
            .iter()
            .find(|o| o.id == "tal-c3e4eb")
            .expect("tal-c3e4eb");
        assert!(tal
            .bridge_ability
            .as_ref()
            .expect("tal bridge")
            .effects
            .iter()
            .any(
                |e| e.stat.as_deref() == Some("defender_hull_max_drain_per_round")
                    && e.trigger.as_deref() == Some("on_round_start")
            ));

        let severus = officers
            .iter()
            .find(|o| o.id == "severus-93daaf")
            .expect("severus-93daaf");
        assert!(severus
            .captain_ability
            .as_ref()
            .expect("severus captain")
            .effects
            .iter()
            .any(
                |e| e.stat.as_deref() == Some("defender_hull_max_drain_per_round")
                    && e.trigger.as_deref() == Some("on_round_start")
            ));

        let barot = officers
            .iter()
            .find(|o| o.id == "barot-2d7be0")
            .expect("barot-2d7be0");
        assert!(barot
            .bridge_ability
            .as_ref()
            .expect("barot bridge")
            .effects
            .iter()
            .any(|e| e.stat.as_deref() == Some("unsupported_officer_effect")));

        // Tiza & Ahvix chance-gated CombatStart AllDefenses compile cleanly with chance_values.
        let tiza = officers
            .iter()
            .find(|o| o.id == "tiza-9d38f9")
            .expect("tiza-9d38f9");
        let tiza_eff = &tiza.bridge_ability.as_ref().expect("tiza bridge").effects[0];
        assert_eq!(
            tiza_eff.stat.as_deref(),
            Some("base_mitigation_stats_bonus")
        );
        assert_eq!(tiza_eff.trigger.as_deref(), Some("on_combat_start"));
        assert!(tiza_eff
            .scaling
            .as_ref()
            .and_then(|s| s.chance_values.as_ref())
            .is_some_and(|cv| cv.len() == 5 && (cv[0] - 0.35).abs() < 1e-9));

        let ahvix = officers
            .iter()
            .find(|o| o.id == "ahvix-f90184")
            .expect("ahvix-f90184");
        let ahvix_eff = &ahvix.bridge_ability.as_ref().expect("ahvix bridge").effects[0];
        assert_eq!(
            ahvix_eff.stat.as_deref(),
            Some("hostile_base_defense_stats_reduction")
        );
        assert_eq!(ahvix_eff.trigger.as_deref(), Some("on_combat_start"));
        assert!(ahvix_eff
            .scaling
            .as_ref()
            .and_then(|s| s.chance_values.as_ref())
            .is_some_and(|cv| cv.len() == 5 && (cv[0] - 0.25).abs() < 1e-9));
    }
}
