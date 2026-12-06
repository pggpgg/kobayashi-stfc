//! Building data: normalized level → bonuses (from data.stfc.space or manual).
//! For advanced player profile: building level → stat bonuses.
//! Each bonus uses engine/LCARS stat keys and additive vs multiplicative
//! semantics consistent with syndicate combat bonuses.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use crate::combat::types::ShipType;
use lru::LruCache;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildingMode {
    Unknown,
    ShipCombat,
    StationDefense,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildingDefenderOpponent {
    Unknown,
    NpcHostile,
    PlayerShip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildingAttackerFaction {
    Unknown,
    Federation,
    Klingon,
    Romulan,
}

impl BuildingAttackerFaction {
    pub fn from_ship_faction_slug(slug: &str) -> Self {
        match slug.trim().to_ascii_lowercase().as_str() {
            "federation" | "fed" => Self::Federation,
            "klingon" | "klg" => Self::Klingon,
            "romulan" | "rom" => Self::Romulan,
            _ => Self::Unknown,
        }
    }
}

/// Fight-setup context for [`cumulative_building_bonuses_with_context`].
///
/// When [`Self::attacker_ship_type`] is `None` (building summaries, CLI tools), bonuses tagged with
/// `attacker_ship_type_*` conditions are excluded so class-scoped rows are not overstated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuildingBonusContext {
    pub ops_level: Option<u32>,
    /// Gated building bonuses require a confirmed Syndicate level.
    pub syndicate_level: Option<u32>,
    pub mode: BuildingMode,
    pub defender_opponent: BuildingDefenderOpponent,
    pub attacker_faction: BuildingAttackerFaction,
    pub attacker_tal_assigned_captain_or_bridge: bool,
    /// Resolved player hull class for the simulated attacker ship (Foundry/Science Lab shield_hp, etc.).
    pub attacker_ship_type: Option<ShipType>,
    /// Native grade-gated bonuses are excluded when the hull grade is unknown.
    pub attacker_ship_grade: Option<u32>,
    /// Distinguishes ordinary hostiles from armadas for combat-start building buffs.
    pub defender_ship_type: Option<ShipType>,
}

impl Default for BuildingBonusContext {
    fn default() -> Self {
        Self {
            ops_level: None,
            syndicate_level: None,
            mode: BuildingMode::Unknown,
            defender_opponent: BuildingDefenderOpponent::Unknown,
            attacker_faction: BuildingAttackerFaction::Unknown,
            attacker_tal_assigned_captain_or_bridge: false,
            attacker_ship_type: None,
            attacker_ship_grade: None,
            defender_ship_type: None,
        }
    }
}

/// Normalized building record (KOBAYASHI schema). One per building.
/// Stats are stored as fractional bonuses where applicable (e.g. 0.35 = +35%).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildingRecord {
    pub id: String,
    pub building_name: String,
    /// Optional provenance for this building file (e.g. "stfcspace-2026-11-30").
    #[serde(default)]
    pub data_version: Option<String>,
    /// Human-readable source description (e.g. "STFCcommunity baseline", "Manual corrections").
    #[serde(default)]
    pub source_note: Option<String>,
    pub levels: Vec<BuildingLevel>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildingLevel {
    pub level: u32,
    /// Optional Operations level band for which this row applies.
    #[serde(default)]
    pub ops_min: Option<u32>,
    #[serde(default)]
    pub ops_max: Option<u32>,
    pub bonuses: Vec<BonusEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BonusEntry {
    /// Engine/LCARS stat key (e.g. "weapon_damage", "hull_hp").
    pub stat: String,
    /// Bonus value (fractional where applicable: 0.35 = +35%).
    pub value: f64,
    /// Aggregation operator. "add" sums linearly; "multiply" stacks like
    /// (1 + current) * (1 + value) - 1. Empty defaults to "add".
    #[serde(default)]
    pub operator: String,
    /// Optional tags describing when this bonus applies (e.g. "defense_platform_only").
    #[serde(default)]
    pub conditions: Vec<String>,
    /// Optional free-form notes for edge cases or non-combat effects.
    #[serde(default)]
    pub notes: Option<String>,
}

/// Index of all buildings. Includes data_version.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildingIndex {
    #[serde(default)]
    pub data_version: Option<String>,
    #[serde(default)]
    pub source_note: Option<String>,
    pub buildings: Vec<BuildingIndexEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildingIndexEntry {
    pub id: String,
    pub building_name: String,
    /// Optional filename stem (without .json) when using bid_name scheme, e.g. "0_ops_center".
    #[serde(default)]
    pub file: Option<String>,
    /// Upstream starbase module id (`bid`). Required in committed `data/buildings/index.json`
    /// (validated by [`validate_building_index_bids`] / [`crate::data::validate::validate_buildings_dataset`]).
    /// Optional on synthetic rows (tests, legacy tooling); resolver still infers candidates from `id`/`file`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bid: Option<i64>,
}

/// Infer upstream starbase module id (`bid`) from Kobayashi `id` and optional `file` stem
/// (`{bid}_slug` scheme used by stfc.space exports).
pub fn infer_building_bid(id: &str, file: Option<&str>) -> Option<i64> {
    parse_bid_from_file_stem(file).or_else(|| parse_building_id_as_bid(id))
}

/// If `file` stem is `{digits}_…` (e.g. `50_parsteel_generator_d`), returns those digits as `bid`.
fn parse_bid_from_file_stem(file: Option<&str>) -> Option<i64> {
    let f = file?.trim();
    let (head, tail) = f.split_once('_')?;
    if head.is_empty() || !head.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if tail.is_empty() {
        return None;
    }
    head.parse().ok()
}

/// If id is `building_<number>`, returns `Some(bid)`; otherwise `None`.
fn parse_building_id_as_bid(id: &str) -> Option<i64> {
    let prefix = "building_";
    id.starts_with(prefix)
        .then(|| id[prefix.len()..].parse::<i64>().ok())?
}

/// Ensures every entry has an explicit `bid`, bids are unique, and when `id`/`file` imply a bid it
/// matches the explicit value (catches typos and drift vs filename conventions).
pub fn validate_building_index_bids(index: &BuildingIndex) -> Result<(), String> {
    let mut seen = HashSet::new();
    for e in &index.buildings {
        let Some(explicit) = e.bid else {
            return Err(format!(
                "building index entry '{}' ({}) is missing `bid`",
                e.id, e.building_name
            ));
        };
        if let Some(inferred) = infer_building_bid(&e.id, e.file.as_deref()) {
            if inferred != explicit {
                return Err(format!(
                    "building '{}': bid {} disagrees with inferred {} from id/file",
                    e.id, explicit, inferred
                ));
            }
        }
        if !seen.insert(explicit) {
            return Err(format!("duplicate bid {} in building index", explicit));
        }
    }
    Ok(())
}

pub const DEFAULT_BUILDINGS_INDEX_PATH: &str = "data/buildings/index.json";

pub fn load_building_index(path: &str) -> Option<BuildingIndex> {
    let data = fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

/// Load a building record by id. Tries `{id}.json` first, then (if index has a
/// `file` field for this id) `{file}.json`, so both legacy and bid_name naming work.
pub fn load_building_record(data_dir: &Path, id: &str) -> Option<BuildingRecord> {
    let path = data_dir.join(format!("{}.json", id));
    if let Ok(data) = fs::read_to_string(&path) {
        if let Ok(rec) = serde_json::from_str(&data) {
            return Some(rec);
        }
    }
    let index_path = data_dir.join("index.json");
    let index: BuildingIndex = serde_json::from_str(&fs::read_to_string(index_path).ok()?).ok()?;
    let entry = index.buildings.iter().find(|e| e.id == id)?;
    let file_stem = entry.file.as_deref().unwrap_or(id);
    let path = data_dir.join(format!("{}.json", file_stem));
    let data = fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

pub(crate) fn load_building_record_for_combat(
    absolute_data_dir: &Path,
    id: &str,
    index: Option<&BuildingIndex>,
) -> Option<Arc<BuildingRecord>> {
    // Preserve the legacy filename preference and reuse the index already loaded
    // for this scenario when resolving the normalized filename.
    let legacy = absolute_data_dir.join(format!("{id}.json"));
    read_cached_building_record(&legacy).or_else(|| {
        let entry = index?.buildings.iter().find(|entry| entry.id == id)?;
        let file = entry.file.as_deref().filter(|file| *file != id)?;
        read_cached_building_record(&absolute_data_dir.join(format!("{file}.json")))
    })
}

struct CachedBuildingRecord {
    bytes: Vec<u8>,
    record: Arc<BuildingRecord>,
}

fn read_cached_building_record(path: &Path) -> Option<Arc<BuildingRecord>> {
    // Re-read the small catalog files so revisions take effect immediately.
    // Comparing the bytes also handles same-size rewrites with unchanged timestamps.
    static RECORDS: OnceLock<Mutex<LruCache<PathBuf, CachedBuildingRecord>>> = OnceLock::new();
    let bytes = fs::read(path).ok()?;
    let cache = RECORDS.get_or_init(|| Mutex::new(LruCache::new(NonZeroUsize::new(256).unwrap())));
    if let Some(hit) = cache
        .lock()
        .expect("building record cache poisoned")
        .get(path)
        .filter(|hit| hit.bytes == bytes)
    {
        return Some(Arc::clone(&hit.record));
    }
    let record = Arc::new(serde_json::from_slice(&bytes).ok()?);
    cache.lock().expect("building record cache poisoned").put(
        path.to_path_buf(),
        CachedBuildingRecord {
            bytes,
            record: Arc::clone(&record),
        },
    );
    Some(record)
}

fn accumulate_bonus(out: &mut HashMap<String, f64>, stat: &str, operator: &str, value: f64) {
    let key = stat.to_string();
    let current = out.get(&key).copied().unwrap_or(0.0);
    let is_multiply = operator.eq_ignore_ascii_case("multiply")
        || operator.eq_ignore_ascii_case("mul")
        || operator.eq_ignore_ascii_case("mult");
    let new_value = if is_multiply {
        (1.0 + current) * (1.0 + value) - 1.0
    } else {
        current + value
    };
    out.insert(key, new_value);
}

fn normalize_condition(condition: &str) -> String {
    condition
        .trim()
        .to_ascii_lowercase()
        .replace(['-', ' '], "_")
}

const SYNDICATE_MINIMUM_PREFIX: &str = "syndicate_level_at_least_";

pub(crate) fn syndicate_minimum_for_condition(normalized: &str) -> Option<u32> {
    normalized
        .strip_prefix(SYNDICATE_MINIMUM_PREFIX)?
        .parse()
        .ok()
        .filter(|&level| level > 0)
}

fn level_matches_context(level: &BuildingLevel, context: &BuildingBonusContext) -> bool {
    let Some(ops_level) = context.ops_level else {
        return true;
    };

    if let Some(min) = level.ops_min {
        if ops_level < min {
            return false;
        }
    }
    if let Some(max) = level.ops_max {
        if ops_level > max {
            return false;
        }
    }
    true
}

fn condition_matches_mode(condition: &str, mode: BuildingMode) -> bool {
    let normalized = normalize_condition(condition);
    match mode {
        BuildingMode::Unknown => true,
        BuildingMode::ShipCombat => !matches!(
            normalized.as_str(),
            "station_defense"
                | "station_defense_only"
                | "starbase_defense"
                | "defense_platform"
                | "defense_platform_only"
                | "platform_only"
                | "base_defense"
        ),
        BuildingMode::StationDefense => !matches!(
            normalized.as_str(),
            "ship_combat_only" | "ship_combat" | "ships_only" | "space_combat_only"
        ),
    }
}

fn condition_matches_defender(condition: &str, opponent: BuildingDefenderOpponent) -> bool {
    let normalized = normalize_condition(condition);
    match normalized.as_str() {
        "defender_is_npc_hostile" => opponent == BuildingDefenderOpponent::NpcHostile,
        "defender_is_player_ship" => opponent == BuildingDefenderOpponent::PlayerShip,
        _ => true,
    }
}

fn condition_matches_attacker_tal(condition: &str, tal_assigned: bool) -> bool {
    let normalized = normalize_condition(condition);
    match normalized.as_str() {
        "attacker_officer_tal_not_on_bridge" => !tal_assigned,
        _ => true,
    }
}

fn condition_matches_attacker_faction(
    condition: &str,
    attacker_faction: BuildingAttackerFaction,
) -> bool {
    let normalized = normalize_condition(condition);
    match normalized.as_str() {
        "attacker_ship_faction_any_fed_klg_rom" => matches!(
            attacker_faction,
            BuildingAttackerFaction::Federation
                | BuildingAttackerFaction::Klingon
                | BuildingAttackerFaction::Romulan
        ),
        _ => true,
    }
}

fn is_attacker_ship_type_condition(normalized: &str) -> bool {
    matches!(
        normalized,
        "attacker_ship_type_battleship"
            | "attacker_ship_type_explorer"
            | "attacker_ship_type_interceptor"
            | "attacker_ship_type_survey"
            | "attacker_ship_type_armada"
    )
}

fn condition_matches_attacker_ship_type(condition: &str, ship_type: Option<ShipType>) -> bool {
    let normalized = normalize_condition(condition);
    if !is_attacker_ship_type_condition(&normalized) {
        return true;
    }
    let Some(st) = ship_type else {
        return false;
    };
    match normalized.as_str() {
        "attacker_ship_type_battleship" => st == ShipType::Battleship,
        "attacker_ship_type_explorer" => st == ShipType::Explorer,
        "attacker_ship_type_interceptor" => st == ShipType::Interceptor,
        "attacker_ship_type_survey" => st == ShipType::Survey,
        "attacker_ship_type_armada" => st == ShipType::Armada,
        _ => true,
    }
}

fn bonus_matches_context(bonus: &BonusEntry, context: &BuildingBonusContext) -> bool {
    bonus.conditions.iter().all(|condition| {
        let source_gate = match normalize_condition(condition).as_str() {
            "attacker_ship_grade_at_least_5" => {
                context.attacker_ship_grade.is_some_and(|grade| grade >= 5)
            }
            "defender_is_non_armada_hostile" => {
                context.defender_opponent == BuildingDefenderOpponent::NpcHostile
                    && context
                        .defender_ship_type
                        .is_some_and(|kind| kind != ShipType::Armada)
            }
            // Preserve the verified source row, but do not turn an unresolved
            // native scope into an unconditional bonus or a guessed hostile gate.
            "native_condition_57_unverified" => false,
            normalized if normalized.starts_with(SYNDICATE_MINIMUM_PREFIX) => {
                syndicate_minimum_for_condition(normalized)
                    .zip(context.syndicate_level)
                    .is_some_and(|(minimum, level)| level >= minimum)
            }
            _ => true,
        };
        source_gate
            && condition_matches_mode(condition, context.mode)
            && condition_matches_defender(condition, context.defender_opponent)
            && condition_matches_attacker_tal(
                condition,
                context.attacker_tal_assigned_captain_or_bridge,
            )
            && condition_matches_attacker_faction(condition, context.attacker_faction)
            && condition_matches_attacker_ship_type(condition, context.attacker_ship_type)
    })
}

#[cfg(test)]
mod client_critical_semantics_tests {
    use super::*;

    #[test]
    fn court_of_q_preserves_native_flat_units_and_quarantines_unknown_scope() {
        let court = load_building_record(Path::new("data/buildings"), "building_75").unwrap();
        let context = BuildingBonusContext {
            ops_level: Some(61),
            mode: BuildingMode::ShipCombat,
            defender_opponent: BuildingDefenderOpponent::NpcHostile,
            attacker_ship_type: Some(ShipType::Explorer),
            attacker_ship_grade: Some(1),
            defender_ship_type: Some(ShipType::Explorer),
            ..Default::default()
        };
        let hostile = cumulative_building_level_bonuses_with_context(&court, 60, &context);
        assert!(!hostile.contains_key("crit_damage"));
        assert!(!hostile.contains_key("crit_damage_flat"));
        let player = cumulative_building_level_bonuses_with_context(
            &court,
            60,
            &BuildingBonusContext {
                defender_opponent: BuildingDefenderOpponent::PlayerShip,
                ..context
            },
        );
        assert_eq!(player.get("crit_damage_flat"), Some(&2.5));
        assert!(!player.contains_key("crit_damage"));
    }

    #[test]
    fn signal_observatory_requires_g5_fkr_and_non_armada_hostile() {
        let signal = load_building_record(Path::new("data/buildings"), "building_86").unwrap();
        let context = BuildingBonusContext {
            ops_level: Some(61),
            mode: BuildingMode::ShipCombat,
            defender_opponent: BuildingDefenderOpponent::NpcHostile,
            attacker_faction: BuildingAttackerFaction::Federation,
            attacker_ship_type: Some(ShipType::Explorer),
            attacker_ship_grade: Some(5),
            defender_ship_type: Some(ShipType::Explorer),
            ..Default::default()
        };
        let eligible = cumulative_building_level_bonuses_with_context(&signal, 36, &context);
        assert_eq!(eligible.get("crit_damage_flat"), Some(&0.43));
        assert!(!eligible.contains_key("crit_damage"));
        for excluded in [
            BuildingBonusContext {
                attacker_ship_grade: Some(1),
                ..context
            },
            BuildingBonusContext {
                attacker_ship_grade: None,
                ..context
            },
            BuildingBonusContext {
                attacker_faction: BuildingAttackerFaction::Unknown,
                ..context
            },
            BuildingBonusContext {
                defender_ship_type: Some(ShipType::Armada),
                ..context
            },
            BuildingBonusContext {
                defender_ship_type: None,
                ..context
            },
        ] {
            let bonuses = cumulative_building_level_bonuses_with_context(&signal, 36, &excluded);
            assert!(!bonuses.contains_key("crit_damage_flat"), "{excluded:?}");
        }
    }
}

/// Maximum level defined in this building record (highest level in `levels`).
/// Returns 0 if levels is empty.
pub fn max_level(record: &BuildingRecord) -> u32 {
    record.levels.iter().map(|l| l.level).max().unwrap_or(0)
}

/// Combat bonuses from one building at `synced_level`, using catalog rows as **tier snapshots**.
///
/// Imported STFC building JSON lists each module tier’s **current totals** (replacing lower tiers),
/// not per-tier deltas. We therefore take bonuses only from the **highest** catalog tier that is
/// both ≤ `synced_level` (capped to the catalog’s max tier) and allowed by `ops_min`/`ops_max`
/// when ops context is set—not the sum of every lower tier row.
fn effective_building_bonuses_at_synced_level_with_context(
    record: &BuildingRecord,
    synced_level: u32,
    context: &BuildingBonusContext,
) -> HashMap<String, f64> {
    let capped = synced_level.min(max_level(record));
    let eligible: Vec<&BuildingLevel> = record
        .levels
        .iter()
        .filter(|l| l.level <= capped && level_matches_context(l, context))
        .collect();
    let Some(best_level) = eligible.iter().map(|l| l.level).max() else {
        return HashMap::new();
    };

    let mut out: HashMap<String, f64> = HashMap::new();
    for lvl in eligible.iter().filter(|l| l.level == best_level) {
        for bonus in &lvl.bonuses {
            if !bonus_matches_context(bonus, context) {
                continue;
            }
            let op = if bonus.operator.is_empty() {
                "add"
            } else {
                bonus.operator.as_str()
            };
            accumulate_bonus(&mut out, &bonus.stat, op, bonus.value);
        }
    }
    out
}

/// Returns effective combat bonuses from a single building at the synced module tier.
/// See [`effective_building_bonuses_at_synced_level_with_context`].
pub fn cumulative_building_level_bonuses(
    record: &BuildingRecord,
    level: u32,
) -> HashMap<String, f64> {
    cumulative_building_level_bonuses_with_context(record, level, &BuildingBonusContext::default())
}

pub fn cumulative_building_level_bonuses_with_context(
    record: &BuildingRecord,
    level: u32,
    context: &BuildingBonusContext,
) -> HashMap<String, f64> {
    effective_building_bonuses_at_synced_level_with_context(record, level, context)
}

/// Returns effective combat bonuses from multiple buildings (tier snapshots per building).
/// Missing buildings or levels are ignored.
pub fn cumulative_building_bonuses(
    records: &[BuildingRecord],
    levels_by_id: &HashMap<String, u32>,
) -> HashMap<String, f64> {
    cumulative_building_bonuses_with_context(
        records,
        levels_by_id,
        &BuildingBonusContext::default(),
    )
}

pub fn cumulative_building_bonuses_with_context(
    records: &[BuildingRecord],
    levels_by_id: &HashMap<String, u32>,
    context: &BuildingBonusContext,
) -> HashMap<String, f64> {
    cumulative_building_bonuses_from_records(records, levels_by_id, context)
}

pub(crate) fn cumulative_building_bonuses_from_records<'a>(
    records: impl IntoIterator<Item = &'a BuildingRecord>,
    levels_by_id: &HashMap<String, u32>,
    context: &BuildingBonusContext,
) -> HashMap<String, f64> {
    let mut out: HashMap<String, f64> = HashMap::new();
    let index: HashMap<&str, &BuildingRecord> =
        records.into_iter().map(|r| (r.id.as_str(), r)).collect();

    // Building IDs are collected in a HashMap. Sum them in a stable order so
    // the same inputs cannot differ through floating-point addition order.
    let mut levels: Vec<_> = levels_by_id.iter().collect();
    levels.sort_unstable_by(|a, b| a.0.cmp(b.0));
    for (id, level) in levels {
        let Some(rec) = index.get(id.as_str()) else {
            continue;
        };
        let tier_bonuses =
            effective_building_bonuses_at_synced_level_with_context(rec, *level, context);
        for (stat, value) in tier_bonuses {
            accumulate_bonus(&mut out, &stat, "add", value);
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn combat_record_cache_observes_catalog_edits_and_legacy_filename() {
        let dir = std::path::absolute(
            Path::new("target").join(format!("building-cache-{}", uuid::Uuid::new_v4())),
        )
        .unwrap();
        fs::create_dir_all(&dir).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_file(self.0.join("0_operations.json"));
                let _ = fs::remove_file(self.0.join("ops_center.json"));
                let _ = fs::remove_dir(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let index = BuildingIndex {
            data_version: None,
            source_note: None,
            buildings: vec![BuildingIndexEntry {
                id: "ops_center".into(),
                building_name: "Operations".into(),
                file: Some("0_operations".into()),
                bid: Some(0),
            }],
        };
        let source = r#"{"id":"ops_center","building_name":"Operations","levels":[
            {"level":1,"bonuses":[{"stat":"weapon_damage","value":0.05}]}]}"#;
        let indexed_path = dir.join("0_operations.json");
        fs::write(&indexed_path, source).unwrap();
        let original = load_building_record_for_combat(&dir, "ops_center", Some(&index)).unwrap();
        let repeated = load_building_record_for_combat(&dir, "ops_center", Some(&index)).unwrap();
        assert!(Arc::ptr_eq(&original, &repeated));

        fs::write(&indexed_path, source.replace("0.05", "0.08")).unwrap();
        let updated = load_building_record_for_combat(&dir, "ops_center", Some(&index)).unwrap();
        assert_eq!(updated.levels[0].bonuses[0].value, 0.08);

        let legacy_path = dir.join("ops_center.json");
        fs::write(&legacy_path, source).unwrap();
        let legacy = load_building_record_for_combat(&dir, "ops_center", Some(&index)).unwrap();
        assert_eq!(legacy.levels[0].bonuses[0].value, 0.05);
        fs::remove_file(legacy_path).unwrap();
        let fallback = load_building_record_for_combat(&dir, "ops_center", Some(&index)).unwrap();
        assert!(Arc::ptr_eq(&updated, &fallback));
    }

    fn test_record() -> BuildingRecord {
        BuildingRecord {
            id: "ops_center".to_string(),
            building_name: "Operations Center".to_string(),
            data_version: None,
            source_note: None,
            levels: vec![
                BuildingLevel {
                    level: 1,
                    ops_min: None,
                    ops_max: None,
                    bonuses: vec![BonusEntry {
                        stat: "weapon_damage".to_string(),
                        value: 0.05,
                        operator: "add".to_string(),
                        conditions: vec![],
                        notes: None,
                    }],
                },
                BuildingLevel {
                    level: 2,
                    ops_min: Some(20),
                    ops_max: Some(30),
                    bonuses: vec![
                        BonusEntry {
                            stat: "weapon_damage".to_string(),
                            value: 0.05,
                            operator: "add".to_string(),
                            conditions: vec![],
                            notes: None,
                        },
                        BonusEntry {
                            stat: "shield_hp".to_string(),
                            value: 0.10,
                            operator: "add".to_string(),
                            conditions: vec![],
                            notes: None,
                        },
                    ],
                },
                BuildingLevel {
                    level: 3,
                    ops_min: Some(25),
                    ops_max: None,
                    bonuses: vec![
                        BonusEntry {
                            stat: "weapon_damage".to_string(),
                            value: 0.05,
                            operator: "add".to_string(),
                            conditions: vec![],
                            notes: None,
                        },
                        BonusEntry {
                            stat: "shield_hp".to_string(),
                            value: 0.10,
                            operator: "add".to_string(),
                            conditions: vec![],
                            notes: None,
                        },
                        BonusEntry {
                            stat: "crit_chance".to_string(),
                            value: 0.02,
                            operator: "add".to_string(),
                            conditions: vec!["ship_combat".to_string()],
                            notes: None,
                        },
                        BonusEntry {
                            stat: "crit_damage".to_string(),
                            value: 0.10,
                            operator: "add".to_string(),
                            conditions: vec!["defense_platform_only".to_string()],
                            notes: None,
                        },
                        BonusEntry {
                            stat: "hull_hp".to_string(),
                            value: 0.10,
                            operator: "multiply".to_string(),
                            conditions: vec![],
                            notes: None,
                        },
                        BonusEntry {
                            stat: "hull_hp".to_string(),
                            value: 0.20,
                            operator: "multiply".to_string(),
                            conditions: vec![],
                            notes: None,
                        },
                    ],
                },
            ],
        }
    }

    #[test]
    fn building_project_sums_are_stable_across_hashmap_orders() {
        let make_record = |id: &str, value| BuildingRecord {
            id: id.into(),
            building_name: id.into(),
            data_version: None,
            source_note: None,
            levels: vec![BuildingLevel {
                level: 1,
                ops_min: None,
                ops_max: None,
                bonuses: vec![BonusEntry {
                    stat: "weapon_damage".into(),
                    value,
                    operator: "add".into(),
                    conditions: vec![],
                    notes: None,
                }],
            }],
        };
        let records = vec![
            make_record("a", 1e16),
            make_record("b", 1.0),
            make_record("c", 1.0),
        ];
        for _ in 0..64 {
            let levels: HashMap<String, u32> = [("c".into(), 1), ("a".into(), 1), ("b".into(), 1)]
                .into_iter()
                .collect();
            assert_eq!(
                cumulative_building_bonuses(&records, &levels)["weapon_damage"],
                1e16
            );
        }
    }

    #[test]
    fn ops_range_is_respected_when_context_has_ops_level() {
        let record = test_record();
        let out = cumulative_building_level_bonuses_with_context(
            &record,
            3,
            &BuildingBonusContext {
                ops_level: Some(10),
                mode: BuildingMode::ShipCombat,
                defender_opponent: BuildingDefenderOpponent::Unknown,
                attacker_faction: BuildingAttackerFaction::Unknown,
                attacker_tal_assigned_captain_or_bridge: false,
                attacker_ship_type: None,
                ..Default::default()
            },
        );
        assert_eq!(out.get("weapon_damage"), Some(&0.05));
        assert!(!out.contains_key("shield_hp"));
    }

    #[test]
    fn ship_combat_filters_station_only_conditions() {
        let record = test_record();
        let out = cumulative_building_level_bonuses_with_context(
            &record,
            3,
            &BuildingBonusContext {
                ops_level: Some(25),
                mode: BuildingMode::ShipCombat,
                defender_opponent: BuildingDefenderOpponent::Unknown,
                attacker_faction: BuildingAttackerFaction::Unknown,
                attacker_tal_assigned_captain_or_bridge: false,
                attacker_ship_type: None,
                ..Default::default()
            },
        );
        assert_eq!(out.get("shield_hp"), Some(&0.10));
        assert_eq!(out.get("crit_chance"), Some(&0.02));
        assert!(!out.contains_key("crit_damage"));
    }

    #[test]
    fn unknown_mode_keeps_conditional_bonuses_for_compatibility() {
        let record = test_record();
        let out = cumulative_building_level_bonuses(&record, 3);
        assert_eq!(out.get("crit_damage"), Some(&0.10));
    }

    #[test]
    fn multiply_bonuses_stack_multiplicatively() {
        let record = test_record();
        let out = cumulative_building_level_bonuses_with_context(
            &record,
            3,
            &BuildingBonusContext {
                ops_level: Some(25),
                mode: BuildingMode::ShipCombat,
                defender_opponent: BuildingDefenderOpponent::Unknown,
                attacker_faction: BuildingAttackerFaction::Unknown,
                attacker_tal_assigned_captain_or_bridge: false,
                attacker_ship_type: None,
                ..Default::default()
            },
        );
        let hull = out.get("hull_hp").copied().unwrap_or_default();
        assert!(
            (hull - 0.32).abs() < 1e-9,
            "expected multiplicative stacking, got {hull}"
        );
    }

    #[test]
    fn defender_and_tal_conditions_gate_bonus_rows() {
        let record = BuildingRecord {
            id: "test_conditional".to_string(),
            building_name: "Conditional".to_string(),
            data_version: None,
            source_note: None,
            levels: vec![BuildingLevel {
                level: 1,
                ops_min: None,
                ops_max: None,
                bonuses: vec![
                    BonusEntry {
                        stat: "crit_damage".to_string(),
                        value: 0.1,
                        operator: "add".to_string(),
                        conditions: vec!["defender_is_npc_hostile".to_string()],
                        notes: None,
                    },
                    BonusEntry {
                        stat: "apex_barrier".to_string(),
                        value: 0.2,
                        operator: "add".to_string(),
                        conditions: vec![
                            "defender_is_player_ship".to_string(),
                            "attacker_officer_tal_not_on_bridge".to_string(),
                        ],
                        notes: None,
                    },
                ],
            }],
        };
        let hostile_ctx = BuildingBonusContext {
            ops_level: Some(1),
            mode: BuildingMode::ShipCombat,
            defender_opponent: BuildingDefenderOpponent::NpcHostile,
            attacker_faction: BuildingAttackerFaction::Unknown,
            attacker_tal_assigned_captain_or_bridge: false,
            attacker_ship_type: None,
            ..Default::default()
        };
        let player_with_tal_ctx = BuildingBonusContext {
            ops_level: Some(1),
            mode: BuildingMode::ShipCombat,
            defender_opponent: BuildingDefenderOpponent::PlayerShip,
            attacker_faction: BuildingAttackerFaction::Unknown,
            attacker_tal_assigned_captain_or_bridge: true,
            attacker_ship_type: None,
            ..Default::default()
        };
        let player_without_tal_ctx = BuildingBonusContext {
            ops_level: Some(1),
            mode: BuildingMode::ShipCombat,
            defender_opponent: BuildingDefenderOpponent::PlayerShip,
            attacker_faction: BuildingAttackerFaction::Unknown,
            attacker_tal_assigned_captain_or_bridge: false,
            attacker_ship_type: None,
            ..Default::default()
        };
        let hostile_out = cumulative_building_level_bonuses_with_context(&record, 1, &hostile_ctx);
        assert_eq!(hostile_out.get("crit_damage"), Some(&0.1));
        assert!(!hostile_out.contains_key("apex_barrier"));

        let player_with_tal =
            cumulative_building_level_bonuses_with_context(&record, 1, &player_with_tal_ctx);
        assert!(!player_with_tal.contains_key("crit_damage"));
        assert!(!player_with_tal.contains_key("apex_barrier"));

        let player_without_tal =
            cumulative_building_level_bonuses_with_context(&record, 1, &player_without_tal_ctx);
        assert_eq!(player_without_tal.get("apex_barrier"), Some(&0.2));
    }

    #[test]
    fn attacker_ship_type_conditions_gate_class_scoped_bonuses() {
        let record = BuildingRecord {
            id: "test_class".to_string(),
            building_name: "Class".to_string(),
            data_version: None,
            source_note: None,
            levels: vec![BuildingLevel {
                level: 1,
                ops_min: None,
                ops_max: None,
                bonuses: vec![
                    BonusEntry {
                        stat: "shield_hp".to_string(),
                        value: 1.8,
                        operator: "add".to_string(),
                        conditions: vec!["attacker_ship_type_battleship".to_string()],
                        notes: None,
                    },
                    BonusEntry {
                        stat: "shield_hp".to_string(),
                        value: 1.8,
                        operator: "add".to_string(),
                        conditions: vec!["attacker_ship_type_explorer".to_string()],
                        notes: None,
                    },
                    BonusEntry {
                        stat: "shield_hp".to_string(),
                        value: 1.8,
                        operator: "add".to_string(),
                        conditions: vec!["attacker_ship_type_interceptor".to_string()],
                        notes: None,
                    },
                ],
            }],
        };

        let bb = cumulative_building_level_bonuses_with_context(
            &record,
            1,
            &BuildingBonusContext {
                ops_level: Some(1),
                mode: BuildingMode::ShipCombat,
                defender_opponent: BuildingDefenderOpponent::Unknown,
                attacker_faction: BuildingAttackerFaction::Unknown,
                attacker_tal_assigned_captain_or_bridge: false,
                attacker_ship_type: Some(ShipType::Battleship),
                ..Default::default()
            },
        );
        assert_eq!(bb.get("shield_hp"), Some(&1.8));

        let ex = cumulative_building_level_bonuses_with_context(
            &record,
            1,
            &BuildingBonusContext {
                ops_level: Some(1),
                mode: BuildingMode::ShipCombat,
                defender_opponent: BuildingDefenderOpponent::Unknown,
                attacker_faction: BuildingAttackerFaction::Unknown,
                attacker_tal_assigned_captain_or_bridge: false,
                attacker_ship_type: Some(ShipType::Explorer),
                ..Default::default()
            },
        );
        assert_eq!(ex.get("shield_hp"), Some(&1.8));

        let none = cumulative_building_level_bonuses_with_context(
            &record,
            1,
            &BuildingBonusContext::default(),
        );
        assert!(!none.contains_key("shield_hp"));

        let interceptor = cumulative_building_level_bonuses_with_context(
            &record,
            1,
            &BuildingBonusContext {
                ops_level: Some(1),
                mode: BuildingMode::ShipCombat,
                defender_opponent: BuildingDefenderOpponent::Unknown,
                attacker_faction: BuildingAttackerFaction::Unknown,
                attacker_tal_assigned_captain_or_bridge: false,
                attacker_ship_type: Some(ShipType::Interceptor),
                ..Default::default()
            },
        );
        assert_eq!(interceptor.get("shield_hp"), Some(&1.8));
    }

    #[test]
    fn attacker_faction_any_fed_klg_rom_condition_is_enforced() {
        let record = BuildingRecord {
            id: "test_faction".to_string(),
            building_name: "Faction".to_string(),
            data_version: None,
            source_note: None,
            levels: vec![BuildingLevel {
                level: 1,
                ops_min: None,
                ops_max: None,
                bonuses: vec![BonusEntry {
                    stat: "hull_hp".to_string(),
                    value: 0.12,
                    operator: "add".to_string(),
                    conditions: vec!["attacker_ship_faction_any_fed_klg_rom".to_string()],
                    notes: None,
                }],
            }],
        };

        for faction in [
            BuildingAttackerFaction::Federation,
            BuildingAttackerFaction::Klingon,
            BuildingAttackerFaction::Romulan,
        ] {
            let out = cumulative_building_level_bonuses_with_context(
                &record,
                1,
                &BuildingBonusContext {
                    ops_level: Some(1),
                    mode: BuildingMode::ShipCombat,
                    defender_opponent: BuildingDefenderOpponent::Unknown,
                    attacker_faction: faction,
                    attacker_tal_assigned_captain_or_bridge: false,
                    attacker_ship_type: None,
                    ..Default::default()
                },
            );
            assert_eq!(out.get("hull_hp"), Some(&0.12));
        }

        let out_unknown = cumulative_building_level_bonuses_with_context(
            &record,
            1,
            &BuildingBonusContext {
                ops_level: Some(1),
                mode: BuildingMode::ShipCombat,
                defender_opponent: BuildingDefenderOpponent::Unknown,
                attacker_faction: BuildingAttackerFaction::Unknown,
                attacker_tal_assigned_captain_or_bridge: false,
                attacker_ship_type: None,
                ..Default::default()
            },
        );
        assert!(!out_unknown.contains_key("hull_hp"));
    }

    #[test]
    fn committed_building_index_has_valid_bids() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_BUILDINGS_INDEX_PATH);
        let raw = fs::read_to_string(path).expect("read data/buildings/index.json");
        let index: BuildingIndex = serde_json::from_str(&raw).expect("parse building index");
        validate_building_index_bids(&index).expect("validate_building_index_bids");
    }

    #[test]
    fn infer_building_bid_from_file_stem_and_building_id() {
        assert_eq!(
            infer_building_bid("ops_center", Some("0_operations")),
            Some(0)
        );
        assert_eq!(
            infer_building_bid("building_1028", Some("1028_tachyon_detector")),
            Some(1028)
        );
        assert_eq!(
            infer_building_bid("shipyard", Some("15_shipyard")),
            Some(15)
        );
        assert_eq!(infer_building_bid("custom_slug", None), None);
    }

    #[test]
    fn validate_building_index_bids_rejects_duplicate_bid() {
        let index = BuildingIndex {
            data_version: None,
            source_note: None,
            buildings: vec![
                BuildingIndexEntry {
                    id: "a".into(),
                    building_name: "A".into(),
                    file: Some("1_x".into()),
                    bid: Some(1),
                },
                BuildingIndexEntry {
                    id: "b".into(),
                    building_name: "B".into(),
                    file: Some("1_y".into()),
                    bid: Some(1),
                },
            ],
        };
        assert!(validate_building_index_bids(&index).is_err());
    }
}
