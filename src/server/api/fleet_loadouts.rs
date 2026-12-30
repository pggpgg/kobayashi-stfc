use serde::{Deserialize, Serialize, Serializer};

use super::{load_profile_from_path, resolve_profile_id, DataRegistry};
use crate::data::atomic_file::write_atomic;
use crate::data::import::{load_imported_forbidden_tech, load_imported_ships};
use crate::data::profile::{assign_ship_tech, PlayerProfile, ShipTechLoadout, ShipTechSlot};
use crate::data::profile_index::{
    profile_path, profile_store_transaction, FORBIDDEN_TECH_IMPORTED, PROFILE_JSON, SHIPS_IMPORTED,
};

#[derive(Serialize)]
struct FleetShip {
    #[serde(serialize_with = "serialize_psid")]
    psid: i64,
    ship_id: String,
    ship_name: String,
    tier: i64,
    level: i64,
    loadout: ShipTechLoadout,
}

fn serialize_psid<S: Serializer>(psid: &i64, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(psid)
}

#[derive(Serialize)]
struct FleetTech {
    fid: i64,
    name: String,
    tier: i64,
    level: i64,
    slot: ShipTechSlot,
}

#[derive(Serialize)]
struct FleetLoadouts {
    ships: Vec<FleetShip>,
    inventory: Vec<FleetTech>,
    legacy: ShipTechLoadout,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FleetLoadoutChange {
    psid: String,
    slot: ShipTechSlot,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    fid: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FleetLoadoutsUpdate {
    changes: Vec<FleetLoadoutChange>,
}

fn list_loadouts(registry: &DataRegistry, pid: &str, profile: &PlayerProfile) -> FleetLoadouts {
    let ship_index = registry.ship_index();
    let mut ships: Vec<_> =
        load_imported_ships(&profile_path(pid, SHIPS_IMPORTED).to_string_lossy())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|entry| {
                let ship_id = registry.hull_id_registry().get(&entry.hull_id)?;
                let ship = ship_index?.ships.iter().find(|ship| &ship.id == ship_id)?;
                Some(FleetShip {
                    psid: entry.psid,
                    ship_id: ship.id.clone(),
                    ship_name: ship.ship_name.clone(),
                    tier: entry.tier,
                    level: entry.level,
                    loadout: profile
                        .ship_tech_loadouts
                        .get(&entry.psid)
                        .copied()
                        .unwrap_or_default(),
                })
            })
            .collect();
    ships.sort_by(|a, b| {
        a.ship_name
            .cmp(&b.ship_name)
            .then_with(|| (b.tier, b.level, b.psid).cmp(&(a.tier, a.level, a.psid)))
    });

    let catalog = registry.forbidden_chaos_catalog();
    let mut inventory: Vec<_> =
        load_imported_forbidden_tech(&profile_path(pid, FORBIDDEN_TECH_IMPORTED).to_string_lossy())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|entry| {
                let record = catalog?
                    .items
                    .iter()
                    .find(|record| record.fid == Some(entry.fid))?;
                let slot = [ShipTechSlot::Forbidden, ShipTechSlot::Chaos]
                    .into_iter()
                    .find(|slot| slot.accepts(record))?;
                Some(FleetTech {
                    fid: entry.fid,
                    name: record.name.clone(),
                    tier: entry.tier,
                    level: entry.level,
                    slot,
                })
            })
            .collect();
    inventory.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.fid.cmp(&b.fid)));
    FleetLoadouts {
        ships,
        inventory,
        legacy: ShipTechLoadout {
            forbidden_fid: profile.equipped_forbidden_fid,
            chaos_fid: profile.equipped_chaos_fid,
        },
    }
}

pub fn fleet_loadouts_get_payload(
    registry: &DataRegistry,
    profile_id: Option<&str>,
) -> Result<String, serde_json::Error> {
    let pid = resolve_profile_id(profile_id);
    let profile = load_profile_from_path(&profile_path(&pid, PROFILE_JSON))?;
    serde_json::to_string(&list_loadouts(registry, &pid, &profile))
}

pub fn fleet_loadouts_put_payload(
    registry: &DataRegistry,
    profile_id: Option<&str>,
    body: &str,
) -> Result<String, serde_json::Error> {
    let update: FleetLoadoutsUpdate = serde_json::from_str(body)?;
    let _transaction = profile_store_transaction().map_err(serde_json::Error::io)?;
    let pid = resolve_profile_id(profile_id);
    let path = profile_path(&pid, PROFILE_JSON);
    let mut profile = load_profile_from_path(&path)?;
    let mut snapshot = list_loadouts(registry, &pid, &profile);
    for edit in update.changes {
        let psid = edit
            .psid
            .parse::<i64>()
            .ok()
            .filter(|id| {
                id.to_string() == edit.psid && snapshot.ships.iter().any(|ship| ship.psid == *id)
            })
            .ok_or_else(|| invalid_input("Choose a synced ship from this profile."))?;
        if let Some(fid) = edit.fid {
            if !snapshot
                .inventory
                .iter()
                .any(|item| item.fid == fid && item.slot == edit.slot)
            {
                return Err(invalid_input("Choose an owned item for this tech slot."));
            }
            if profile.equipped_forbidden_fid == Some(fid) {
                profile.equipped_forbidden_fid = None;
            }
            if profile.equipped_chaos_fid == Some(fid) {
                profile.equipped_chaos_fid = None;
            }
        }
        assign_ship_tech(&mut profile.ship_tech_loadouts, psid, edit.slot, edit.fid);
    }
    snapshot.legacy = ShipTechLoadout {
        forbidden_fid: profile.equipped_forbidden_fid,
        chaos_fid: profile.equipped_chaos_fid,
    };
    for ship in &mut snapshot.ships {
        ship.loadout = profile
            .ship_tech_loadouts
            .get(&ship.psid)
            .copied()
            .unwrap_or_default();
    }
    let response = serde_json::to_string(&snapshot)?;
    let contents = serde_json::to_vec(&profile)?;
    write_atomic(&path, &contents).map_err(serde_json::Error::io)?;
    Ok(response)
}

pub fn fleet_loadouts_delete_ship_payload(
    registry: &DataRegistry,
    profile_id: Option<&str>,
    psid_raw: &str,
) -> Result<String, serde_json::Error> {
    let psid = psid_raw
        .parse::<i64>()
        .ok()
        .filter(|id| id.to_string() == psid_raw)
        .ok_or_else(|| invalid_input("Choose a synced ship from this profile."))?;
    let _transaction = profile_store_transaction().map_err(serde_json::Error::io)?;
    let pid = resolve_profile_id(profile_id);
    let profile_json_path = profile_path(&pid, PROFILE_JSON);
    let mut profile = load_profile_from_path(&profile_json_path)?;
    let ships_path = profile_path(&pid, SHIPS_IMPORTED)
        .to_string_lossy()
        .to_string();

    // Prepare profile.json serialization up front before mutating ships.imported.json.
    let removed_loadout = profile.ship_tech_loadouts.remove(&psid).is_some();
    let profile_bytes = if removed_loadout {
        Some(serde_json::to_vec(&profile)?)
    } else {
        None
    };

    let removed = crate::server::sync::remove_synced_ship(psid, &ships_path)
        .map_err(|error| serde_json::Error::io(std::io::Error::other(error.to_string())))?;
    if !removed {
        return Err(not_found("Synced ship not found in this profile."));
    }
    if let Some(bytes) = profile_bytes {
        write_atomic(&profile_json_path, &bytes).map_err(serde_json::Error::io)?;
    }

    serde_json::to_string(&list_loadouts(registry, &pid, &profile))
}

fn invalid_input(message: &str) -> serde_json::Error {
    serde_json::Error::io(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        message,
    ))
}

fn not_found(message: &str) -> serde_json::Error {
    serde_json::Error::io(std::io::Error::new(std::io::ErrorKind::NotFound, message))
}
