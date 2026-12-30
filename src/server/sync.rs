//! Sync ingress for STFC Community Mod: accepts type-specific JSON arrays and
//! updates roster (and optionally other state) for quasi real-time optimizer use.

use crate::data::import;
use crate::data::profile_index::{
    load_profile_index, profile_id_by_sync_token, profile_path, profile_path_at,
    resolve_profile_id_for_api, ProfileIndex, BATTLELOGS_IMPORTED, BUFFS_IMPORTED,
    BUILDINGS_IMPORTED, FORBIDDEN_TECH_IMPORTED, LAST_MOD_SYNC_JSON, PROFILES_DIR,
    RESEARCH_IMPORTED, ROSTER_IMPORTED, SHIPS_IMPORTED,
};
use crate::data::research::{load_research_catalog, DEFAULT_RESEARCH_CATALOG_PATH};
use axum::http::StatusCode;
use chrono::{TimeZone, Utc};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::UNIX_EPOCH;
use tracing::{error, info, warn};

/// Default path for game officer id -> canonical_officer_id mapping (same as id_registry).
pub const DEFAULT_GAME_ID_MAP_PATH: &str = "data/officers/id_registry.json";

/// Log file for sync ingress (append-only). Written when POST /api/sync/ingress is received.
/// Resolved against the runtime asset root, not the process CWD; override with [`SYNC_LOG_PATH_ENV`].
pub const SYNC_LOG_PATH: &str = "sync.log";

/// Overrides the sync ingress log destination. Tests point this at a temp file so `cargo test`
/// does not append to the checkout's `sync.log`.
pub const SYNC_LOG_PATH_ENV: &str = "KOBAYASHI_SYNC_LOG_PATH";

/// Blank or whitespace-only overrides fall back to the asset-root default.
fn sync_log_path_from(override_value: Option<&str>) -> PathBuf {
    match override_value.map(str::trim) {
        Some(t) if !t.is_empty() => PathBuf::from(t),
        _ => crate::runtime_paths::resolve(SYNC_LOG_PATH),
    }
}

fn sync_log_path() -> PathBuf {
    sync_log_path_from(std::env::var(SYNC_LOG_PATH_ENV).ok().as_deref())
}

fn append_sync_log_at(path: &std::path::Path, line: &str) {
    let _ = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut f| writeln!(f, "{}", line));
}

static SYNC_ROSTER_MTX: Mutex<()> = Mutex::new(());
static SYNC_RESEARCH_MTX: Mutex<()> = Mutex::new(());
static SYNC_BUILDINGS_MTX: Mutex<()> = Mutex::new(());
static SYNC_SHIPS_MTX: Mutex<()> = Mutex::new(());
static SYNC_FT_MTX: Mutex<()> = Mutex::new(());
static SYNC_BUFFS_MTX: Mutex<()> = Mutex::new(());
static SYNC_BATTLELOGS_MTX: Mutex<()> = Mutex::new(());

/// Rolling window of battle log objects per profile (Community Mod `battlelogs` batches).
const BATTLELOGS_MAX_STORED: usize = 50;

fn record_mod_sync_received_at(root: &std::path::Path, profile_id: &str) {
    let path = profile_path_at(root, profile_id, LAST_MOD_SYNC_JSON);
    let payload = serde_json::json!({
        "received_at_utc": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    });
    let text = match serde_json::to_string_pretty(&payload) {
        Ok(t) => t,
        Err(e) => {
            warn!(error = %e, "last_mod_sync json serialize failed");
            return;
        }
    };
    if let Some(parent) = path.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            warn!(error = %e, "last_mod_sync mkdir failed");
            return;
        }
    }
    if let Err(e) = std::fs::write(&path, text) {
        warn!(error = %e, path = %path.display(), "last_mod_sync write failed");
    }
}

fn read_last_mod_sync_utc(profile_id: &str) -> Option<String> {
    let path = profile_path(profile_id, LAST_MOD_SYNC_JSON);
    let raw = std::fs::read_to_string(&path).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    v.get("received_at_utc")?.as_str().map(String::from)
}

/// Community Mod JSON uses singular names; retain the older plural API aliases.
/// Normalize for routing without changing the opaque battle log objects we store.
fn canonical_sync_type(type_lower: &str) -> &str {
    match type_lower {
        "buff" => "buffs",
        "expired_buff" => "expired_buffs",
        "battlelog" => "battlelogs",
        other => other,
    }
}

/// Handles POST /api/sync/ingress: token-based routing. The stfc-sync-token header
/// identifies the profile; sync data is written to that profile's paths.
/// Returns `(StatusCode, json_body_string)`.
pub fn ingress_payload(body: &str, sync_token: Option<&str>) -> (StatusCode, String) {
    ingress_payload_at(
        body,
        sync_token,
        std::path::Path::new(PROFILES_DIR),
        &sync_log_path(),
        load_profile_index,
    )
}

pub(crate) fn ingress_payload_at(
    body: &str,
    sync_token: Option<&str>,
    profiles_root: &std::path::Path,
    log_path: &std::path::Path,
    load_index: impl FnOnce() -> ProfileIndex,
) -> (StatusCode, String) {
    let _transaction = match crate::data::profile_index::profile_store_transaction() {
        Ok(guard) => guard,
        Err(error) => {
            return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, &error.to_string())
        }
    };
    let body_len = body.len();
    let ts = Utc::now().format("%Y-%m-%dT%H:%M:%S%.3fZ");
    append_sync_log_at(
        log_path,
        &format!("{} POST /api/sync/ingress body_len={}", ts, body_len),
    );
    info!(body_len, "sync ingress POST /api/sync/ingress");

    let index = load_index();
    let profile_id = profile_id_by_sync_token(&index, sync_token.unwrap_or(""));
    let Some(ref pid) = profile_id else {
        warn!("sync ingress 401: no profile for stfc-sync-token");
        return json_error_response(
            StatusCode::UNAUTHORIZED,
            "Invalid or missing stfc-sync-token",
        );
    };

    let roster_path = profile_path_at(profiles_root, pid, ROSTER_IMPORTED)
        .to_string_lossy()
        .to_string();
    let research_path = profile_path_at(profiles_root, pid, RESEARCH_IMPORTED)
        .to_string_lossy()
        .to_string();
    let buildings_path = profile_path_at(profiles_root, pid, BUILDINGS_IMPORTED)
        .to_string_lossy()
        .to_string();
    let ships_path = profile_path_at(profiles_root, pid, SHIPS_IMPORTED)
        .to_string_lossy()
        .to_string();
    let ft_path = profile_path_at(profiles_root, pid, FORBIDDEN_TECH_IMPORTED)
        .to_string_lossy()
        .to_string();
    let buffs_path = profile_path_at(profiles_root, pid, BUFFS_IMPORTED)
        .to_string_lossy()
        .to_string();
    let battlelogs_path = profile_path_at(profiles_root, pid, BATTLELOGS_IMPORTED)
        .to_string_lossy()
        .to_string();

    let payload: Vec<serde_json::Value> = match serde_json::from_str(body) {
        Ok(arr) => arr,
        Err(e) => {
            warn!(error = %e, "sync ingress 400: body is not a JSON array");
            return json_error_response(
                StatusCode::BAD_REQUEST,
                &format!("Request body must be a JSON array: {e}"),
            );
        }
    };

    if payload.is_empty() {
        info!("sync ingress 200: accepted empty array");
        return ok_accepted_response(&[]);
    }

    let first = &payload[0];
    let type_str = first
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let type_lower = type_str.to_ascii_lowercase();
    info!(sync_type = %type_str, count = payload.len(), "sync ingress batch");

    let accepted = match canonical_sync_type(&type_lower) {
        "officer" => match apply_officer_sync(&payload, DEFAULT_GAME_ID_MAP_PATH, &roster_path) {
            Ok(accepted_count) => {
                record_mod_sync_received_at(profiles_root, pid);
                info!(accepted_count, kind = "officer", "sync ingress 200");
                vec![format!("officer({accepted_count})")]
            }
            Err(e) => {
                error!(error = %e, kind = "officer", "sync ingress 500 persist failed");
                return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
            }
        },
        "research" => match apply_research_sync(&payload, &research_path) {
            Ok(accepted_count) => {
                record_mod_sync_received_at(profiles_root, pid);
                info!(accepted_count, kind = "research", "sync ingress 200");
                vec![format!("research({accepted_count})")]
            }
            Err(e) => {
                error!(error = %e, kind = "research", "sync ingress 500 persist failed");
                return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
            }
        },
        "buildings" | "module" => match apply_buildings_sync(&payload, &buildings_path) {
            Ok(accepted_count) => {
                record_mod_sync_received_at(profiles_root, pid);
                info!(accepted_count, kind = "buildings", "sync ingress 200");
                vec![format!("buildings({accepted_count})")]
            }
            Err(e) => {
                error!(error = %e, kind = "buildings", "sync ingress 500 persist failed");
                return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
            }
        },
        "ships" | "ship" => match apply_ships_sync(&payload, &ships_path) {
            Ok(accepted_count) => {
                record_mod_sync_received_at(profiles_root, pid);
                info!(accepted_count, kind = "ships", "sync ingress 200");
                vec![format!("ships({accepted_count})")]
            }
            Err(e) => {
                error!(error = %e, kind = "ships", "sync ingress 500 persist failed");
                return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
            }
        },
        "ft" => match apply_ft_sync(&payload, &ft_path) {
            Ok(accepted_count) => {
                record_mod_sync_received_at(profiles_root, pid);
                info!(accepted_count, kind = "ft", "sync ingress 200");
                vec![format!("ft({accepted_count})")]
            }
            Err(e) => {
                error!(error = %e, kind = "ft", "sync ingress 500 persist failed");
                return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
            }
        },
        // stfc-mod uses JSON type "tech" for forbidden/chaos tech (same payload as "ft": fid, tier, level, shard_count).
        "tech" => match apply_ft_sync(&payload, &ft_path) {
            Ok(accepted_count) => {
                record_mod_sync_received_at(profiles_root, pid);
                info!(
                    accepted_count,
                    kind = "tech",
                    "sync ingress 200 -> forbidden_tech.imported.json"
                );
                vec![format!("tech({accepted_count})")]
            }
            Err(e) => {
                error!(error = %e, kind = "tech", "sync ingress 500 persist failed");
                return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
            }
        },
        // The mod may send only removals, or mix additions and removals in one batch.
        "buffs" | "expired_buffs" => match apply_buffs_sync(&payload, &buffs_path) {
            Ok(accepted_count) => {
                record_mod_sync_received_at(profiles_root, pid);
                info!(accepted_count, kind = "buffs", "sync ingress 200");
                vec![format!("buffs({accepted_count})")]
            }
            Err(e) => {
                error!(error = %e, kind = "buffs", "sync ingress 500 persist failed");
                return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
            }
        },
        "battlelogs" => match apply_battlelogs_sync(&payload, &battlelogs_path) {
            Ok(accepted_count) => {
                record_mod_sync_received_at(profiles_root, pid);
                info!(accepted_count, kind = "battlelogs", "sync ingress 200");
                vec![format!("battlelogs({accepted_count})")]
            }
            Err(e) => {
                error!(error = %e, kind = "battlelogs", "sync ingress 500 persist failed");
                return json_error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
            }
        },
        "resources" | "missions" | "traits" | "slots" | "inventory" | "jobs" => {
            info!(sync_type = %type_str, "sync ingress 200 accepted (not persisted)");
            vec![type_str.to_string()]
        }
        _ => {
            info!(sync_type = %type_str, "sync ingress 200 accepted (unknown type)");
            vec![type_str.to_string()]
        }
    };

    ok_accepted_response(&accepted)
}

#[derive(Debug, Deserialize)]
struct SyncOfficerItem {
    #[serde(rename = "type", default)]
    _type: Option<String>,
    #[serde(default)]
    oid: Option<serde_json::Value>,
    #[serde(default)]
    rank: Option<i32>,
    #[serde(default)]
    tier: Option<i32>,
    #[serde(default)]
    level: Option<i32>,
    #[serde(default, rename = "shard_count")]
    _shard_count: Option<i32>,
}

/// Merges sync officer payload into the roster file using game_id map; returns count accepted.
fn apply_officer_sync(
    payload: &[serde_json::Value],
    game_id_map_path: &str,
    roster_output_path: &str,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let _guard = SYNC_ROSTER_MTX
        .lock()
        .map_err(|e| format!("lock poisoned: {e}"))?;
    let game_id_to_canonical = load_game_id_map(game_id_map_path)?;
    let canonical_names = load_canonical_names("data/officers/officers.canonical.json")?;

    let mut roster_map: HashMap<String, import::RosterEntry> =
        load_savepoint_entries::<import::RosterEntry>(roster_output_path, "officers")?
            .into_iter()
            .map(|e| (e.canonical_officer_id.clone(), e))
            .collect();

    let mut accepted = 0usize;
    for item in payload {
        let item: SyncOfficerItem = match serde_json::from_value(item.clone()) {
            Ok(i) => i,
            Err(_) => continue,
        };
        let oid_key = oid_to_map_key(item.oid.as_ref())?;
        let Some(canonical_id) = game_id_to_canonical.get(&oid_key).cloned() else {
            continue;
        };
        let canonical_name = canonical_names
            .get(&canonical_id)
            .cloned()
            .unwrap_or_else(|| canonical_id.clone());
        let rank = item.rank.and_then(|r| u8::try_from(r).ok());
        let level = item.level.and_then(|l| u16::try_from(l).ok());
        // Some sync payloads provide an explicit tier distinct from rank.
        // Fall back to rank for backward compatibility when tier is absent.
        let tier = item.tier.and_then(|t| u8::try_from(t).ok()).or(rank);

        let entry = import::RosterEntry {
            source_oid: Some(oid_key.clone()),
            canonical_officer_id: canonical_id,
            canonical_name,
            rank,
            tier,
            level,
        };
        roster_map.insert(entry.canonical_officer_id.clone(), entry);
        accepted += 1;
    }

    let mut roster: Vec<import::RosterEntry> = roster_map.into_values().collect();
    roster.sort_by(|a, b| a.canonical_officer_id.cmp(&b.canonical_officer_id));

    let output_payload = serde_json::json!({
        "source_path": "stfc-mod sync",
        "officers": roster,
    });
    if let Some(parent) = std::path::Path::new(roster_output_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    let serialized = serde_json::to_string_pretty(&output_payload)?;
    crate::data::atomic_file::write_atomic(
        std::path::Path::new(roster_output_path),
        serialized.as_bytes(),
    )?;

    Ok(accepted)
}

fn oid_to_map_key(
    oid: Option<&serde_json::Value>,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let v = oid.ok_or("missing oid")?;
    if let Some(s) = v.as_str() {
        return Ok(s.trim().to_string());
    }
    if let Some(n) = v.as_u64() {
        return Ok(n.to_string());
    }
    if let Some(n) = v.as_i64() {
        if n >= 0 {
            return Ok((n as u64).to_string());
        }
        return Err("oid must be non-negative".into());
    }
    if let Some(f) = v.as_f64() {
        if !f.is_finite() || f < 0.0 || f > u64::MAX as f64 {
            return Err("oid float out of range".into());
        }
        let u = f as u64;
        if (f - u as f64).abs() < 1.0 {
            return Ok(u.to_string());
        }
        return Err("oid float must be a whole number".into());
    }
    Err("oid must be string or number".into())
}

fn load_game_id_map(
    path: &str,
) -> Result<HashMap<String, String>, Box<dyn std::error::Error + Send + Sync>> {
    let raw = std::fs::read_to_string(path)?;
    let parsed: HashMap<String, String> = serde_json::from_str(&raw)?;
    Ok(parsed)
}

fn load_canonical_names(
    path: &str,
) -> Result<HashMap<String, String>, Box<dyn std::error::Error + Send + Sync>> {
    #[derive(serde::Deserialize)]
    struct File {
        officers: Vec<CanonicalOfficer>,
    }
    #[derive(serde::Deserialize)]
    struct CanonicalOfficer {
        id: String,
        name: String,
    }
    let raw = std::fs::read_to_string(path)?;
    let file: File = serde_json::from_str(&raw)?;
    let map = file.officers.into_iter().map(|o| (o.id, o.name)).collect();
    Ok(map)
}

fn load_savepoint_entries<T: serde::de::DeserializeOwned>(
    path: &str,
    key: &str,
) -> Result<Vec<T>, Box<dyn std::error::Error + Send + Sync>> {
    let raw = match std::fs::read(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(format!("cannot read existing sync savepoint {path}: {error}").into())
        }
    };
    let payload: Value = serde_json::from_slice(&raw)
        .map_err(|error| format!("invalid existing sync savepoint {path}: {error}"))?;
    let entries = payload
        .get(key)
        .filter(|value| value.is_array())
        .ok_or_else(|| format!("existing sync savepoint {path} has no {key} array"))?;
    serde_json::from_value(entries.clone()).map_err(|error| {
        format!("invalid {key} rows in existing sync savepoint {path}: {error}").into()
    })
}

// ----- Research sync -----

#[derive(Debug, Deserialize)]
struct SyncResearchItem {
    #[serde(rename = "type", default)]
    _type: Option<String>,
    #[serde(default)]
    rid: Option<i64>,
    #[serde(default)]
    level: Option<i64>,
}

#[derive(Debug, Deserialize)]
struct SyncBuffItem {
    #[serde(rename = "type", default)]
    _type: Option<String>,
    #[serde(default)]
    bid: Option<i64>,
    #[serde(default)]
    level: Option<i64>,
    #[serde(default)]
    expiry_time: Option<Value>,
}

fn apply_buffs_sync(
    payload: &[serde_json::Value],
    output_path: &str,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let _guard = SYNC_BUFFS_MTX
        .lock()
        .map_err(|e| format!("lock poisoned: {e}"))?;
    let mut by_bid: HashMap<i64, import::GlobalBuffEntry> =
        load_savepoint_entries::<import::GlobalBuffEntry>(output_path, "buffs")?
            .into_iter()
            .map(|e| (e.bid, e))
            .collect();

    let mut accepted = 0usize;
    for item in payload {
        let parsed: SyncBuffItem = match serde_json::from_value(item.clone()) {
            Ok(i) => i,
            Err(_) => continue,
        };
        let type_lower = parsed._type.as_deref().unwrap_or("").to_ascii_lowercase();
        let t = canonical_sync_type(&type_lower);
        let expired = t == "expired_buffs" || (t.starts_with("expired_") && t.contains("buff"));
        let Some(bid) = parsed.bid else {
            continue;
        };

        if expired {
            by_bid.remove(&bid);
        } else if t == "buffs" {
            let level = parsed.level.unwrap_or(0);
            let expiry_time = match &parsed.expiry_time {
                None | Some(Value::Null) => None,
                Some(Value::Number(n)) => n.as_i64(),
                _ => None,
            };
            by_bid.insert(
                bid,
                import::GlobalBuffEntry {
                    bid,
                    level,
                    expiry_time,
                },
            );
        } else {
            continue;
        }
        accepted += 1;
    }

    let mut buffs: Vec<import::GlobalBuffEntry> = by_bid.into_values().collect();
    buffs.sort_by_key(|a| a.bid);

    let output_payload = serde_json::json!({
        "source_path": "stfc-mod sync",
        "buffs": buffs,
    });
    if let Some(parent) = std::path::Path::new(output_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::data::atomic_file::write_atomic(
        std::path::Path::new(output_path),
        &serde_json::to_vec_pretty(&output_payload)?,
    )?;
    Ok(accepted)
}

fn battlelog_journal_id(item: &Value) -> Option<u64> {
    let id = item.get("journal")?.get("id")?;
    let value = id.as_u64().or_else(|| {
        let text = id.as_str()?;
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    })?;
    (value > 0).then_some(value)
}

/// Retains one immutable journal per exact ID, including retries after a mod restart.
/// Legacy payloads without an identifiable journal retain receive-order behavior.
/// Then keeps the last [`BATTLELOGS_MAX_STORED`] distinct entries.
fn apply_battlelogs_sync(
    payload: &[Value],
    output_path: &str,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let _guard = SYNC_BATTLELOGS_MTX
        .lock()
        .map_err(|e| format!("lock poisoned: {e}"))?;
    let mut logs: Vec<Value> = load_savepoint_entries(output_path, "battlelogs")?;
    let mut seen = HashSet::new();
    logs.retain(|item| battlelog_journal_id(item).is_none_or(|id| seen.insert(id)));
    let mut accepted = 0usize;
    for item in payload {
        if battlelog_journal_id(item).is_none_or(|id| seen.insert(id)) {
            logs.push(item.clone());
        }
        // Retries are acknowledged even when this journal is already persisted.
        accepted += 1;
    }
    if logs.len() > BATTLELOGS_MAX_STORED {
        let drop_n = logs.len() - BATTLELOGS_MAX_STORED;
        logs.drain(..drop_n);
    }
    let output_payload = serde_json::json!({
        "source_path": "stfc-mod sync",
        "battlelogs": logs,
    });
    if let Some(parent) = std::path::Path::new(output_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::data::atomic_file::write_atomic(
        std::path::Path::new(output_path),
        &serde_json::to_vec_pretty(&output_payload)?,
    )?;
    Ok(accepted)
}

/// Merges each payload row into `research.imported.json` by `rid`. Existing rows are loaded first,
/// so the file is a cumulative savepoint of every `rid` + `level` ever synced for this profile.
/// [`crate::data::research::ResearchCatalog`] is not consulted here — unmapped `rid`s are still kept.
fn apply_research_sync(
    payload: &[serde_json::Value],
    output_path: &str,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let _guard = SYNC_RESEARCH_MTX
        .lock()
        .map_err(|e| format!("lock poisoned: {e}"))?;
    let mut by_rid: HashMap<i64, import::ResearchEntry> =
        load_savepoint_entries::<import::ResearchEntry>(output_path, "research")?
            .into_iter()
            .map(|e| (e.rid, e))
            .collect();

    let mut accepted = 0usize;
    for item in payload {
        let item: SyncResearchItem = match serde_json::from_value(item.clone()) {
            Ok(i) => i,
            Err(_) => continue,
        };
        let Some(rid) = item.rid else { continue };
        let level = item.level.unwrap_or(0);
        by_rid.insert(rid, import::ResearchEntry { rid, level });
        accepted += 1;
    }

    let mut research: Vec<import::ResearchEntry> = by_rid.into_values().collect();
    research.sort_by_key(|a| a.rid);

    let output_payload = serde_json::json!({
        "source_path": "stfc-mod sync",
        "research": research,
    });
    if let Some(parent) = std::path::Path::new(output_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::data::atomic_file::write_atomic(
        std::path::Path::new(output_path),
        &serde_json::to_vec_pretty(&output_payload)?,
    )?;
    Ok(accepted)
}

// ----- Buildings sync -----

#[derive(Debug, Deserialize)]
struct SyncBuildingItem {
    #[serde(rename = "type", default)]
    _type: Option<String>,
    #[serde(default)]
    bid: Option<i64>,
    #[serde(default)]
    level: Option<i64>,
}

fn apply_buildings_sync(
    payload: &[serde_json::Value],
    output_path: &str,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let _guard = SYNC_BUILDINGS_MTX
        .lock()
        .map_err(|e| format!("lock poisoned: {e}"))?;
    let mut by_bid: HashMap<i64, import::BuildingEntry> =
        load_savepoint_entries::<import::BuildingEntry>(output_path, "buildings")?
            .into_iter()
            .map(|e| (e.bid, e))
            .collect();

    let mut accepted = 0usize;
    for item in payload {
        let item: SyncBuildingItem = match serde_json::from_value(item.clone()) {
            Ok(i) => i,
            Err(_) => continue,
        };
        let Some(bid) = item.bid else { continue };
        let level = item.level.unwrap_or(0);
        by_bid.insert(bid, import::BuildingEntry { bid, level });
        accepted += 1;
    }

    let mut buildings: Vec<import::BuildingEntry> = by_bid.into_values().collect();
    buildings.sort_by_key(|a| a.bid);

    let output_payload = serde_json::json!({
        "source_path": "stfc-mod sync",
        "buildings": buildings,
    });
    if let Some(parent) = std::path::Path::new(output_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::data::atomic_file::write_atomic(
        std::path::Path::new(output_path),
        &serde_json::to_vec_pretty(&output_payload)?,
    )?;
    Ok(accepted)
}

// ----- Ships sync -----

#[derive(Debug, Deserialize)]
struct SyncShipItem {
    #[serde(rename = "type", default)]
    _type: Option<String>,
    #[serde(default)]
    psid: Option<i64>,
    #[serde(default)]
    tier: Option<i64>,
    #[serde(default)]
    level: Option<i64>,
    #[serde(default)]
    level_percentage: Option<f64>,
    #[serde(default)]
    hull_id: Option<i64>,
    #[serde(default)]
    components: Option<Vec<i64>>,
}

fn apply_ships_sync(
    payload: &[serde_json::Value],
    output_path: &str,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let _guard = SYNC_SHIPS_MTX
        .lock()
        .map_err(|e| format!("lock poisoned: {e}"))?;
    let mut by_psid: HashMap<i64, import::ShipEntry> =
        load_savepoint_entries::<import::ShipEntry>(output_path, "ships")?
            .into_iter()
            .map(|e| (e.psid, e))
            .collect();

    let mut accepted = 0usize;
    for item in payload {
        let item: SyncShipItem = match serde_json::from_value(item.clone()) {
            Ok(i) => i,
            Err(_) => continue,
        };
        let Some(psid) = item.psid else { continue };
        let hull_id = item.hull_id.unwrap_or(0);
        let entry = import::ShipEntry {
            psid,
            tier: item.tier.unwrap_or(0),
            level: item.level.unwrap_or(0),
            level_percentage: item.level_percentage.unwrap_or(-1.0),
            hull_id,
            components: item.components.unwrap_or_default(),
        };
        by_psid.insert(psid, entry);
        accepted += 1;
    }

    let mut ships: Vec<import::ShipEntry> = by_psid.into_values().collect();
    ships.sort_by_key(|a| a.psid);

    let output_payload = serde_json::json!({
        "source_path": "stfc-mod sync",
        "ships": ships,
    });
    if let Some(parent) = std::path::Path::new(output_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::data::atomic_file::write_atomic(
        std::path::Path::new(output_path),
        &serde_json::to_vec_pretty(&output_payload)?,
    )?;
    Ok(accepted)
}

/// Removes one synced ship by `psid` from `ships.imported.json`.
///
/// Callers must hold [`crate::data::profile_index::profile_store_transaction`] first so lock
/// ordering matches [`ingress_payload_at`]. Returns `Ok(true)` when a ship was removed and
/// `Ok(false)` when `psid` was absent (leaving disk untouched).
pub(crate) fn remove_synced_ship(
    psid: i64,
    output_path: &str,
) -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let _guard = SYNC_SHIPS_MTX
        .lock()
        .map_err(|e| format!("lock poisoned: {e}"))?;
    let mut ships = load_savepoint_entries::<import::ShipEntry>(output_path, "ships")?;
    let before = ships.len();
    ships.retain(|entry| entry.psid != psid);
    if ships.len() == before {
        return Ok(false);
    }
    ships.sort_by_key(|a| a.psid);

    let source_path = std::fs::read(output_path)
        .ok()
        .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
        .and_then(|v| {
            v.get("source_path")
                .and_then(|s| s.as_str())
                .map(String::from)
        })
        .unwrap_or_else(|| "stfc-mod sync".to_string());

    let output_payload = serde_json::json!({
        "source_path": source_path,
        "ships": ships,
    });
    if let Some(parent) = std::path::Path::new(output_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::data::atomic_file::write_atomic(
        std::path::Path::new(output_path),
        &serde_json::to_vec_pretty(&output_payload)?,
    )?;
    Ok(true)
}

// ----- Forbidden tech (ft) sync -----

#[derive(Debug, Deserialize)]
struct SyncFtItem {
    #[serde(rename = "type", default)]
    _type: Option<String>,
    #[serde(default)]
    fid: Option<i64>,
    #[serde(default)]
    tier: Option<i64>,
    #[serde(default)]
    level: Option<i64>,
    #[serde(default, rename = "shard_count")]
    shard_count: Option<i64>,
}

fn apply_ft_sync(
    payload: &[serde_json::Value],
    output_path: &str,
) -> Result<usize, Box<dyn std::error::Error + Send + Sync>> {
    let _guard = SYNC_FT_MTX
        .lock()
        .map_err(|e| format!("lock poisoned: {e}"))?;
    let mut by_fid: HashMap<i64, import::ForbiddenTechEntry> =
        load_savepoint_entries::<import::ForbiddenTechEntry>(output_path, "forbidden_tech")?
            .into_iter()
            .map(|e| (e.fid, e))
            .collect();

    let mut accepted = 0usize;
    for item in payload {
        let item: SyncFtItem = match serde_json::from_value(item.clone()) {
            Ok(i) => i,
            Err(_) => continue,
        };
        let Some(fid) = item.fid else { continue };
        let entry = import::ForbiddenTechEntry {
            fid,
            tier: item.tier.unwrap_or(0),
            level: item.level.unwrap_or(0),
            shard_count: item.shard_count.unwrap_or(0),
        };
        by_fid.insert(fid, entry);
        accepted += 1;
    }

    let mut forbidden_tech: Vec<import::ForbiddenTechEntry> = by_fid.into_values().collect();
    forbidden_tech.sort_by_key(|a| a.fid);

    let output_payload = serde_json::json!({
        "source_path": "stfc-mod sync",
        "forbidden_tech": forbidden_tech,
    });
    if let Some(parent) = std::path::Path::new(output_path).parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::data::atomic_file::write_atomic(
        std::path::Path::new(output_path),
        &serde_json::to_vec_pretty(&output_payload)?,
    )?;
    Ok(accepted)
}

fn ok_accepted_response(accepted: &[String]) -> (StatusCode, String) {
    let body = serde_json::json!({
        "status": "ok",
        "accepted": accepted,
    });
    let body_str = serde_json::to_string_pretty(&body)
        .unwrap_or_else(|_| r#"{"status":"ok","accepted":[]}"#.to_string());
    (StatusCode::OK, body_str)
}

fn json_error_response(status_code: StatusCode, message: &str) -> (StatusCode, String) {
    let body = serde_json::json!({
        "status": "error",
        "message": message,
    });
    let body_str = serde_json::to_string_pretty(&body).unwrap_or_else(|_| {
        format!(
            r#"{{"status":"error","message":{}}}"#,
            serde_json::to_string(message).unwrap_or_default()
        )
    });
    (status_code, body_str)
}

fn last_modified_iso(path: &str) -> Option<String> {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| {
            t.duration_since(UNIX_EPOCH).ok().and_then(|d| {
                chrono::Utc
                    .timestamp_opt(d.as_secs() as i64, d.subsec_nanos())
                    .single()
                    .map(|dt| dt.to_rfc3339())
            })
        })
}

/// Handles GET /api/sync/status: returns roster path and last modified time (ISO8601) or null if missing.
/// Uses [`resolve_profile_id_for_api`] so `X-Profile-Id` / `?profile=` match the active UI profile (same as other profile APIs).
/// `last_mod_sync_utc` is set only when the Community Mod persists via `POST /api/sync/ingress` (not manual roster paste).
/// Also includes research_path, buildings_path, ships_path, forbidden_tech_path, buffs_path,
/// battlelogs_path and their last_modified_iso when present.
/// Returns `(StatusCode, json_body_string)`.
pub fn sync_status_payload(profile_id: Option<&str>) -> (StatusCode, String) {
    let pid = resolve_profile_id_for_api(profile_id);
    let roster_path = profile_path(&pid, ROSTER_IMPORTED)
        .to_string_lossy()
        .to_string();
    let research_path = profile_path(&pid, RESEARCH_IMPORTED)
        .to_string_lossy()
        .to_string();
    let buildings_path = profile_path(&pid, BUILDINGS_IMPORTED)
        .to_string_lossy()
        .to_string();
    let ships_path = profile_path(&pid, SHIPS_IMPORTED)
        .to_string_lossy()
        .to_string();
    let forbidden_tech_path = profile_path(&pid, FORBIDDEN_TECH_IMPORTED)
        .to_string_lossy()
        .to_string();
    let buffs_path = profile_path(&pid, BUFFS_IMPORTED)
        .to_string_lossy()
        .to_string();
    let battlelogs_path = profile_path(&pid, BATTLELOGS_IMPORTED)
        .to_string_lossy()
        .to_string();

    let research_catalog = load_research_catalog(DEFAULT_RESEARCH_CATALOG_PATH);
    let research_catalog_loaded = research_catalog.is_some();
    let research_catalog_item_count = research_catalog
        .as_ref()
        .map(|c| c.items.len() as u32)
        .unwrap_or(0);

    let body = serde_json::json!({
        "profile_id": pid,
        "roster_path": roster_path,
        "last_modified_iso": last_modified_iso(&roster_path),
        "last_mod_sync_utc": read_last_mod_sync_utc(&pid),
        "research_path": research_path,
        "research_last_modified_iso": last_modified_iso(&research_path),
        "buildings_path": buildings_path,
        "buildings_last_modified_iso": last_modified_iso(&buildings_path),
        "ships_path": ships_path,
        "ships_last_modified_iso": last_modified_iso(&ships_path),
        "forbidden_tech_path": forbidden_tech_path,
        "forbidden_tech_last_modified_iso": last_modified_iso(&forbidden_tech_path),
        "buffs_path": buffs_path,
        "buffs_last_modified_iso": last_modified_iso(&buffs_path),
        "battlelogs_path": battlelogs_path,
        "battlelogs_last_modified_iso": last_modified_iso(&battlelogs_path),
        "research_catalog_loaded": research_catalog_loaded,
        "research_catalog_item_count": research_catalog_item_count,
    });
    let body_str = serde_json::to_string_pretty(&body).unwrap_or_else(|_| {
        r#"{"roster_path":"profiles/<profile_id>/roster.imported.json","last_modified_iso":null}"#.to_string()
    });
    (StatusCode::OK, body_str)
}

#[cfg(test)]
mod isolated_persistence_tests {
    use super::*;

    struct TempRoot(PathBuf);
    impl TempRoot {
        fn new() -> Self {
            let root = std::env::temp_dir()
                .join(format!("kobayashi-isolated-sync-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            assert!(self.0.is_absolute() && self.0.starts_with(std::env::temp_dir()));
            assert!(self
                .0
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("kobayashi-isolated-sync-"));
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    type Apply = fn(&[Value], &str) -> Result<usize, Box<dyn std::error::Error + Send + Sync>>;
    fn rejects_corrupt_savepoint(apply: Apply) {
        let root = TempRoot::new();
        let path = root.0.join("savepoint.json");
        let original = b"{\"existing_history\":";
        std::fs::write(&path, original).unwrap();
        let result = apply(
            &[
                serde_json::json!({"type":"buffs","oid":"3849424588","rank":4,"rid":123,"bid":123,"psid":123,"fid":123,"level":1,"journal":{"id":1}}),
            ],
            path.to_str().unwrap(),
        );
        assert!(
            result.is_err(),
            "an invalid existing savepoint must fail without overwriting it"
        );
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }
    #[test]
    fn isolated_persistence_research_retains_corrupt_savepoint() {
        rejects_corrupt_savepoint(apply_research_sync);
    }
    #[test]
    fn isolated_persistence_buildings_retain_corrupt_savepoint() {
        rejects_corrupt_savepoint(apply_buildings_sync);
    }
    #[test]
    fn isolated_persistence_buffs_retain_corrupt_savepoint() {
        rejects_corrupt_savepoint(apply_buffs_sync);
    }
    #[test]
    fn isolated_persistence_ships_retain_corrupt_savepoint() {
        rejects_corrupt_savepoint(apply_ships_sync);
    }
    #[test]
    fn isolated_persistence_tech_retains_corrupt_savepoint() {
        rejects_corrupt_savepoint(apply_ft_sync);
    }
    #[test]
    fn isolated_persistence_battlelogs_retain_corrupt_savepoint() {
        rejects_corrupt_savepoint(apply_battlelogs_sync);
    }
    #[test]
    fn isolated_persistence_roster_retains_corrupt_savepoint() {
        rejects_corrupt_savepoint(|payload, path| {
            apply_officer_sync(payload, DEFAULT_GAME_ID_MAP_PATH, path)
        });
    }

    #[test]
    fn isolated_persistence_research_merges_valid_batches_and_preserves_existing_rows() {
        let root = TempRoot::new();
        let path = root.0.join("savepoint.json");
        let output = path.to_str().unwrap();
        apply_research_sync(&[serde_json::json!({"rid":1,"level":2})], output).unwrap();
        apply_research_sync(&[serde_json::json!({"rid":2,"level":3})], output).unwrap();
        let actual: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            actual["research"],
            serde_json::json!([{"rid":1,"level":2},{"rid":2,"level":3}])
        );
        assert_eq!(std::fs::read_dir(&root.0).unwrap().count(), 1);
    }

    #[test]
    fn isolated_persistence_research_rejects_invalid_rows_and_unreadable_savepoints() {
        let root = TempRoot::new();
        let path = root.0.join("savepoint.json");
        let original = b"{\"research\":[{\"rid\":\"invalid\",\"level\":3}]}";
        std::fs::write(&path, original).unwrap();
        assert!(apply_research_sync(
            &[serde_json::json!({"rid":1,"level":2})],
            path.to_str().unwrap()
        )
        .is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let directory = root.0.join("unreadable.json");
        std::fs::create_dir(&directory).unwrap();
        assert!(apply_research_sync(
            &[serde_json::json!({"rid":1,"level":2})],
            directory.to_str().unwrap()
        )
        .is_err());
        assert!(directory.is_dir());
    }
}

#[cfg(test)]
mod tests {
    use super::ingress_payload;
    use crate::data::import;
    use crate::data::profile_index::{
        create_profile, delete_profile, load_profile_index, profile_path, BATTLELOGS_IMPORTED,
        BUFFS_IMPORTED, BUILDINGS_IMPORTED, FORBIDDEN_TECH_IMPORTED, LAST_MOD_SYNC_JSON,
        RESEARCH_IMPORTED, SHIPS_IMPORTED,
    };
    use axum::http::StatusCode;
    use serde_json::json;
    use std::sync::Mutex;
    use std::sync::Once;
    use uuid::Uuid;

    /// Serialize sync tests to avoid races on shared profiles/index.json.
    static SYNC_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// Remove any leftover sync_test_* profiles from previous test runs (e.g. before drop guards existed).
    /// Cleans both index entries and orphaned directories on disk.
    static CLEANUP_ORPHANS: Once = Once::new();

    fn cleanup_orphan_sync_test_profiles() {
        CLEANUP_ORPHANS.call_once(|| {
            let mut index = load_profile_index();
            let ids: Vec<String> = index
                .profiles
                .iter()
                .filter(|p| p.id.starts_with("sync_test_"))
                .map(|p| p.id.clone())
                .collect();
            for id in &ids {
                let _ = delete_profile(&mut index, id);
            }
            let profiles_dir = std::path::Path::new(crate::data::profile_index::PROFILES_DIR);
            if let Ok(entries) = std::fs::read_dir(profiles_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                            if name.starts_with("sync_test_") {
                                let _ = std::fs::remove_dir_all(&path);
                            }
                        }
                    }
                }
            }
        });
    }

    /// Guard that deletes the test profile on drop so we don't leave sync_test_* dirs in profiles/.
    struct TestProfileGuard(String);

    impl Drop for TestProfileGuard {
        fn drop(&mut self) {
            let mut index = load_profile_index();
            let _ = delete_profile(&mut index, &self.0);
        }
    }

    /// Send the ingress log to a temp file for this test binary.
    ///
    /// [`ingress_payload`] appends unconditionally, so without this every `cargo test` run grows the
    /// checkout's own `sync.log` with test traffic. The path is read from a process-global env var,
    /// so install it once rather than per test.
    static REDIRECT_SYNC_LOG: Once = Once::new();

    fn redirect_sync_log_to_temp() {
        REDIRECT_SYNC_LOG.call_once(|| {
            let path = std::env::temp_dir().join(format!(
                "kobayashi-sync-test-{}.log",
                Uuid::new_v4().as_simple()
            ));
            std::env::set_var(super::SYNC_LOG_PATH_ENV, path);
        });
    }

    /// Create a unique test profile and return (sync_token, profile_id, cleanup_guard).
    fn ensure_test_profile() -> (String, String, TestProfileGuard) {
        redirect_sync_log_to_temp();
        cleanup_orphan_sync_test_profiles();
        let mut index = load_profile_index();
        let id = format!("sync_test_{}", Uuid::new_v4().as_simple());
        let entry =
            create_profile(&mut index, Some(&id), "Sync Test").expect("create test profile");
        (
            entry.sync_token,
            entry.id.clone(),
            TestProfileGuard(entry.id),
        )
    }

    #[test]
    fn ingress_empty_array_returns_200_and_accepted() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, _, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload("[]", Some(&token));
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("\"status\": \"ok\""));
        assert!(body.contains("\"accepted\""));
    }

    #[test]
    fn ingress_non_array_body_returns_400() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, _, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload("{}", Some(&token));
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("array"));
    }

    #[test]
    fn ingress_unknown_type_returns_200_and_accepts_type() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, _, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload(r#"[{"type":"unknown","x":1}]"#, Some(&token));
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("unknown"));
    }

    #[test]
    fn ingress_research_type_returns_200() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, _, _cleanup) = ensure_test_profile();
        let (status, body) =
            ingress_payload(r#"[{"type":"research","rid":1,"level":1}]"#, Some(&token));
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("research"));
    }

    #[test]
    fn ingress_officer_sync_prefers_explicit_tier_over_rank() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let payload = r#"[{"type":"officer","oid":"497650232","rank":2,"tier":5,"level":30}]"#;
        let (status, body) = ingress_payload(payload, Some(&token));
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("officer(1)"));

        let roster_path = profile_path(&profile_id, crate::data::profile_index::ROSTER_IMPORTED)
            .to_string_lossy()
            .to_string();
        let entries = import::load_imported_roster(&roster_path).expect("roster imported");
        let harry_kim = entries
            .iter()
            .find(|e| e.canonical_officer_id == "harry-kim-a79fdf")
            .expect("Harry Kim roster row");
        assert_eq!(harry_kim.source_oid.as_deref(), Some("497650232"));
        assert_eq!(harry_kim.rank, Some(2));
        assert_eq!(harry_kim.tier, Some(5));
        assert_eq!(harry_kim.level, Some(30));
    }

    #[test]
    fn ingress_research_persists_to_file() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload(
            r#"[{"type":"research","rid":919291,"level":3}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("research(1)"));
        let research_path = profile_path(&profile_id, RESEARCH_IMPORTED)
            .to_string_lossy()
            .to_string();
        let entries = import::load_imported_research(&research_path)
            .expect("research.imported.json should exist after sync");
        assert!(
            entries.iter().any(|e| e.rid == 919291 && e.level == 3),
            "expected rid=919291 level=3 in {:?}",
            entries
        );
        let sync_marker = profile_path(&profile_id, LAST_MOD_SYNC_JSON);
        assert!(
            sync_marker.is_file(),
            "expected last_mod_sync.json after persist"
        );
        let (st, status_body) = super::sync_status_payload(Some(&profile_id));
        assert_eq!(st, StatusCode::OK);
        assert!(
            status_body.contains("last_mod_sync_utc"),
            "sync status should include last_mod_sync_utc: {status_body}"
        );
    }

    #[test]
    fn ingress_buffs_persist_and_expired_removes() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload(
            r#"[{"type":"buffs","bid":777001,"level":3,"expiry_time":null}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("buffs(1)"));
        let path = profile_path(&profile_id, BUFFS_IMPORTED)
            .to_string_lossy()
            .to_string();
        let entries = import::load_imported_buffs(&path).expect("buffs.imported.json");
        assert!(
            entries
                .iter()
                .any(|e| e.bid == 777001 && e.level == 3 && e.expiry_time.is_none()),
            "expected buff 777001: {:?}",
            entries
        );

        let (status2, _) =
            ingress_payload(r#"[{"type":"expired_buffs","bid":777001}]"#, Some(&token));
        assert_eq!(status2, StatusCode::OK);
        let entries2 = import::load_imported_buffs(&path).unwrap_or_default();
        assert!(
            !entries2.iter().any(|e| e.bid == 777001),
            "expired_buffs should remove bid: {:?}",
            entries2
        );
    }

    #[test]
    fn ingress_battlelogs_persist_to_file() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let (status, resp) = ingress_payload(
            r#"[{"type":"battlelogs","seq":1},{"type":"battlelogs","seq":2}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(resp.contains("battlelogs(2)"));
        let path = profile_path(&profile_id, BATTLELOGS_IMPORTED)
            .to_string_lossy()
            .to_string();
        let raw = std::fs::read_to_string(&path).expect("battlelogs.imported.json");
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let arr = v
            .get("battlelogs")
            .and_then(|x| x.as_array())
            .expect("battlelogs array");
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0].get("seq"), Some(&json!(1)));
        assert_eq!(arr[1].get("seq"), Some(&json!(2)));
    }

    #[test]
    fn ingress_mod_singular_buffs_merge_and_expire_in_mixed_batches() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let path = profile_path(&profile_id, BUFFS_IMPORTED);
        let (status, response) = ingress_payload(
            r#"[{"type":"buff","bid":777101,"level":2,"expiry_time":1800000000},{"type":"buffs","bid":777102,"level":4,"expiry_time":null}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(response.contains("buffs(2)"));
        let entries = import::load_imported_buffs(&path.to_string_lossy()).unwrap();
        assert_eq!(entries.len(), 2);
        let timed = entries.iter().find(|e| e.bid == 777101).unwrap();
        assert_eq!(timed.level, 2);
        assert_eq!(timed.expiry_time, Some(1800000000));

        // A removal can be first, and each row's spelling is handled independently.
        let (status, response) = ingress_payload(
            r#"[{"type":"expired_buff","bid":777101},{"type":"buff","bid":777103,"level":5},{"type":"expired_buffs","bid":777102}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(response.contains("buffs(3)"));
        let entries = import::load_imported_buffs(&path.to_string_lossy()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].bid, 777103);
        assert_eq!(entries[0].level, 5);
        assert!(profile_path(&profile_id, LAST_MOD_SYNC_JSON).is_file());
    }

    #[test]
    fn ingress_mod_singular_battlelog_preserves_journal() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let log = json!({
            "type": "battlelog",
            "names": {},
            "journal": {
                "id": 777201,
                "initiator_fleet_data": {"ships": []},
                "target_fleet_data": {"ships": []},
                "rounds": [{"unknown_future_field": [1, 2, 3]}]
            }
        });
        let (status, response) = ingress_payload(&json!([log.clone()]).to_string(), Some(&token));
        assert_eq!(status, StatusCode::OK);
        assert!(response.contains("battlelogs(1)"));
        let raw = std::fs::read_to_string(profile_path(&profile_id, BATTLELOGS_IMPORTED)).unwrap();
        let stored: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(stored["battlelogs"], json!([log]));
        assert!(profile_path(&profile_id, LAST_MOD_SYNC_JSON).is_file());
    }

    #[test]
    fn battlelog_retries_are_idempotent_with_exact_large_ids() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (_token, profile_id, _cleanup) = ensure_test_profile();
        let path = profile_path(&profile_id, BATTLELOGS_IMPORTED);
        let first =
            json!({"type":"battlelog", "journal":{"id":9007199254740992u64, "original":true}});
        let adjacent = json!({"type":"battlelog", "journal":{"id":9007199254740993u64}});
        // Clean up duplicates from earlier append-only captures on the next ingress.
        std::fs::write(
            &path,
            json!({"battlelogs":[first.clone(),first.clone()]}).to_string(),
        )
        .unwrap();
        let retry = json!({"type":"battlelog", "names":{"optional":"later"}, "journal":{"id":"9007199254740992"}});
        let legacy = json!({"type":"battlelogs", "seq":1});
        let batch = [retry, adjacent.clone(), legacy.clone()];
        assert_eq!(
            super::apply_battlelogs_sync(&batch, &path.to_string_lossy()).unwrap(),
            3
        );
        let stored = super::load_savepoint_entries::<serde_json::Value>(
            &path.to_string_lossy(),
            "battlelogs",
        )
        .unwrap();
        assert_eq!(stored, vec![first, adjacent, legacy]);
        assert_eq!(
            super::apply_battlelogs_sync(&batch[..2], &path.to_string_lossy()).unwrap(),
            2
        );
        assert_eq!(
            super::load_savepoint_entries::<serde_json::Value>(
                &path.to_string_lossy(),
                "battlelogs"
            )
            .unwrap(),
            stored
        );
    }

    #[test]
    fn ingress_battlelogs_keeps_last_fifty() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let battle_path = profile_path(&profile_id, BATTLELOGS_IMPORTED);
        std::fs::create_dir_all(battle_path.parent().unwrap()).unwrap();
        let existing: Vec<serde_json::Value> = (0i64..40)
            .map(|i| json!({"type":"battlelogs","seq":i}))
            .collect();
        let seed = json!({
            "source_path": "stfc-mod sync",
            "battlelogs": existing,
        });
        std::fs::write(&battle_path, serde_json::to_string_pretty(&seed).unwrap()).unwrap();

        let new_batch: String = (40i64..55)
            .map(|i| format!(r#"{{"type":"battlelogs","seq":{i}}}"#))
            .collect::<Vec<_>>()
            .join(",");
        let body = format!("[{new_batch}]");
        let (status, resp) = ingress_payload(&body, Some(&token));
        assert_eq!(status, StatusCode::OK);
        assert!(resp.contains("battlelogs(15)"));
        let raw = std::fs::read_to_string(&battle_path).unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let arr = v["battlelogs"].as_array().unwrap();
        assert_eq!(arr.len(), 50);
        assert_eq!(arr[0]["seq"].as_i64().unwrap(), 5);
        assert_eq!(arr[49]["seq"].as_i64().unwrap(), 54);
    }

    #[test]
    fn ingress_buildings_persist_to_file() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload(
            r#"[{"type":"buildings","bid":919292,"level":5}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("buildings(1)"));
        let buildings_path = profile_path(&profile_id, BUILDINGS_IMPORTED)
            .to_string_lossy()
            .to_string();
        let entries = import::load_imported_buildings(&buildings_path)
            .expect("buildings.imported.json should exist after sync");
        assert!(
            entries.iter().any(|e| e.bid == 919292 && e.level == 5),
            "expected bid=919292 level=5 in {:?}",
            entries
        );
    }

    #[test]
    fn ingress_ships_persist_to_file() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload(
            r#"[{"type":"ships","psid":919293,"tier":2,"level":10,"level_percentage":0.5,"hull_id":100,"components":[1,2,3]}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("ships(1)"));
        let ships_path = profile_path(&profile_id, SHIPS_IMPORTED)
            .to_string_lossy()
            .to_string();
        let entries = import::load_imported_ships(&ships_path)
            .expect("ships.imported.json should exist after sync");
        assert!(
            entries
                .iter()
                .any(|e| { e.psid == 919293 && e.tier == 2 && e.level == 10 && e.hull_id == 100 }),
            "expected psid=919293 in {:?}",
            entries
        );
    }

    #[test]
    fn ingress_module_type_persists_to_file() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload(
            r#"[{"type":"module","bid":919294,"level":7}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("buildings(1)"));
        let buildings_path = profile_path(&profile_id, BUILDINGS_IMPORTED)
            .to_string_lossy()
            .to_string();
        let entries = import::load_imported_buildings(&buildings_path)
            .expect("buildings.imported.json should exist after sync");
        assert!(
            entries.iter().any(|e| e.bid == 919294 && e.level == 7),
            "expected bid=919294 level=7 in {:?}",
            entries
        );
    }

    #[test]
    fn ingress_ship_type_persists_to_file() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload(
            r#"[{"type":"ship","psid":919295,"tier":3,"level":15,"level_percentage":0.0,"hull_id":200,"components":[]}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("ships(1)"));
        let ships_path = profile_path(&profile_id, SHIPS_IMPORTED)
            .to_string_lossy()
            .to_string();
        let entries = import::load_imported_ships(&ships_path)
            .expect("ships.imported.json should exist after sync");
        assert!(
            entries
                .iter()
                .any(|e| { e.psid == 919295 && e.tier == 3 && e.level == 15 && e.hull_id == 200 }),
            "expected psid=919295 in {:?}",
            entries
        );
    }

    #[test]
    fn ingress_ft_persists_to_file() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload(
            r#"[{"type":"ft","fid":919296,"tier":1,"level":5,"shard_count":10}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("ft(1)"));
        let ft_path = profile_path(&profile_id, FORBIDDEN_TECH_IMPORTED)
            .to_string_lossy()
            .to_string();
        let entries = import::load_imported_forbidden_tech(&ft_path)
            .expect("forbidden_tech.imported.json should exist after sync");
        assert!(
            entries
                .iter()
                .any(|e| { e.fid == 919296 && e.tier == 1 && e.level == 5 && e.shard_count == 10 }),
            "expected fid=919296 in {:?}",
            entries
        );
    }

    /// stfc-mod queues forbidden/chaos tech with JSON type "tech" (not "ft").
    #[test]
    fn ingress_tech_type_persists_to_forbidden_tech_file() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, profile_id, _cleanup) = ensure_test_profile();
        let (status, body) = ingress_payload(
            r#"[{"type":"tech","fid":424242,"tier":2,"level":3,"shard_count":0}]"#,
            Some(&token),
        );
        assert_eq!(status, StatusCode::OK);
        assert!(body.contains("tech(1)"));
        let ft_path = profile_path(&profile_id, FORBIDDEN_TECH_IMPORTED)
            .to_string_lossy()
            .to_string();
        let entries = import::load_imported_forbidden_tech(&ft_path)
            .expect("forbidden_tech.imported.json should exist after tech sync");
        assert!(
            entries
                .iter()
                .any(|e| e.fid == 424242 && e.tier == 2 && e.level == 3),
            "expected fid=424242 in {:?}",
            entries
        );
    }

    /// `id_registry.json` keys are decimal strings; numeric sync `oid` must match (not `{:E}`).
    #[test]
    fn oid_to_map_key_uses_decimal_strings() {
        use super::oid_to_map_key;
        assert_eq!(
            oid_to_map_key(Some(&json!(1458469333_u64))).unwrap(),
            "1458469333"
        );
        assert_eq!(
            oid_to_map_key(Some(&json!(1458469333.0))).unwrap(),
            "1458469333"
        );
        assert_eq!(
            oid_to_map_key(Some(&json!("1458469333"))).unwrap(),
            "1458469333"
        );
    }

    /// An explicit override wins; blank/whitespace falls back to the asset-root default so a stray
    /// empty env var cannot silently drop the log in the process CWD.
    #[test]
    fn sync_log_path_resolves_override_then_asset_root() {
        use super::{sync_log_path_from, SYNC_LOG_PATH};

        assert_eq!(
            sync_log_path_from(Some("/tmp/kobayashi-override.log")),
            std::path::Path::new("/tmp/kobayashi-override.log")
        );

        let default = crate::runtime_paths::resolve(SYNC_LOG_PATH);
        assert_eq!(sync_log_path_from(None), default);
        assert_eq!(sync_log_path_from(Some("")), default);
        assert_eq!(sync_log_path_from(Some("   ")), default);
        assert!(
            default.is_absolute(),
            "asset-root default should not be CWD-relative: {default:?}"
        );
    }

    /// Regression: ingress traffic from the test suite must land in the redirected temp log, leaving
    /// the checkout's `sync.log` untouched.
    #[test]
    fn ingress_appends_to_redirected_log_not_the_checkout() {
        let _guard = SYNC_TEST_LOCK.lock().unwrap();
        let (token, _, _cleanup) = ensure_test_profile();

        let redirected = std::env::var(super::SYNC_LOG_PATH_ENV).expect("redirect installed");
        assert_eq!(super::sync_log_path(), std::path::Path::new(&redirected));

        let checkout_log = crate::runtime_paths::resolve(super::SYNC_LOG_PATH);
        let checkout_len_before = std::fs::metadata(&checkout_log).map(|m| m.len()).ok();
        let redirected_len_before = std::fs::metadata(&redirected).map(|m| m.len()).unwrap_or(0);

        let (status, _) = ingress_payload("[]", Some(&token));
        assert_eq!(status, StatusCode::OK);

        let redirected_len_after = std::fs::metadata(&redirected).map(|m| m.len()).unwrap_or(0);
        assert!(
            redirected_len_after > redirected_len_before,
            "ingress should append to {redirected}"
        );
        assert_eq!(
            std::fs::metadata(&checkout_log).map(|m| m.len()).ok(),
            checkout_len_before,
            "checkout sync.log must not be written by tests"
        );
    }
}
