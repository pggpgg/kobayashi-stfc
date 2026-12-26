//! Post-fight rewards only. Reliant Payoff (ship buff 79001) and Mark of Khan
//! (research 78201) add fractions of the same base drop. Their upstream curves
//! are indexed by ship level and owned research level respectively.
use std::sync::LazyLock;

use crate::combat::hostile_tags::HOSTILE_TAG_MASK_AUGMENT_EXILE;
use crate::data::hostile::HostileRecord;
use crate::data::import::{GlobalBuffEntry, ResearchEntry};
use crate::data::ship::ShipRecord;

const MARK_OF_KHAN: i64 = 2_637_597_410;
const MARK_BUFF: i64 = 2_162_180_179;

// Resource_WOK_Augment_Loot_R1..R4 in summary-ressource.json.
fn is_splicer(id: u64) -> bool {
    matches!(
        id,
        2_029_404_498 | 117_501_590 | 972_662_233 | 2_175_506_874
    )
}

fn curve(raw: &str, key: &str, id: i64) -> Vec<f64> {
    let parse = || {
        let source: serde_json::Value = serde_json::from_str(raw).ok()?;
        let row = source[key]
            .as_array()?
            .iter()
            .find(|r| r["id"] == id && r["value_is_percentage"] == true)?;
        row["values"]
            .as_array()?
            .iter()
            .map(|v| (v["chance"].as_f64()? == 1.0).then(|| v["value"].as_f64())?)
            .collect::<Option<Vec<_>>>()
    };
    parse().unwrap_or_else(|| {
        tracing::warn!(id, "Skipping unsupported Hijacked Splicer reward curve");
        Vec::new()
    })
}

static PAYOFF: LazyLock<Vec<f64>> = LazyLock::new(|| {
    curve(
        include_str!("../../../data/upstream/data-stfc-space/ships/1328894295.json"),
        "ability",
        1_972_093_910,
    )
});
static MARK: LazyLock<Vec<f64>> = LazyLock::new(|| {
    curve(
        include_str!("../../../data/upstream/data-stfc-space/research/2637597410.json"),
        "buffs",
        MARK_BUFF,
    )
});

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct SplicerBonuses {
    payoff: f64,
    mark: f64,
}

impl SplicerBonuses {
    pub(crate) fn resolve(
        hostile: Option<&HostileRecord>,
        ship: Option<&ShipRecord>,
        ship_level: Option<u32>,
        research: &[ResearchEntry],
        buffs: &[GlobalBuffEntry],
        now: i64,
    ) -> Self {
        if !hostile.is_some_and(|h| {
            h.hostile_tag_mask() & HOSTILE_TAG_MASK_AUGMENT_EXILE != 0
                && h.resources.iter().any(|r| is_splicer(r.resource_id))
        }) {
            return Self::default();
        }
        let payoff = if ship.is_some_and(|s| s.id == "uss_reliant") {
            crate::data::ship::ship_ability_value_for_level(&PAYOFF, ship_level.unwrap_or(1))
        } else {
            0.0
        };
        // The project and global buff represent one source, even when both sync.
        let level = research
            .iter()
            .filter(|r| r.rid == MARK_OF_KHAN && r.level > 0)
            .map(|r| r.level)
            .max()
            .or_else(|| {
                buffs
                    .iter()
                    .filter(|b| {
                        b.bid == MARK_BUFF
                            && b.level > 0
                            && b.expiry_time.is_none_or(|expiry| expiry > now)
                    })
                    .map(|b| b.level)
                    .max()
            });
        let mark = level
            .filter(|l| (1..=5).contains(l))
            .and_then(|l| MARK.get(l as usize - 1))
            .copied()
            .unwrap_or_default();
        Self { payoff, mark }
    }

    /// The cargo model aggregates secondary resources. Weight only the part
    /// made up of Splicers so unrelated drops do not consume extra capacity.
    pub(super) fn bonuses(
        self,
        hostile: &HostileRecord,
        primary_id: u64,
        other_base: f64,
        sources: &mut Vec<String>,
    ) -> (f64, f64) {
        let bonus = self.payoff + self.mark;
        if bonus == 0.0 {
            return (0.0, 0.0);
        }
        let other_splicers: f64 = hostile
            .resources
            .iter()
            .filter(|r| r.resource_id != primary_id && is_splicer(r.resource_id))
            .map(|r| (r.min.max(0) as f64 + r.max.max(0) as f64) * 0.5)
            .sum();
        let other = if other_base > 0.0 {
            bonus * (other_splicers / other_base)
        } else {
            0.0
        };
        if is_splicer(primary_id) || other > 0.0 {
            for (name, value) in [("Reliant Payoff", self.payoff), ("Mark of Khan", self.mark)] {
                if value > 0.0 {
                    sources.push(format!("{name} (+{:.0}% Hijacked Splicers)", value * 100.0));
                }
            }
        }
        (if is_splicer(primary_id) { bonus } else { 0.0 }, other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::data_registry::DataRegistry;

    #[test]
    fn splicer_loot_gates_and_levels_are_independent() {
        let registry = DataRegistry::load().unwrap();
        let mut exile = registry.resolve_hostile("3059053872").unwrap();
        let reliant = registry.resolve_ship("uss_reliant").unwrap();
        let other = registry.resolve_ship("uss_saladin").unwrap();
        let research = [ResearchEntry {
            rid: MARK_OF_KHAN,
            level: 2,
        }];
        let buff = GlobalBuffEntry {
            bid: MARK_BUFF,
            level: 2,
            expiry_time: Some(5),
        };
        let resolve =
            |h: &HostileRecord, s: &ShipRecord, level, projects: &[ResearchEntry], now| {
                SplicerBonuses::resolve(
                    Some(h),
                    Some(s),
                    Some(level),
                    projects,
                    std::slice::from_ref(&buff),
                    now,
                )
            };
        let first = resolve(&exile, &reliant, 1, &research, 0);
        assert_eq!((first.payoff, first.mark), (1.0, 0.3));
        let later = resolve(&exile, &reliant, 40, &[], 5);
        assert_eq!((later.payoff, later.mark), (6.0, 0.0));
        let research_only = resolve(&exile, &other, 40, &[], 0);
        assert_eq!((research_only.payoff, research_only.mark), (0.0, 0.3));
        let zero_research = [ResearchEntry {
            rid: MARK_OF_KHAN,
            level: 0,
        }];
        let fallback_buff = resolve(&exile, &other, 40, &zero_research, 0);
        assert_eq!((fallback_buff.payoff, fallback_buff.mark), (0.0, 0.3));
        let unrelated = registry.resolve_hostile("3919830203").unwrap();
        let unrelated_bonuses = resolve(&unrelated, &reliant, 40, &research, 0);
        assert_eq!(
            (unrelated_bonuses.payoff, unrelated_bonuses.mark),
            (0.0, 0.0)
        );
        let mut mixed = exile.clone();
        mixed
            .resources
            .push(crate::data::hostile::HostileResourceDrop {
                resource_id: 103_783_761,
                min: 3075,
                max: 3075,
            });
        // 2,860 Uncommon + 215 Rare + an equal quantity of unrelated cargo.
        assert_eq!(
            later.bonuses(&mixed, 2_029_404_498, 6150.0, &mut Vec::new()),
            (6.0, 3.0)
        );
        mixed.resources.retain(|r| !is_splicer(r.resource_id));
        let no_drops = resolve(&mixed, &reliant, 40, &research, 0);
        assert_eq!((no_drops.payoff, no_drops.mark), (0.0, 0.0));
        exile.faction = None;
        exile.hostile_tags.clear();
        let untagged = resolve(&exile, &reliant, 40, &research, 0);
        assert_eq!((untagged.payoff, untagged.mark), (0.0, 0.0));
    }
}
