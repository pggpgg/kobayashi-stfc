use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::data::forbidden_chaos::{ForbiddenChaosList, ForbiddenChaosRecord};
use crate::data::import::ShipEntry;

use super::{
    forbidden_chaos_record_is_chaos_lane, forbidden_chaos_record_is_forbidden_lane, PlayerProfile,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShipTechLoadout {
    pub forbidden_fid: Option<i64>,
    pub chaos_fid: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipTechSlot {
    Forbidden,
    Chaos,
}

impl ShipTechSlot {
    pub fn accepts(self, record: &ForbiddenChaosRecord) -> bool {
        match self {
            Self::Forbidden => forbidden_chaos_record_is_forbidden_lane(record),
            Self::Chaos => forbidden_chaos_record_is_chaos_lane(record),
        }
    }
}

/// Apply a slot edit and move a selected item out of its old slot, if any.
pub fn assign_ship_tech(
    loadouts: &mut BTreeMap<i64, ShipTechLoadout>,
    psid: i64,
    slot: ShipTechSlot,
    fid: Option<i64>,
) {
    if let Some(fid) = fid {
        for loadout in loadouts.values_mut() {
            if loadout.forbidden_fid == Some(fid) {
                loadout.forbidden_fid = None;
            }
            if loadout.chaos_fid == Some(fid) {
                loadout.chaos_fid = None;
            }
        }
    }
    let loadout = loadouts.entry(psid).or_default();
    match slot {
        ShipTechSlot::Forbidden => loadout.forbidden_fid = fid,
        ShipTechSlot::Chaos => loadout.chaos_fid = fid,
    }
    loadouts.retain(|_, loadout| *loadout != ShipTechLoadout::default());
}

/// Match the requested hull and prefer the requested tier and level among its owned copies.
/// When the request omits a tier or level, or uses a hypothetical upgrade, use the best
/// available copy. Break ties with the same PSID ordering as synced component resolution.
pub fn owned_ship_for_loadout(
    imported_ships: &[ShipEntry],
    hull_ids: &HashMap<i64, String>,
    canonical_ship_id: &str,
    tier: Option<u32>,
    level: Option<u32>,
) -> Option<i64> {
    imported_ships
        .iter()
        .filter(|entry| {
            hull_ids
                .get(&entry.hull_id)
                .is_some_and(|id| id == canonical_ship_id)
        })
        .max_by_key(|entry| {
            (
                tier.is_none_or(|tier| entry.tier == i64::from(tier)),
                level.is_none_or(|level| entry.level == i64::from(level)),
                entry.tier,
                entry.level,
                entry.psid,
            )
        })
        .map(|entry| entry.psid)
}

/// Resolve the selected ship's valid tech in merge order. Inventory does not equip a ship.
pub fn resolve_effective_tech_fids(
    profile: &PlayerProfile,
    psid: Option<i64>,
    catalog: &ForbiddenChaosList,
) -> Vec<i64> {
    let Some(loadout) = psid.and_then(|id| profile.ship_tech_loadouts.get(&id)) else {
        return Vec::new();
    };
    [
        (loadout.forbidden_fid, ShipTechSlot::Forbidden),
        (loadout.chaos_fid, ShipTechSlot::Chaos),
    ]
    .into_iter()
    .filter_map(|(fid, slot)| {
        let fid = fid?;
        catalog
            .items
            .iter()
            .any(|record| record.fid == Some(fid) && slot.accepts(record))
            .then_some(fid)
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ship_loadout_uses_the_requested_copy_and_ignores_legacy_slots() {
        let hull_ids = HashMap::from([(10, "ship".into()), (20, "other_ship".into())]);
        let ship = |psid, hull_id, tier, level| ShipEntry {
            psid,
            tier,
            level,
            level_percentage: 0.0,
            hull_id,
            components: Vec::new(),
        };
        let ships = [
            ship(101, 10, 3, 12),
            ship(102, 10, 4, 20),
            ship(103, 20, 4, 20),
        ];
        let profile: PlayerProfile = serde_json::from_str(
            r#"{
                "equipped_forbidden_fid": 1,
                "equipped_chaos_fid": 2,
                "ship_tech_loadouts": {
                    "101": {"forbidden_fid": 1, "chaos_fid": 2},
                    "103": {"forbidden_fid": 99, "chaos_fid": 1}
                }
            }"#,
        )
        .unwrap();
        let catalog: ForbiddenChaosList = serde_json::from_str(
            r#"{"items":[
              {"fid":1,"name":"Legacy catalog tech","tech_type":"","bonuses":[]},
              {"fid":2,"name":"Chaos tech","tech_type":"chaos","bonuses":[]}
            ]}"#,
        )
        .unwrap();
        let low = owned_ship_for_loadout(&ships, &hull_ids, "ship", Some(3), Some(12));
        let high = owned_ship_for_loadout(&ships, &hull_ids, "ship", Some(4), Some(20));
        let default = owned_ship_for_loadout(&ships, &hull_ids, "ship", None, None);
        assert_eq!(low, Some(101));
        assert_eq!(high, Some(102));
        assert_eq!(default, high);
        assert_eq!(resolve_effective_tech_fids(&profile, low, &catalog), [1, 2]);
        assert!(resolve_effective_tech_fids(&profile, high, &catalog).is_empty());
        assert!(resolve_effective_tech_fids(&profile, Some(103), &catalog).is_empty());
        assert!(resolve_effective_tech_fids(&profile, None, &catalog).is_empty());
    }
}
