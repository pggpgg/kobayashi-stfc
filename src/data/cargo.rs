//! Ship cargo is a post-fight limit. Add all applicable percentages to the
//! same installed bay + tier base, including percentages supplied by the crew.
//! Protected cargo and bonuses to the resources dropped are separate stats.

use std::collections::HashMap;
use std::sync::LazyLock;

use serde::Serialize;

use super::import::{BuildingEntry, GlobalBuffEntry, ResearchEntry};
use super::ship::ShipRecord;

#[derive(Clone, Copy, Debug)]
pub(crate) struct CargoHold {
    base: f64,
    pub account_bonus: f64,
}

impl CargoHold {
    pub fn capacity(self, crew_bonus: f64) -> f64 {
        (self.base * (1.0 + self.account_bonus + crew_bonus)).round()
    }

    pub fn resolve(
        base: Option<f64>,
        ship: Option<&ShipRecord>,
        buildings: &[BuildingEntry],
        research: &[ResearchEntry],
        buffs: &[GlobalBuffEntry],
        now: i64,
    ) -> Option<Self> {
        let base = base.filter(|v| v.is_finite() && *v > 0.0)?;
        let ship = ship?;
        // A project or building may also appear as a synced global buff.
        // Count each buff ID once, falling back to its active rank when an
        // owned level is missing. Distinct IDs with the same text stack.
        let mut active = HashMap::<i64, i64>::new();
        for b in buffs
            .iter()
            .filter(|b| b.level > 0 && b.expiry_time.is_none_or(|t| t > now))
        {
            let rank = active.entry(b.bid).or_default();
            *rank = (*rank).max(b.level);
        }
        let mut account_bonus = 0.0;
        for source in CATALOG.iter().filter(|s| s.scope.matches(ship)) {
            let owned = match source.owner {
                Owner::Research(rid) => research
                    .iter()
                    .filter(|r| r.rid == rid)
                    .map(|r| r.level)
                    .max(),
                Owner::Building(bid) => buildings
                    .iter()
                    .filter(|b| b.bid == bid)
                    .map(|b| b.level)
                    .max(),
                Owner::Buff => None,
            };
            if let Some(level) = owned
                .filter(|l| *l > 0)
                .or_else(|| active.get(&source.id).copied())
            {
                if let Some(value) = source.values.get((level - 1) as usize) {
                    account_bonus += value;
                }
            }
        }
        Some(Self {
            base,
            account_bonus,
        })
    }
}

#[derive(Clone, Copy, Serialize)]
enum Owner {
    Buff,
    Research(i64),
    Building(i64),
}

#[derive(Clone, Copy, Serialize)]
enum Scope {
    All,
    Hull(&'static str),
    Survey,
    Faction(&'static str),
    SurveyFaction(&'static str),
    Fkr,
    GradeSix,
    SurveySixPlus,
}

impl Scope {
    fn matches(self, ship: &ShipRecord) -> bool {
        let faction = ship.faction.as_deref();
        let survey = ship.ship_class.eq_ignore_ascii_case("survey");
        match self {
            Self::All => true,
            Self::Hull(id) => ship.id == id,
            Self::Survey => survey,
            Self::Faction(f) => faction == Some(f),
            Self::SurveyFaction(f) => survey && faction == Some(f),
            Self::Fkr => matches!(faction, Some("federation" | "klingon" | "romulan")),
            Self::GradeSix => ship.grade == Some(6),
            Self::SurveySixPlus => survey && ship.grade.is_some_and(|g| g >= 6),
        }
    }
}

#[derive(Serialize)]
struct Source {
    id: i64,
    scope: Scope,
    owner: Owner,
    values: Vec<f64>,
}

fn read_catalog(name: &str) -> Option<serde_json::Value> {
    let path = crate::runtime_paths::resolve("data/upstream/data-stfc-space").join(name);
    let data = std::fs::read(path).ok()?;
    serde_json::from_slice(&data).ok()
}

fn source(row: &serde_json::Value, owner: Owner, scope: Scope) -> Option<Source> {
    if row["value_is_percentage"] != true {
        return None;
    }
    let values = row["values"]
        .as_array()?
        .iter()
        .map(|v| {
            if v["chance"].as_f64()? != 1.0 {
                return None;
            }
            v["value"].as_f64().filter(|v| *v >= 0.0)
        })
        .collect::<Option<Vec<_>>>()?;
    Some(Source {
        id: row["id"].as_i64()?,
        scope,
        owner,
        values,
    })
}

// Bind by native IDs and reviewed descriptions in translations-research,
// translations-starbase_modules and translations-consumables. Never infer a
// gate from the word "cargo" in a new or unreviewed translation.
static CATALOG: LazyLock<Vec<Source>> = LazyLock::new(|| {
    use Scope::*;
    let mut sources = Vec::new();
    let research = [
        (3654687439, 2983287032, All),
        (1487552127, 2230527470, All),
        (1256094297, 3138881017, All),
        (2388941129, 4293782263, All),
        (4029339440, 3524266545, Fkr),
        (3195740038, 2807732609, Faction("federation")),
        (3235590069, 3618790628, Faction("klingon")),
        (4191915346, 237719942, Faction("romulan")),
        (2255463792, 2547392059, Survey),
        (1350697193, 2260138889, Survey),
        (2640896842, 529901479, Survey),
        (1017193113, 992588076, Survey),
        (3103958, 401878601, Survey),
        (3049232409, 681607760, Survey),
        (348402215, 1097209689, Survey),
        (2499946580, 2300558342, SurveyFaction("federation")),
        (4202108310, 1496343460, SurveyFaction("klingon")),
        (3089071336, 4159689868, SurveyFaction("romulan")),
        (601213978, 3792760854, GradeSix),
        (2291273715, 2097086229, SurveySixPlus),
        (299535074, 3134641117, Hull("vi_dar")),
        (3545910661, 1423146483, Hull("stella")),
        (2755471626, 2478172638, Hull("mantis")),
        (2460557572, 3132483289, Hull("uss_voyager")),
        (1371959770, 2867014732, Hull("uss_relativity")),
        (2630678359, 3495247386, Hull("uss_dauntless")),
        (82054213, 1556227093, Hull("uss_kelcie_mae")),
    ];
    for (rid, bid, scope) in research {
        let row = read_catalog(&format!("research/{rid}.json")).and_then(|project| {
            let buff = project["buffs"]
                .as_array()?
                .iter()
                .find(|b| b["id"].as_i64() == Some(bid))?;
            let mut row = source(buff, Owner::Research(rid), scope)?;
            row.values.truncate(project["levels"].as_array()?.len());
            Some(row)
        });
        if let Some(row) = row {
            sources.push(row);
        } else {
            tracing::warn!(rid, "Missing or unsupported cargo research");
        }
    }
    let treasury = read_catalog("summary-building.json").and_then(|data| {
        let building = data.as_array()?.iter().find(|b| b["id"] == 13)?;
        let buff = building["buffs"]
            .as_array()?
            .iter()
            .find(|b| b["id"] == 1_384_123_882_i64)?;
        let mut row = source(buff, Owner::Building(13), All)?;
        row.values
            .truncate(building["max_level"].as_u64()? as usize);
        Some(row)
    });
    if let Some(row) = treasury {
        sources.push(row);
    } else {
        tracing::warn!("Missing or unsupported Treasury cargo bonus");
    }
    // Permanent, slot-free global buffs only. Timed exocomps can depend on
    // launch time, which an imported ship snapshot does not establish.
    if let Some(serde_json::Value::Array(items)) = read_catalog("summary-consumable.json") {
        for item in items {
            if item["requires_slot"] != false || item["duration_seconds"] != 0 {
                continue;
            }
            let scope = match item["loca_id"].as_u64().unwrap_or_default() {
                3737..=3739 | 45004 | 45005 | 59007 | 59019 | 59028 | 69509..=69511 | 72012 => All,
                72022 => Hull("monaveen"),
                85002 => Hull("meridian"),
                87003 => Hull("mantis"),
                91004 => Hull("enterprise_nx_01"),
                95002 => Hull("stella"),
                _ => continue,
            };
            if let Some(row) = source(&item["buff"], Owner::Buff, scope) {
                sources.push(row);
            } else {
                tracing::warn!(item = ?item["id"], "Missing or unsupported permanent cargo bonus");
            }
        }
    } else {
        tracing::warn!("Missing cargo buff catalog");
    }
    sources.sort_by_key(|s| s.id);
    sources.dedup_by_key(|s| s.id);
    sources
});

pub(crate) fn catalog_digest() -> u64 {
    crate::data::optimize_observations::stable_text_hash(
        &serde_json::to_string(&*CATALOG).unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::data_registry::DataRegistry;

    #[test]
    fn installed_bay_and_attained_tiers_are_independent() {
        use crate::data::ship::ship_cargo_capacity_from_raw;
        let raw = read_catalog("ships/1328894295.json").unwrap();
        assert_eq!(
            ship_cargo_capacity_from_raw(&raw, 7, None),
            Some(1_414_000.0)
        );
        assert_eq!(
            ship_cargo_capacity_from_raw(&raw, 8, None),
            Some(1_693_000.0)
        );
        // T8 bay installed while still T7. Only seven tiers of flat cargo apply.
        assert_eq!(
            ship_cargo_capacity_from_raw(&raw, 7, Some(&[3_956_710_225])),
            Some(1_684_000.0)
        );
        assert_eq!(ship_cargo_capacity_from_raw(&raw, 0, None), None);
    }

    #[test]
    fn cargo_uses_owned_ranks_active_distinct_buffs_and_matching_hulls() {
        let registry = DataRegistry::load().unwrap();
        let buildings = [BuildingEntry { bid: 13, level: 50 }];
        let research = [
            ResearchEntry {
                rid: 3654687439,
                level: 10,
            }, // Haul Capacity
            ResearchEntry {
                rid: 1487552127,
                level: 3,
            }, // Hidden Cache
            ResearchEntry {
                rid: 3195740038,
                level: 5,
            }, // Federation
            ResearchEntry {
                rid: 4029339440,
                level: 8,
            }, // FKR
        ];
        let active = |bid| GlobalBuffEntry {
            bid,
            level: 1,
            expiry_time: None,
        };
        let buffs = [
            active(1_384_123_882), // Treasury and Haul Capacity already owned
            active(2_983_287_032),
            active(2_065_836_475),
            active(2_065_836_475), // +5%, once
            active(1_273_736_421), // same description, distinct +5%
            active(2_880_708_414), // Meridian only
            GlobalBuffEntry {
                expiry_time: Some(42),
                ..active(2_860_384_561)
            },
        ];
        let hold = |id| {
            let ship = registry.resolve_ship(id).unwrap();
            CargoHold::resolve(Some(1000.0), Some(&ship), &buildings, &research, &buffs, 42)
                .unwrap()
        };
        assert_eq!(hold("uss_reliant").capacity(0.0), 2180.0);
        assert_eq!(hold("uss_reliant").capacity(0.7), 2880.0);
        assert_eq!(hold("uss_enterprise_d").capacity(0.0), 2930.0);
        assert_eq!(hold("meridian").capacity(0.0), 2230.0);

        let ship = registry.resolve_ship("uss_reliant").unwrap();
        let fallback = CargoHold::resolve(Some(1000.0), Some(&ship), &[], &[], &buffs, 41).unwrap();
        // Treasury L1, Haul Capacity L1, both +5% buffs and the unexpired +2%.
        assert_eq!(fallback.capacity(0.0), 1180.0);
        assert!(CargoHold::resolve(None, Some(&ship), &[], &[], &buffs, 41).is_none());
    }
}
