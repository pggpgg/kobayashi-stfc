//! Machine-readable commands for the executable. These bypass server and profile-index startup.
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Parser, ValueEnum};
use kobayashi::data::{
    catalog::{Catalog, CatalogQuery, DEFAULT_LIMIT, MAX_LIMIT},
    data_registry::DataRegistry,
    hostile::{load_hostile_index, DEFAULT_HOSTILES_INDEX_PATH},
    hostile_loca::{
        load_hostile_catalog_meta, load_hostile_loca_display_names, load_resource_display_names,
        load_system_display_names,
    },
    officer::{load_canonical_officers, DEFAULT_CANONICAL_OFFICERS_PATH},
    profile_index::{profile_data_dir, DEMO_PROFILE_ID},
    ship::{load_extended_ship_index, DEFAULT_SHIPS_EXTENDED_DIR},
};
use kobayashi::server::api::{optimize_payload, simulate_payload, OptimizePayloadError};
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
        #[arg(long, default_value_t = DEFAULT_LIMIT, value_parser = clap::value_parser!(u32).range(1..=i64::from(MAX_LIMIT)))]
        limit: u32,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
    /// Run a Workspace /api/simulate request offline. Emit the full JSON response.
    Evaluate(WorkspaceArgs),
    /// Run a Workspace /api/optimize request offline. Use result_limit for a short ranking.
    Search(WorkspaceArgs),
}

#[derive(Args)]
struct WorkspaceArgs {
    /// Read a JSON file instead of standard input.
    #[arg(long)]
    input: Option<PathBuf>,
    /// Process one request per nonblank line, with one response each in input order.
    #[arg(long)]
    jsonl: bool,
    /// Local attacker profile ID. Defaults to the bundled demo, even with another active profile.
    #[arg(long, default_value = DEMO_PROFILE_ID)]
    profile: String,
}

// Load only the requested public catalog. The CLI does not need a server registry.
fn load_catalog(kind: Kind) -> io::Result<Catalog> {
    Ok(match kind {
        Kind::Officers => {
            Catalog::officers(&load_canonical_officers(DEFAULT_CANONICAL_OFFICERS_PATH)?)
        }
        Kind::Ships => Catalog::ships(
            &load_extended_ship_index(Path::new(DEFAULT_SHIPS_EXTENDED_DIR))
                .ok_or_else(|| io::Error::other("could not load ship index"))?,
        ),
        Kind::Hostiles => {
            let root = kobayashi::runtime_paths::asset_root();
            let names = load_hostile_loca_display_names(root);
            let locations = load_hostile_catalog_meta(
                root,
                &load_system_display_names(root),
                &load_resource_display_names(root),
            );
            let index = load_hostile_index(DEFAULT_HOSTILES_INDEX_PATH)
                .ok_or_else(|| io::Error::other("could not load hostile index"))?;
            Catalog::hostiles(&index, &names, &locations)
        }
    })
}

// Match the HTTP CPU request limit, including for a single record of a long stream.
const MAX_REQUEST: u64 = 2 * 1024 * 1024;

fn run_requests(
    args: &WorkspaceArgs,
    execute: impl Fn(&DataRegistry, &str, &str) -> Result<String, serde_json::Value>,
) -> io::Result<bool> {
    // Open relative paths before the runtime can change the working directory.
    let mut input: Box<dyn BufRead> = match &args.input {
        Some(path) => Box::new(BufReader::new(File::open(path)?)),
        None => Box::new(io::stdin().lock()),
    };
    kobayashi::runtime_paths::activate_asset_root()?;
    kobayashi::parallel::init_from_env();
    let profile = args.profile.as_str();
    let jsonl = args.jsonl;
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
            return Err(io::Error::other("request exceeds 2 MiB"));
        }
        if jsonl && bytes.trim_ascii().is_empty() {
            continue;
        }
        seen = true;
        let body = std::str::from_utf8(&bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        match execute(&registry, body.trim_start_matches('\u{feff}'), profile) {
            Ok(response) => writeln!(output, "{response}")?,
            Err(error) => {
                success = false;
                writeln!(output, "{error}")?;
            }
        }
        output.flush()?;
        if !jsonl {
            break;
        }
    }
    if !seen {
        return Err(io::Error::other("no requests"));
    }
    Ok(success)
}

pub fn run() -> io::Result<bool> {
    match Offline::parse() {
        Offline::Catalog {
            kind,
            query,
            level,
            system,
            resource,
            limit,
            offset,
        } => {
            kobayashi::runtime_paths::activate_asset_root()?;
            let catalog = load_catalog(kind)?;
            let page = catalog
                .search(&CatalogQuery {
                    q: query,
                    level,
                    system,
                    resource,
                    offset,
                    limit: Some(limit),
                })
                .map_err(io::Error::other)?;
            let mut stdout = io::stdout().lock();
            serde_json::to_writer(&mut stdout, &page)?;
            writeln!(stdout)?;
            Ok(true)
        }
        Offline::Evaluate(args) => run_requests(&args, |registry, body, profile| {
            simulate_payload(registry, body, Some(profile))
                .map_err(|error| json!({"status": "error", "message": error.to_string()}))
        }),
        Offline::Search(args) => run_requests(&args, |registry, body, profile| {
            optimize_payload(registry, body, Some(profile)).map_err(|error| match error {
                OptimizePayloadError::Validation(details) => json!(details),
                OptimizePayloadError::Parse(error) => {
                    json!({"status": "error", "message": error.to_string()})
                }
            })
        }),
    }
}
