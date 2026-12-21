//! Machine-readable commands for the executable. These bypass server and profile-index startup.
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use clap::{Parser, ValueEnum};
use kobayashi::data::{
    data_registry::DataRegistry,
    hostile::{load_hostile_index, DEFAULT_HOSTILES_INDEX_PATH},
    hostile_loca::{
        load_hostile_catalog_meta, load_hostile_loca_display_names, load_resource_display_names,
        load_system_display_names, resolve_hostile_display_name,
    },
    officer::{load_canonical_officers, DEFAULT_CANONICAL_OFFICERS_PATH},
    profile_index::{profile_data_dir, DEMO_PROFILE_ID},
    ship::{load_extended_ship_index, DEFAULT_SHIPS_EXTENDED_DIR},
};
use kobayashi::server::api::simulate_payload;
use serde::Serialize;
use serde_json::json;

#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum Kind {
    Ships,
    Hostiles,
    Officers,
}

#[derive(Parser)]
#[command(name = "kobayashi")]
enum Offline {
    /// Look up IDs by name or ID, without reading a player profile.
    Catalog {
        #[arg(value_enum)]
        kind: Kind,
        /// Case-insensitive substring. Exact matches come first.
        #[arg(default_value = "")]
        query: String,
        /// Restrict hostile matches to this level.
        #[arg(long)]
        level: Option<u32>,
        /// Restrict hostiles to a spawn system (case-insensitive substring).
        #[arg(long)]
        system: Option<String>,
        /// Restrict hostiles by primary loot name (case-insensitive substring).
        #[arg(long)]
        resource: Option<String>,
        #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..=100))]
        limit: u32,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Run a Workspace /api/simulate request offline. Emit the full JSON response.
    Evaluate {
        /// Read a JSON file instead of standard input.
        #[arg(long)]
        input: Option<PathBuf>,
        /// Process one request per nonblank line, with one response each in input order.
        #[arg(long)]
        jsonl: bool,
        /// Local attacker profile ID. Defaults to the bundled demo, even with another active profile.
        #[arg(long, default_value = DEMO_PROFILE_ID)]
        profile: String,
    },
}

#[derive(Serialize)]
struct Entry {
    id: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    level: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ship_class: Option<String>,
    #[serde(flatten)]
    spawn: Option<Spawn>,
}

#[derive(Serialize)]
struct Spawn {
    system_names: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    warp: Option<u32>,
    has_loot: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    primary_resource_name: Option<String>,
}

fn entries(kind: Kind) -> io::Result<Vec<Entry>> {
    Ok(match kind {
        Kind::Officers => load_canonical_officers(DEFAULT_CANONICAL_OFFICERS_PATH)?
            .into_iter()
            .map(|o| Entry {
                id: o.id,
                name: o.name,
                level: None,
                ship_class: None,
                spawn: None,
            })
            .collect(),
        Kind::Ships => load_extended_ship_index(Path::new(DEFAULT_SHIPS_EXTENDED_DIR))
            .ok_or_else(|| io::Error::other("could not load ship index"))?
            .ships
            .into_iter()
            .map(|s| Entry {
                id: s.id,
                name: s.ship_name,
                level: None,
                ship_class: Some(s.ship_class),
                spawn: None,
            })
            .collect(),
        Kind::Hostiles => {
            let root = kobayashi::runtime_paths::asset_root();
            let names = load_hostile_loca_display_names(root);
            let mut locations = load_hostile_catalog_meta(
                root,
                &load_system_display_names(root),
                &load_resource_display_names(root),
            );
            load_hostile_index(DEFAULT_HOSTILES_INDEX_PATH)
                .ok_or_else(|| io::Error::other("could not load hostile index"))?
                .hostiles
                .into_iter()
                .map(|h| Entry {
                    spawn: locations.remove(&h.id).map(|meta| Spawn {
                        system_names: meta.system_names,
                        warp: (meta.warp > 0).then_some(meta.warp),
                        has_loot: meta.has_loot,
                        primary_resource_name: meta.primary_resource_name,
                    }),
                    id: h.id,
                    name: resolve_hostile_display_name(&names, h.loca_id, &h.hostile_name),
                    level: Some(h.level),
                    ship_class: Some(h.ship_class),
                })
                .collect()
        }
    })
}

fn catalog(
    kind: Kind,
    query: &str,
    level: Option<u32>,
    system: Option<String>,
    resource: Option<String>,
    offset: usize,
    limit: u32,
) -> io::Result<()> {
    if kind != Kind::Hostiles && (level.is_some() || system.is_some() || resource.is_some()) {
        return Err(io::Error::other(
            "--level, --system and --resource apply only to hostiles",
        ));
    }
    let system = system.map(|s| s.trim().to_lowercase());
    let resource = resource.map(|s| s.trim().to_lowercase());
    let query = query.trim().to_lowercase();
    let mut matches = entries(kind)?;
    matches.retain(|item| {
        (level.is_none() || item.level == level)
            && system.as_ref().is_none_or(|s| {
                item.spawn.as_ref().is_some_and(|m| {
                    m.system_names
                        .iter()
                        .any(|name| name.to_lowercase().contains(s))
                })
            })
            && resource.as_ref().is_none_or(|r| {
                item.spawn
                    .as_ref()
                    .and_then(|m| m.primary_resource_name.as_ref())
                    .is_some_and(|name| name.to_lowercase().contains(r))
            })
            && (item.name.to_lowercase().contains(&query)
                || item.id.to_lowercase().contains(&query))
    });
    matches.sort_by_cached_key(|item| {
        let name = item.name.to_lowercase();
        let id = item.id.to_lowercase();
        (
            id != query,
            name != query,
            !name.starts_with(&query),
            name,
            item.level,
            id,
        )
    });
    let total = matches.len();
    let items: Vec<_> = matches
        .into_iter()
        .skip(offset)
        .take(limit as usize)
        .collect();
    writeln!(
        io::stdout().lock(),
        "{}",
        json!({ "total": total, "offset": offset, "items": items })
    )
}

// Match the HTTP CPU request limit, including for a single record of a long stream.
const MAX_REQUEST: u64 = 2 * 1024 * 1024;

fn evaluate(mut input: impl BufRead, jsonl: bool, profile: &str) -> io::Result<bool> {
    if profile.is_empty()
        || !profile
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        || !profile_data_dir(profile).is_dir()
    {
        return Err(io::Error::other("invalid or missing local profile"));
    }
    let registry = DataRegistry::load()?;
    let mut output = io::stdout().lock();
    let mut bytes = Vec::new();
    let mut seen = false;
    let mut success = true;
    loop {
        bytes.clear();
        let mut bounded = input.by_ref().take(MAX_REQUEST + 3);
        if jsonl {
            bounded.read_until(b'\n', &mut bytes)?;
            if bytes.is_empty() {
                break;
            }
            if bytes.last() == Some(&b'\n') {
                bytes.pop();
            }
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
        } else {
            bounded.read_to_end(&mut bytes)?;
        }
        if bytes.len() as u64 > MAX_REQUEST {
            return Err(io::Error::other("simulation request exceeds 2 MiB"));
        }
        if jsonl && bytes.trim_ascii().is_empty() {
            continue;
        }
        seen = true;
        let body = std::str::from_utf8(&bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        match simulate_payload(
            &registry,
            body.trim_start_matches('\u{feff}'),
            Some(profile),
        ) {
            Ok(response) => writeln!(output, "{response}")?,
            Err(error) => {
                success = false;
                writeln!(
                    output,
                    "{}",
                    json!({"status": "error", "message": error.to_string()})
                )?;
            }
        }
        output.flush()?;
        if !jsonl {
            break;
        }
    }
    if !seen {
        return Err(io::Error::other("no simulation requests"));
    }
    Ok(success)
}

pub fn run() -> io::Result<bool> {
    let command = Offline::parse();
    // Open relative paths before the runtime can change the working directory.
    let file = match &command {
        Offline::Evaluate {
            input: Some(path), ..
        } => Some(File::open(path)?),
        _ => None,
    };
    kobayashi::runtime_paths::activate_asset_root()?;
    match command {
        Offline::Catalog {
            kind,
            query,
            level,
            system,
            resource,
            limit,
            offset,
        } => {
            catalog(kind, &query, level, system, resource, offset, limit)?;
            Ok(true)
        }
        Offline::Evaluate { jsonl, profile, .. } => {
            kobayashi::parallel::init_from_env();
            match file {
                Some(file) => evaluate(BufReader::new(file), jsonl, &profile),
                None => evaluate(io::stdin().lock(), jsonl, &profile),
            }
        }
    }
}
