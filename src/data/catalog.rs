//! Compact, profile-independent ID search shared by the CLI and HTTP API.
use std::collections::HashMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::hostile::HostileIndex;
use super::hostile_loca::{resolve_hostile_display_name, HostileCatalogMeta};
use super::officer::Officer;
use super::ship::ExtendedShipIndex;

pub const DEFAULT_LIMIT: u32 = 20;
pub const MAX_LIMIT: u32 = 100;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogQuery {
    #[serde(default)]
    pub q: String,
    pub level: Option<u32>,
    pub system: Option<String>,
    pub resource: Option<String>,
    #[serde(default)]
    pub offset: usize,
    pub limit: Option<u32>,
}

#[derive(Serialize, JsonSchema)]
pub struct CatalogPage<'a> {
    pub total: usize,
    pub offset: usize,
    pub items: Vec<&'a CatalogItem>,
}

#[derive(Default, Serialize, JsonSchema)]
pub struct CatalogItem {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ship_class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_names: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warp: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_loot: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_resource_name: Option<String>,
}

struct SearchRow {
    item: CatalogItem,
    name: String,
    id: String,
    systems: Vec<String>,
    resource: Option<String>,
}

/// Resolve names and sort once at startup. Each request borrows only the matching rows.
pub struct Catalog {
    rows: Vec<SearchRow>,
    hostiles: bool,
}

impl Catalog {
    pub fn officers(officers: &[Officer]) -> Self {
        Self::new(
            officers.iter().map(|o| CatalogItem {
                id: o.id.clone(),
                name: o.name.clone(),
                ..Default::default()
            }),
            false,
        )
    }

    pub fn ships(index: &ExtendedShipIndex) -> Self {
        Self::new(
            index.ships.iter().map(|s| CatalogItem {
                id: s.id.clone(),
                name: s.ship_name.clone(),
                ship_class: Some(s.ship_class.clone()),
                ..Default::default()
            }),
            false,
        )
    }

    pub fn hostiles(
        index: &HostileIndex,
        names: &HashMap<u64, String>,
        locations: &HashMap<String, HostileCatalogMeta>,
    ) -> Self {
        Self::new(
            index.hostiles.iter().map(|h| {
                let meta = locations.get(&h.id);
                CatalogItem {
                    id: h.id.clone(),
                    name: resolve_hostile_display_name(names, h.loca_id, &h.hostile_name),
                    level: Some(h.level),
                    ship_class: Some(h.ship_class.clone()),
                    system_names: meta.map(|m| m.system_names.clone()),
                    warp: meta.map(|m| m.warp).filter(|&w| w > 0),
                    has_loot: meta.map(|m| m.has_loot),
                    primary_resource_name: meta.and_then(|m| m.primary_resource_name.clone()),
                }
            }),
            true,
        )
    }

    fn new(items: impl Iterator<Item = CatalogItem>, hostiles: bool) -> Self {
        let mut rows: Vec<_> = items
            .map(|item| SearchRow {
                name: item.name.to_lowercase(),
                id: item.id.to_lowercase(),
                systems: item
                    .system_names
                    .iter()
                    .flatten()
                    .map(|s| s.to_lowercase())
                    .collect(),
                resource: item
                    .primary_resource_name
                    .as_ref()
                    .map(|s| s.to_lowercase()),
                item,
            })
            .collect();
        rows.sort_by(|a, b| (&a.name, a.item.level, &a.id).cmp(&(&b.name, b.item.level, &b.id)));
        Self { rows, hostiles }
    }

    pub fn search(&self, query: &CatalogQuery) -> Result<CatalogPage<'_>, &'static str> {
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT);
        if !(1..=MAX_LIMIT).contains(&limit) {
            return Err("limit must be between 1 and 100");
        }
        if !self.hostiles
            && (query.level.is_some() || query.system.is_some() || query.resource.is_some())
        {
            return Err("level, system and resource apply only to hostiles");
        }
        let normalize = |s: &str| s.trim().to_lowercase();
        let q = normalize(&query.q);
        let system = query.system.as_deref().map(normalize);
        let resource = query.resource.as_deref().map(normalize);
        // Preserve the CLI order within each rank, including same-name, same-level hostiles.
        let mut groups: [Vec<&CatalogItem>; 4] = Default::default();
        for row in &self.rows {
            if query
                .level
                .is_some_and(|level| Some(level) != row.item.level)
                || system
                    .as_ref()
                    .is_some_and(|s| !row.systems.iter().any(|n| n.contains(s)))
                || resource
                    .as_ref()
                    .is_some_and(|r| !row.resource.as_ref().is_some_and(|n| n.contains(r)))
            {
                continue;
            }
            let rank = if row.id == q {
                0
            } else if row.name == q {
                1
            } else if row.name.starts_with(&q) {
                2
            } else if row.name.contains(&q) || row.id.contains(&q) {
                3
            } else {
                continue;
            };
            groups[rank].push(&row.item);
        }
        Ok(CatalogPage {
            total: groups.iter().map(Vec::len).sum(),
            offset: query.offset,
            items: groups
                .into_iter()
                .flatten()
                .skip(query.offset)
                .take(limit as usize)
                .collect(),
        })
    }
}
