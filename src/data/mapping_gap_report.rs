//! Maintainer-facing scans: canonical officer `conditions` token frequencies and hostile index
//! `upstream_ship_type` distribution (including undocumented-value triage). Used by
//! `report_unknown_mappings` and the strict `validate_data` report (see [`crate::data::validate`]).
//!
//! For triage context see `docs/CANONICAL_CONDITIONS.md` in the repo.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::data::forbidden_chaos::{load_forbidden_chaos, ForbiddenChaosList};
use crate::data::profile::forbidden_tech_bonus_combat_route;
use crate::data::upstream_hostile_ship_type::{
    upstream_hostile_ship_type_profile, upstream_ship_type_deferral_reason,
    upstream_ship_type_is_explicitly_mapped, upstream_ship_type_is_known_category,
};
use crate::data::validate::is_known_building_condition;
use crate::lcars::is_canonical_officer_condition_resolved;

/// Show `path` relative to the runtime asset root when it lies inside it, so a generated report
/// does not record the absolute checkout path of the machine that wrote it.
fn repo_relative_display(path: &Path) -> String {
    path.strip_prefix(crate::runtime_paths::asset_root())
        .unwrap_or(path)
        .display()
        .to_string()
}

pub const DEFAULT_OPAQUE_BUFF_ALLOWLIST_PATH: &str = "data/buildings/opaque_buff_allowlist.json";
pub const DEFAULT_BUILDING_MAPPING_GAPS_BASELINE_PATH: &str =
    "data/buildings/mapping_gaps_baseline.json";
pub const DEFAULT_FORBIDDEN_CHAOS_CATALOG_PATH: &str = "data/forbidden_chaos_tech.json";

/// Cap on sample building/officer ids retained per gap row in maintainer reports.
const MAX_GAP_SAMPLES: usize = 4;

/// One allowlisted opaque `buff_*` stat intentionally not merged into the combat profile.
#[derive(Debug, Clone, Deserialize)]
pub struct OpaqueBuffAllowlistEntry {
    pub category: String,
    pub reason: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OpaqueBuffAllowlist {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub entries: BTreeMap<String, OpaqueBuffAllowlistEntry>,
}

impl OpaqueBuffAllowlist {
    pub fn is_allowlisted(&self, stat: &str) -> bool {
        self.entries.contains_key(stat)
    }

    pub fn get(&self, stat: &str) -> Option<&OpaqueBuffAllowlistEntry> {
        self.entries.get(stat)
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct BuildingMappingGapsBaseline {
    pub actionable_opaque_buff_stats: usize,
    #[serde(default)]
    pub note: Option<String>,
}

/// Load `data/buildings/opaque_buff_allowlist.json` (empty map when missing or invalid).
pub fn load_opaque_buff_allowlist(path: &Path) -> OpaqueBuffAllowlist {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) => return OpaqueBuffAllowlist::default(),
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn load_building_mapping_gaps_baseline(path: &Path) -> Option<BuildingMappingGapsBaseline> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

#[derive(Debug, Deserialize)]
struct CanonicalFile {
    officers: Vec<CanonicalOfficer>,
}

#[derive(Debug, Deserialize)]
struct CanonicalOfficer {
    id: String,
    name: String,
    abilities: Vec<CanonicalAbility>,
}

#[derive(Debug, Deserialize)]
struct CanonicalAbility {
    slot: String,
    #[serde(default)]
    conditions: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct HostileIndex {
    #[serde(default)]
    hostiles: Vec<HostileIndexEntry>,
}

#[derive(Debug, Deserialize)]
struct HostileIndexEntry {
    id: String,
    #[serde(default)]
    upstream_ship_type: u32,
}

/// Per-token aggregation from canonical officer JSON.
#[derive(Debug, Clone, Default)]
pub struct CanonicalConditionTokenAgg {
    pub count: usize,
    pub examples: Vec<String>,
}

/// Per-upstream-value aggregation from hostile index JSON.
#[derive(Debug, Clone, Default)]
pub struct HostileUpstreamTypeAgg {
    pub count: usize,
    pub sample_ids: Vec<String>,
}

pub fn md_escape_cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

/// Scan `officers.canonical.json` for non-empty `conditions` tokens and example locations.
pub fn scan_canonical_officer_conditions(
    path: &Path,
) -> Result<HashMap<String, CanonicalConditionTokenAgg>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let file: CanonicalFile =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;

    let mut map: HashMap<String, CanonicalConditionTokenAgg> = HashMap::new();

    for officer in &file.officers {
        for ability in &officer.abilities {
            for raw in &ability.conditions {
                let tok = raw.trim();
                if tok.is_empty() {
                    continue;
                }
                let entry = map.entry(tok.to_string()).or_default();
                entry.count += 1;
                if entry.examples.len() < 4 {
                    entry.examples.push(format!(
                        "`{}` {} ({})",
                        md_escape_cell(&officer.id),
                        md_escape_cell(&officer.name),
                        md_escape_cell(&ability.slot)
                    ));
                }
            }
        }
    }

    Ok(map)
}

/// Scan hostile `index.json` rows for `upstream_ship_type` value distribution.
pub fn scan_hostile_index_upstream_ship_types(
    path: &Path,
) -> Result<BTreeMap<u32, HostileUpstreamTypeAgg>, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let idx: HostileIndex =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;

    let mut map: BTreeMap<u32, HostileUpstreamTypeAgg> = BTreeMap::new();

    for row in &idx.hostiles {
        let e = map.entry(row.upstream_ship_type).or_default();
        e.count += 1;
        if e.sample_ids.len() < 4 {
            e.sample_ids.push(row.id.clone());
        }
    }

    Ok(map)
}

/// Sorted rows: token, occurrence count, example strings (markdown-safe cells).
pub fn unmapped_canonical_condition_rows(
    token_map: &HashMap<String, CanonicalConditionTokenAgg>,
) -> Vec<(String, usize, Vec<String>)> {
    let mut unmapped_rows: Vec<(String, usize, Vec<String>)> = Vec::new();

    for (tok, agg) in token_map {
        if !is_canonical_officer_condition_resolved(tok) {
            unmapped_rows.push((tok.clone(), agg.count, agg.examples.clone()));
        }
    }

    unmapped_rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    unmapped_rows
}

/// Maintainer Markdown (same shape as the historical `report_unknown_mappings` output).
#[allow(clippy::too_many_arguments)]
pub fn format_unknown_mappings_markdown(
    canonical_path: &Path,
    hostile_path: &Path,
    token_map: &HashMap<String, CanonicalConditionTokenAgg>,
    ship_map: &BTreeMap<u32, HostileUpstreamTypeAgg>,
    research_gaps: Option<&ResearchMappingGapsReport>,
    building_gaps: Option<&BuildingBonusGapsReport>,
    buildings_dir: Option<&Path>,
    building_allowlist: Option<&OpaqueBuffAllowlist>,
    forbidden_tech_gaps: Option<&ForbiddenTechBonusGapsReport>,
) -> String {
    let mut distinct = 0usize;
    let mut mapped_tokens = 0usize;
    let unmapped_rows = unmapped_canonical_condition_rows(token_map);
    for tok in token_map.keys() {
        distinct += 1;
        if is_canonical_officer_condition_resolved(tok) {
            mapped_tokens += 1;
        }
    }

    let mut out = String::new();
    out.push_str("# Unknown mappings report\n\n");
    out.push_str("## Inputs\n\n");
    out.push_str(&format!(
        "- Canonical officers: `{}`\n- Hostile index: `{}`\n\n",
        canonical_path.display(),
        hostile_path.display()
    ));

    out.push_str("## Canonical condition tokens\n\n");
    out.push_str(
        "See repo path `docs/CANONICAL_CONDITIONS.md` for triage buckets (mapped vs deferred).\n\n",
    );
    out.push_str(&format!(
        "- Distinct non-empty tokens: **{}**\n- Resolved for officer LCARS (`map_canonical_condition_token` and `generate_lcars` merges): **{}**\n- Still unmapped: **{}**\n\n",
        distinct,
        mapped_tokens,
        unmapped_rows.len()
    ));

    if unmapped_rows.is_empty() {
        out.push_str("No unmapped canonical condition tokens.\n\n");
    } else {
        out.push_str("### Unmapped tokens\n\n");
        out.push_str("| Token | Occurrences | Examples |\n| --- | ---: | --- |\n");
        for (tok, count, examples) in &unmapped_rows {
            let ex = examples.join("; ");
            out.push_str(&format!(
                "| `{}` | {} | {} |\n",
                md_escape_cell(tok),
                count,
                ex
            ));
        }
        out.push('\n');
    }

    out.push_str("## Hostile `upstream_ship_type`\n\n");
    out.push_str("Values from hostile index entries; `explicitly_mapped` matches dedicated `match` arms in `upstream_hostile_ship_type.rs`.\n\n");
    out.push_str("| Value | Hostile rows | Explicitly mapped | `is_armada_target` | Note (static) | Sample ids |\n| --- | ---: | :---: | :---: | --- | --- |\n");

    for (value, agg) in ship_map {
        let profile = upstream_hostile_ship_type_profile(*value);
        let mapped = upstream_ship_type_is_explicitly_mapped(*value);
        let ids = agg
            .sample_ids
            .iter()
            .map(|id| format!("`{id}`"))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            value,
            agg.count,
            if mapped { "yes" } else { "no" },
            if profile.is_armada_target {
                "yes"
            } else {
                "no"
            },
            md_escape_cell(profile.note),
            ids
        ));
    }

    out.push('\n');

    out.push_str("### Undocumented `upstream_ship_type` values\n\n");
    out.push_str(
        "Values present in the hostile index that are **not** in `KNOWN_UPSTREAM_HOSTILE_SHIP_TYPES` (`upstream_hostile_ship_type.rs`). \
`validate_data` treats these as errors unless listed in `DEFERRED_UPSTREAM_HOSTILE_SHIP_TYPES` (warnings).\n\n",
    );

    let mut undocumented: Vec<(u32, &HostileUpstreamTypeAgg)> = ship_map
        .iter()
        .filter(|(v, _)| !upstream_ship_type_is_known_category(**v))
        .map(|(v, agg)| (*v, agg))
        .collect();
    undocumented.sort_by_key(|(v, _)| *v);

    if undocumented.is_empty() {
        out.push_str("None — every index value is documented.\n\n");
    } else {
        out.push_str(
            "| Value | Hostile rows | `validate_data` | Sample ids |\n| --- | ---: | --- | --- |\n",
        );
        for (value, agg) in &undocumented {
            let ids = agg
                .sample_ids
                .iter()
                .map(|id| format!("`{id}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let validation = match upstream_ship_type_deferral_reason(*value) {
                Some(r) => format!("deferred (warn): {}", md_escape_cell(r)),
                None => "undocumented (error)".to_string(),
            };
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                value, agg.count, validation, ids
            ));
        }
        out.push('\n');
    }

    if let Some(gaps) = research_gaps {
        out.push_str(&format_research_mapping_gaps_markdown(gaps));
    }

    if let (Some(gaps), Some(dir), Some(list)) = (building_gaps, buildings_dir, building_allowlist)
    {
        out.push_str(&format_building_bonus_gaps_section_markdown(
            gaps, dir, list,
        ));
    }

    if let Some(gaps) = forbidden_tech_gaps {
        out.push_str(&format_forbidden_tech_bonus_gaps_markdown(gaps));
    }

    out
}

/// Per-distinct-key aggregation for building bonus mapping gaps.
#[derive(Debug, Clone, Default)]
pub struct BuildingGapAgg {
    /// Total bonus rows (or condition occurrences) referencing this key across all buildings.
    pub count: usize,
    /// Up to [`MAX_GAP_SAMPLES`] deduped building ids that contain the key, in encounter order.
    pub samples: Vec<String>,
    /// For opaque `buff_*` stats: first `loca_id` from any `BonusEntry.notes` (e.g. `loca_id=49007`)
    /// so we can look up the description in `translations-starbase_modules.json`.
    pub first_loca_id: Option<u32>,
}

impl BuildingGapAgg {
    fn record_opaque_buff(&mut self, building_id: &str, notes: Option<&str>) {
        self.count += 1;
        if self.first_loca_id.is_none() {
            if let Some(n) = notes {
                self.first_loca_id = parse_loca_id_from_building_notes(n);
            }
        }
        if self.samples.len() < MAX_GAP_SAMPLES && !self.samples.iter().any(|s| s == building_id) {
            self.samples.push(building_id.to_string());
        }
    }

    fn record_unknown_condition(&mut self, building_id: &str) {
        self.count += 1;
        if self.samples.len() < MAX_GAP_SAMPLES && !self.samples.iter().any(|s| s == building_id) {
            self.samples.push(building_id.to_string());
        }
    }
}

fn parse_loca_id_from_building_notes(notes: &str) -> Option<u32> {
    let i = notes.find("loca_id=")?;
    let after = &notes[i + 8..];
    let end = after
        .char_indices()
        .find(|(_, c)| !c.is_ascii_digit())
        .map(|(e, _)| e)
        .unwrap_or(after.len());
    after[..end].parse().ok()
}

/// Load `id` → description text for starbase module buffs (`key` = `starbase_module_buff_description`).
fn load_starbase_module_buff_descriptions(path: &Path) -> HashMap<u32, String> {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) => return HashMap::new(),
    };
    let Value::Array(arr) = (match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(_) => return HashMap::new(),
    }) else {
        return HashMap::new();
    };
    let mut out: HashMap<u32, String> = HashMap::new();
    for v in arr {
        let Some(obj) = v.as_object() else {
            continue;
        };
        if obj.get("key").and_then(Value::as_str) != Some("starbase_module_buff_description") {
            continue;
        }
        let id_u64 = obj.get("id").and_then(|i| {
            i.as_u64()
                .or(i.as_i64().and_then(|k| (k >= 0).then_some(k as u64)))
        });
        let Some(id_u64) = id_u64 else {
            continue;
        };
        let Ok(id) = u32::try_from(id_u64) else {
            continue;
        };
        let Some(text) = obj.get("text").and_then(Value::as_str) else {
            continue;
        };
        out.insert(id, text.to_string());
    }
    out
}

/// Aggregated mapping gaps for the buildings dataset.
///
/// - `opaque_buff_stats`: `BonusEntry.stat` values starting with `buff_*` that
///   `normalize_profile_combat_stat` (in [`crate::data::profile`]) does not lower into a combat key,
///   so these bonuses never reach the simulator.
/// - `unknown_conditions`: `BonusEntry.conditions` tokens that
///   [`is_known_building_condition`] does not recognize, so building-mode filtering treats them as
///   pass-through. Confirm semantics before extending the allowlist.
#[derive(Debug, Clone, Default)]
pub struct BuildingBonusGapsReport {
    pub opaque_buff_stats: BTreeMap<String, BuildingGapAgg>,
    pub unknown_conditions: BTreeMap<String, BuildingGapAgg>,
    /// `building_id` → `building_name` from `index.json` (for display in the maintainer report).
    pub building_id_to_name: HashMap<String, String>,
}

impl BuildingBonusGapsReport {
    pub fn is_empty(&self) -> bool {
        self.opaque_buff_stats.is_empty() && self.unknown_conditions.is_empty()
    }

    /// Opaque `buff_*` stats not present in the maintainer allowlist.
    pub fn actionable_opaque_buff_stats(
        &self,
        allowlist: &OpaqueBuffAllowlist,
    ) -> BTreeMap<String, BuildingGapAgg> {
        self.opaque_buff_stats
            .iter()
            .filter(|(stat, _)| !allowlist.is_allowlisted(stat))
            .map(|(stat, agg)| (stat.clone(), agg.clone()))
            .collect()
    }

    /// Allowlisted opaque stats (audit / summary counts).
    pub fn allowlisted_opaque_buff_stats(
        &self,
        allowlist: &OpaqueBuffAllowlist,
    ) -> BTreeMap<String, BuildingGapAgg> {
        self.opaque_buff_stats
            .iter()
            .filter(|(stat, _)| allowlist.is_allowlisted(stat))
            .map(|(stat, agg)| (stat.clone(), agg.clone()))
            .collect()
    }
}

/// Walk `buildings_dir/index.json` plus per-building files and collect mapping gaps.
///
/// Errors only on I/O / JSON failures for the index file; per-building file errors are silently
/// skipped so the maintainer report does not fail when a single record is malformed (the structural
/// `validate_buildings_dataset` flow surfaces those as separate diagnostics).
pub fn scan_building_bonus_gaps(buildings_dir: &Path) -> Result<BuildingBonusGapsReport, String> {
    let index_path = buildings_dir.join("index.json");
    let raw = fs::read_to_string(&index_path)
        .map_err(|e| format!("read {}: {e}", index_path.display()))?;
    let payload: Value =
        serde_json::from_str(&raw).map_err(|e| format!("parse {}: {e}", index_path.display()))?;

    let buildings = payload
        .get("buildings")
        .and_then(Value::as_array)
        .ok_or_else(|| format!("{}: missing 'buildings' array", index_path.display()))?;

    let mut building_id_to_name: HashMap<String, String> = HashMap::new();
    for entry in buildings {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(bid) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let name = obj
            .get("building_name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(bid);
        building_id_to_name.insert(bid.to_string(), name.to_string());
    }

    let mut report = BuildingBonusGapsReport {
        building_id_to_name,
        ..Default::default()
    };

    for entry in buildings {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let Some(id) = obj
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let file_stem = obj
            .get("file")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(id);
        let path = buildings_dir.join(format!("{file_stem}.json"));
        let Ok(rec_raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(rec) = serde_json::from_str::<Value>(&rec_raw) else {
            continue;
        };
        let Some(levels) = rec.get("levels").and_then(Value::as_array) else {
            continue;
        };

        for level in levels {
            let Some(bonuses) = level.get("bonuses").and_then(Value::as_array) else {
                continue;
            };
            for bonus in bonuses {
                let Some(bo) = bonus.as_object() else {
                    continue;
                };
                if let Some(stat) = bo.get("stat").and_then(Value::as_str) {
                    if stat.starts_with("buff_") {
                        let notes = bo.get("notes").and_then(Value::as_str);
                        report
                            .opaque_buff_stats
                            .entry(stat.to_string())
                            .or_default()
                            .record_opaque_buff(id, notes);
                    }
                }
                if let Some(conds) = bo.get("conditions").and_then(Value::as_array) {
                    for c in conds {
                        if let Some(s) = c.as_str() {
                            if !is_known_building_condition(s) {
                                report
                                    .unknown_conditions
                                    .entry(s.to_string())
                                    .or_default()
                                    .record_unknown_condition(id);
                            }
                        }
                    }
                }
            }
        }
    }

    Ok(report)
}

/// Maintainer Markdown for the building bonus mapping gap tables.
///
/// When `allowlist` is provided, only **actionable** opaque stats are listed in the main table;
/// summary counts include allowlisted rows.
pub fn format_building_bonus_gaps_markdown(
    report: &BuildingBonusGapsReport,
    buildings_dir: &Path,
    allowlist: Option<&OpaqueBuffAllowlist>,
) -> String {
    fn display_building_names(report: &BuildingBonusGapsReport, sample_ids: &[String]) -> String {
        sample_ids
            .iter()
            .map(|bid| {
                report
                    .building_id_to_name
                    .get(bid)
                    .map(String::as_str)
                    .unwrap_or(bid.as_str())
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    let trans_path =
        buildings_dir.join("../upstream/data-stfc-space/translations-starbase_modules.json");
    let desc_by_loca = load_starbase_module_buff_descriptions(&trans_path);

    let mut out = String::new();
    out.push_str("# Building bonus mapping gaps\n\n");
    out.push_str(&format!(
        "Directory: `{}`\n\n",
        repo_relative_display(buildings_dir)
    ));

    out.push_str("## Opaque `buff_*` stats\n\n");
    out.push_str(
        "These keys are not merged into the player combat profile (see `merge_building_bonuses_into_profile` / `normalize_profile_combat_stat` in `src/data/profile/mod.rs`). Descriptions are from stfc.space / game translations (`starbase_module_buff_description`) matched via `loca_id` in each bonus’s `notes` field.\n\n",
    );

    let table_stats = if let Some(list) = allowlist {
        let actionable = report.actionable_opaque_buff_stats(list);
        let allowlisted = report.allowlisted_opaque_buff_stats(list);
        out.push_str(&format!(
            "- Distinct opaque: **{}**\n- Allowlisted: **{}**\n- Still actionable: **{}**\n\n",
            report.opaque_buff_stats.len(),
            allowlisted.len(),
            actionable.len()
        ));
        actionable
    } else {
        report.opaque_buff_stats.clone()
    };

    if table_stats.is_empty() {
        out.push_str("No actionable opaque `buff_*` stats.\n\n");
    } else {
        if !trans_path.is_file() {
            out.push_str(&format!(
                "_(Description column empty: file not found: `{}`.)_\n\n",
                trans_path.display()
            ));
        }
        out.push_str("| Stat | Description | Building name(s) |\n");
        out.push_str("| --- | --- | --- |\n");
        for (k, v) in &table_stats {
            let desc = v
                .first_loca_id
                .and_then(|id| desc_by_loca.get(&id).map(|s| s.as_str()))
                .unwrap_or("—");
            let name_cell = md_escape_cell(&display_building_names(report, &v.samples));
            out.push_str(&format!(
                "| `{k}` | {} | {name_cell} |\n",
                md_escape_cell(desc)
            ));
        }
        out.push('\n');
    }

    out.push_str("## Conditions not in `is_known_building_condition`\n\n");
    if report.unknown_conditions.is_empty() {
        out.push_str("None.\n\n");
    } else {
        out.push_str("| Condition | Building name(s) |\n");
        out.push_str("| --- | --- |\n");
        for (k, v) in &report.unknown_conditions {
            let name_cell = md_escape_cell(&display_building_names(report, &v.samples));
            let cond = md_escape_cell(k);
            out.push_str(&format!("| `{cond}` | {name_cell} |\n"));
        }
        out.push('\n');
    }

    out
}

// --- Forbidden tech bonus routing gaps ---

/// One catalog bonus row with no modeled combat consumer.
#[derive(Debug, Clone)]
pub struct ForbiddenTechBonusGapRow {
    pub fid: i64,
    pub tech_name: String,
    pub stat: String,
}

#[derive(Debug, Clone, Default)]
pub struct ForbiddenTechBonusGapsReport {
    pub catalog_items: usize,
    pub routed_bonus_rows: usize,
    pub actionable: Vec<ForbiddenTechBonusGapRow>,
}

impl ForbiddenTechBonusGapsReport {
    pub fn actionable_count(&self) -> usize {
        self.actionable.len()
    }
}

/// Scan forbidden/chaos catalog for bonus stats with no combat routing (see
/// [`crate::data::profile::forbidden_tech_bonus_combat_route`]).
pub fn scan_forbidden_tech_bonus_gaps(
    catalog_path: &Path,
) -> Result<ForbiddenTechBonusGapsReport, String> {
    let Some(list) = load_forbidden_chaos(
        catalog_path
            .to_str()
            .unwrap_or(DEFAULT_FORBIDDEN_CHAOS_CATALOG_PATH),
    ) else {
        return Err(format!("unable to load {}", catalog_path.display()));
    };
    Ok(scan_forbidden_tech_bonus_gaps_from_catalog(&list))
}

pub fn scan_forbidden_tech_bonus_gaps_from_catalog(
    list: &ForbiddenChaosList,
) -> ForbiddenTechBonusGapsReport {
    let mut report = ForbiddenTechBonusGapsReport {
        catalog_items: list.items.len(),
        ..Default::default()
    };
    for item in &list.items {
        let Some(fid) = item.fid else {
            continue;
        };
        for bonus in &item.bonuses {
            if forbidden_tech_bonus_combat_route(fid, &bonus.stat).is_some() {
                report.routed_bonus_rows += 1;
            } else {
                report.actionable.push(ForbiddenTechBonusGapRow {
                    fid,
                    tech_name: item.name.clone(),
                    stat: bonus.stat.clone(),
                });
            }
        }
    }
    report
}

pub fn format_forbidden_tech_bonus_gaps_markdown(report: &ForbiddenTechBonusGapsReport) -> String {
    let mut out = String::new();
    out.push_str("## Forbidden-tech bonus routing\n\n");
    out.push_str(
        "Catalog bonus rows must reach combat via profile merge or a timed seat builder in `src/data/profile/mod.rs` \
(see `forbidden_tech_bonus_combat_route`).\n\n",
    );
    out.push_str(&format!(
        "- Catalog items: **{}**\n- Routed bonus rows: **{}**\n- Still actionable: **{}**\n\n",
        report.catalog_items,
        report.routed_bonus_rows,
        report.actionable_count()
    ));
    if report.actionable.is_empty() {
        out.push_str("No actionable forbidden-tech bonus routing gaps.\n\n");
    } else {
        out.push_str("| fid | Tech | Stat |\n| ---: | --- | --- |\n");
        for row in &report.actionable {
            out.push_str(&format!(
                "| {} | {} | `{}` |\n",
                row.fid,
                md_escape_cell(&row.tech_name),
                md_escape_cell(&row.stat)
            ));
        }
        out.push('\n');
    }
    out
}

pub fn format_building_bonus_gaps_section_markdown(
    report: &BuildingBonusGapsReport,
    buildings_dir: &Path,
    allowlist: &OpaqueBuffAllowlist,
) -> String {
    let mut out = String::new();
    out.push_str("## Building opaque `buff_*` stats\n\n");
    out.push_str(&format!(
        "Directory: `{}`\n\n",
        repo_relative_display(buildings_dir)
    ));
    let body = format_building_bonus_gaps_markdown(report, buildings_dir, Some(allowlist));
    if let Some(rest) = body.split_once("## Opaque `buff_*` stats\n\n") {
        out.push_str(rest.1);
    } else {
        out.push_str(&body);
    }
    out
}

// --- Research mapping gaps (Track E) ---

/// One unmapped upstream research buff id row (from `scripts/research_mapping_gaps.mjs`).
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ResearchUnmappedBuffRow {
    pub buff_id: i64,
    pub count: usize,
    #[serde(default)]
    pub example_rids: Vec<i64>,
    #[serde(default)]
    pub loca_id: Option<i64>,
    #[serde(default)]
    pub category: Option<String>,
}

/// Catalog row mapped as unconditional global combat despite scoped description text.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct ResearchSuspectGlobalScopeRow {
    pub rid: i64,
    #[serde(default)]
    pub name: Option<String>,
    pub stat: String,
    pub level: u32,
    pub scope_category: String,
    #[serde(default)]
    pub description_snippet: String,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ResearchMappingGapsSummary {
    #[serde(default)]
    pub unmapped_buff_id_count: usize,
    #[serde(default)]
    pub suspect_global_scope_count: usize,
    #[serde(default)]
    pub catalog_projects: usize,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ResearchMappingGapsBaseline {
    pub unmapped_buff_ids: usize,
    pub suspect_global_scopes: usize,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ResearchMappingGapsReport {
    #[serde(default)]
    pub unmapped_buff_ids: Vec<ResearchUnmappedBuffRow>,
    #[serde(default)]
    pub suspect_global_scopes: Vec<ResearchSuspectGlobalScopeRow>,
    #[serde(default)]
    pub summary: ResearchMappingGapsSummary,
    #[serde(default)]
    pub baseline: Option<ResearchMappingGapsBaseline>,
    #[serde(default)]
    pub regression: Option<ResearchMappingGapsRegression>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ResearchMappingGapsRegression {
    pub unmapped_buff_ids_delta: i64,
    pub suspect_global_scopes_delta: i64,
}

impl ResearchMappingGapsReport {
    pub fn has_regression_vs_baseline(&self) -> bool {
        self.regression
            .as_ref()
            .is_some_and(|r| r.unmapped_buff_ids_delta > 0 || r.suspect_global_scopes_delta > 0)
    }
}

/// Parse JSON emitted by `node scripts/research_mapping_gaps.mjs --json`.
pub fn parse_research_mapping_gaps_json(raw: &str) -> Result<ResearchMappingGapsReport, String> {
    serde_json::from_str(raw).map_err(|e| format!("parse research mapping gaps JSON: {e}"))
}

/// Run the Node research gap scanner (same resolution order as research import).
pub fn run_research_mapping_gaps_scan(
    manifest_dir: &Path,
) -> Result<ResearchMappingGapsReport, String> {
    use std::process::Command;

    let script = manifest_dir.join("scripts/research_mapping_gaps.mjs");
    if !script.is_file() {
        return Err(format!("missing {}", script.display()));
    }

    let output = Command::new("node")
        .arg(script.as_os_str())
        .arg("--json")
        .current_dir(manifest_dir)
        .output()
        .map_err(|e| format!("spawn node scripts/research_mapping_gaps.mjs: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "research_mapping_gaps.mjs exited {:?}: {}",
            output.status.code(),
            stderr.trim()
        ));
    }

    let stdout = String::from_utf8(output.stdout)
        .map_err(|e| format!("research_mapping_gaps.mjs stdout not UTF-8: {e}"))?;
    parse_research_mapping_gaps_json(stdout.trim())
}

const RESEARCH_GAP_REPORT_TOP_N: usize = 25;

/// Markdown section appended to [`format_unknown_mappings_markdown`].
pub fn format_research_mapping_gaps_markdown(report: &ResearchMappingGapsReport) -> String {
    let mut out = String::new();
    out.push_str("## Research mapping gaps\n\n");
    out.push_str(
        "Unmapped buff ids use the same resolver as `import_stfcspace_research.mjs`. \
Suspect global scopes are catalog rows merged unconditionally while project/buff description text \
suggests armada, PvP, station-defense, or ship-specific scope (see `scripts/lib/research_scope_categorize.mjs`).\n\n",
    );
    out.push_str(&format!(
        "- Unmapped distinct buff ids: **{}**\n- Suspect global scopes: **{}**\n- Catalog projects with combat bonuses: **{}**\n\n",
        report.summary.unmapped_buff_id_count,
        report.summary.suspect_global_scope_count,
        report.summary.catalog_projects
    ));

    if let Some(base) = &report.baseline {
        out.push_str(&format!(
            "- Baseline (`data/research/mapping_gaps_baseline.json`): unmapped **{}**, suspect **{}**\n",
            base.unmapped_buff_ids, base.suspect_global_scopes
        ));
        if let Some(reg) = &report.regression {
            out.push_str(&format!(
                "- Delta vs baseline: unmapped {:+}, suspect {:+}\n",
                reg.unmapped_buff_ids_delta, reg.suspect_global_scopes_delta
            ));
        }
        out.push('\n');
    }

    out.push_str("### Top unmapped buff ids\n\n");
    if report.unmapped_buff_ids.is_empty() {
        out.push_str("None.\n\n");
    } else {
        out.push_str(
            "| Buff id | Occurrences | Category | Example rids |\n| --- | ---: | --- | --- |\n",
        );
        for row in report
            .unmapped_buff_ids
            .iter()
            .take(RESEARCH_GAP_REPORT_TOP_N)
        {
            let cat = row.category.as_deref().unwrap_or("—");
            let examples = row
                .example_rids
                .iter()
                .take(4)
                .map(|r| format!("`{r}`"))
                .collect::<Vec<_>>()
                .join(", ");
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                row.buff_id,
                row.count,
                md_escape_cell(cat),
                examples
            ));
        }
        if report.unmapped_buff_ids.len() > RESEARCH_GAP_REPORT_TOP_N {
            out.push_str(&format!(
                "\n_… and {} more distinct unmapped buff ids._\n",
                report.unmapped_buff_ids.len() - RESEARCH_GAP_REPORT_TOP_N
            ));
        }
        out.push('\n');
    }

    out.push_str("### Suspect global scopes (sample)\n\n");
    if report.suspect_global_scopes.is_empty() {
        out.push_str("None.\n\n");
    } else {
        out.push_str(
            "| rid | Name | Stat | Scope | Description |\n| ---: | --- | --- | --- | --- |\n",
        );
        for row in report
            .suspect_global_scopes
            .iter()
            .take(RESEARCH_GAP_REPORT_TOP_N)
        {
            let name = row.name.as_deref().unwrap_or("—");
            out.push_str(&format!(
                "| {} | {} | `{}` | {} | {} |\n",
                row.rid,
                md_escape_cell(name),
                md_escape_cell(&row.stat),
                md_escape_cell(&row.scope_category),
                md_escape_cell(&row.description_snippet)
            ));
        }
        if report.suspect_global_scopes.len() > RESEARCH_GAP_REPORT_TOP_N {
            out.push_str(&format!(
                "\n_… and {} more suspect catalog rows._\n",
                report.suspect_global_scopes.len() - RESEARCH_GAP_REPORT_TOP_N
            ));
        }
        out.push('\n');
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_tmp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("{label}_{nanos}"));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    fn write_index(dir: &Path, ids: &[&str]) {
        let entries: Vec<String> = ids
            .iter()
            .map(|id| format!(r#"{{"id":"{id}","building_name":"{id}","file":"{id}"}}"#))
            .collect();
        let body = format!(r#"{{"buildings":[{}]}}"#, entries.join(","));
        fs::write(dir.join("index.json"), body).unwrap();
    }

    #[test]
    fn scan_building_bonus_gaps_collects_buff_stats_and_unknown_conditions() {
        let dir = unique_tmp_dir("mapping_gap_buildings");
        write_index(&dir, &["alpha", "beta"]);
        fs::write(
            dir.join("alpha.json"),
            r#"{"id":"alpha","building_name":"alpha","levels":[
                {"level":1,"bonuses":[
                    {"stat":"buff_unknown_x","value":0.1,"operator":"add"},
                    {"stat":"weapon_damage","value":0.05,"operator":"add",
                     "conditions":["mystery_condition"]}
                ]}
            ]}"#,
        )
        .unwrap();
        fs::write(
            dir.join("beta.json"),
            r#"{"id":"beta","building_name":"beta","levels":[
                {"level":1,"bonuses":[
                    {"stat":"buff_unknown_x","value":0.2,"operator":"add"},
                    {"stat":"hull_hp","value":0.05,"operator":"add",
                     "conditions":["ship_combat_only","mystery_condition"]}
                ]}
            ]}"#,
        )
        .unwrap();

        let report = scan_building_bonus_gaps(&dir).expect("scan");
        let _ = fs::remove_dir_all(&dir);

        let buff = report
            .opaque_buff_stats
            .get("buff_unknown_x")
            .expect("buff key");
        assert_eq!(buff.count, 2);
        assert_eq!(buff.samples, vec!["alpha".to_string(), "beta".to_string()]);

        let cond = report
            .unknown_conditions
            .get("mystery_condition")
            .expect("condition key");
        assert_eq!(cond.count, 2);
        assert_eq!(cond.samples, vec!["alpha".to_string(), "beta".to_string()]);
        assert!(!report.unknown_conditions.contains_key("ship_combat_only"));
    }

    #[test]
    fn scan_building_bonus_gaps_caps_samples_and_dedupes_per_building() {
        let dir = unique_tmp_dir("mapping_gap_buildings_dedupe");
        let ids = ["a", "b", "c", "d", "e"];
        write_index(&dir, &ids);
        for id in &ids {
            fs::write(
                dir.join(format!("{id}.json")),
                format!(
                    r#"{{"id":"{id}","building_name":"{id}","levels":[
                        {{"level":1,"bonuses":[
                            {{"stat":"buff_repeat","value":0.1,"operator":"add"}},
                            {{"stat":"buff_repeat","value":0.2,"operator":"add"}}
                        ]}}
                    ]}}"#
                ),
            )
            .unwrap();
        }
        let report = scan_building_bonus_gaps(&dir).expect("scan");
        let _ = fs::remove_dir_all(&dir);

        let agg = report.opaque_buff_stats.get("buff_repeat").expect("agg");
        assert_eq!(agg.count, ids.len() * 2, "every bonus row counts");
        assert_eq!(
            agg.samples.len(),
            MAX_GAP_SAMPLES,
            "samples capped at MAX_GAP_SAMPLES"
        );
        assert_eq!(
            agg.samples,
            vec![
                "a".to_string(),
                "b".to_string(),
                "c".to_string(),
                "d".to_string()
            ],
            "samples are deduped per building and preserve encounter order"
        );
    }

    #[test]
    fn format_building_bonus_gaps_renders_description_and_building_name_columns() {
        let mut report = BuildingBonusGapsReport::default();
        report
            .building_id_to_name
            .insert("alpha".to_string(), "Alpha Building".to_string());
        report
            .building_id_to_name
            .insert("beta".to_string(), "Beta Building".to_string());
        report.opaque_buff_stats.insert(
            "buff_x".to_string(),
            BuildingGapAgg {
                count: 1,
                samples: vec!["alpha".to_string()],
                first_loca_id: None,
            },
        );
        report.unknown_conditions.insert(
            "mystery_condition".to_string(),
            BuildingGapAgg {
                count: 1,
                samples: vec!["beta".to_string()],
                first_loca_id: None,
            },
        );

        let md = format_building_bonus_gaps_markdown(&report, Path::new("data/buildings"), None);
        assert!(md.contains("# Building bonus mapping gaps"));
        assert!(md.contains("| Stat | Description | Building name(s) |"));
        assert!(md.contains("Alpha Building"));
        assert!(md.contains("Beta Building"));
        assert!(md.contains("mystery_condition"));
    }

    #[test]
    fn actionable_opaque_buff_stats_respects_allowlist() {
        let mut report = BuildingBonusGapsReport::default();
        report.opaque_buff_stats.insert(
            "buff_known_skip".to_string(),
            BuildingGapAgg {
                count: 1,
                samples: vec!["alpha".to_string()],
                first_loca_id: None,
            },
        );
        report.opaque_buff_stats.insert(
            "buff_actionable".to_string(),
            BuildingGapAgg {
                count: 1,
                samples: vec!["beta".to_string()],
                first_loca_id: None,
            },
        );
        let mut allowlist = OpaqueBuffAllowlist::default();
        allowlist.entries.insert(
            "buff_known_skip".to_string(),
            OpaqueBuffAllowlistEntry {
                category: "economy_meta".to_string(),
                reason: "test".to_string(),
            },
        );
        let actionable = report.actionable_opaque_buff_stats(&allowlist);
        assert_eq!(actionable.len(), 1);
        assert!(actionable.contains_key("buff_actionable"));
    }

    #[test]
    fn scan_forbidden_tech_bonus_gaps_repo_catalog_has_no_actionable_rows() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let catalog = manifest.join("data/forbidden_chaos_tech.json");
        if !catalog.is_file() {
            return;
        }
        let report = scan_forbidden_tech_bonus_gaps(&catalog).expect("scan");
        assert_eq!(
            report.actionable_count(),
            0,
            "repo forbidden-tech catalog should route every bonus row: {:?}",
            report.actionable
        );
    }

    #[test]
    fn parse_research_mapping_gaps_json_and_regression_flag() {
        let raw = r#"{
            "unmapped_buff_ids": [{"buff_id": 1, "count": 2, "category": "economy_meta"}],
            "suspect_global_scopes": [{"rid": 99, "stat": "weapon_damage", "level": 1, "scope_category": "armada_scope", "description_snippet": "vs Armadas"}],
            "summary": {"unmapped_buff_id_count": 1, "suspect_global_scope_count": 1, "catalog_projects": 10},
            "baseline": {"unmapped_buff_ids": 0, "suspect_global_scopes": 0},
            "regression": {"unmapped_buff_ids_delta": 1, "suspect_global_scopes_delta": 1}
        }"#;
        let report = parse_research_mapping_gaps_json(raw).expect("parse");
        assert_eq!(report.summary.unmapped_buff_id_count, 1);
        assert!(report.has_regression_vs_baseline());
        let md = format_research_mapping_gaps_markdown(&report);
        assert!(md.contains("Research mapping gaps"));
        assert!(md.contains("armada_scope"));
    }
}
