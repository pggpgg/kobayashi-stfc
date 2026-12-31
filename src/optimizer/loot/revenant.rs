//! Post-fight reward bonuses for the SS Revenant in Q-Continuum space and
//! profile-wide Armada loot research.
//!
//! Verified against live L64 Borg Type 03.2 Solo Armada battle logs
//! (`3760158467`, base drop 60,000–70,000 of resource `201289239`):
//! - `El-Aurian Revenge Strategies` (`rid 3861543327`, `bid 2638454962`):
//!   15-level curve (`+600%..+10,000%`, L11 = `+5,000%`) gated on `ss_revenant`
//!   and Borg Type 03 Solo Armadas (`loca_id 73050..=73052`, resource `201289239`).
//! - `Prime El-Aurian Revenge Strategies` (`rid 268439356`, `bid 1329672204`):
//!   same 15-level curve and gates, stacking additively with the non-prime project.
//! - `Armada Pillager` (`rid 2567132534`, `bid 1058042623`, native `flag: 62`):
//!   `+30%` to all base loot dropped by defeated Armadas and Invading Entities / Solo Squadrons
//!   (same `flag: 62` armada loot pool as `ArmadaLoot` officers).
//! - `Phantom's Tithe` (ship ability `2539194335` on `ss_revenant`):
//!   level-indexed curve (`+500%..+14,000%`, L50 = `+6,000%`) gated on `ss_revenant`
//!   and Q-Continuum hostiles dropping `Chaos Module` (`resource_id 3253304179`).
use std::sync::LazyLock;

use crate::data::hostile::{HostileRecord, Q_CONTINUUM_FACTION_ID};
use crate::data::import::{GlobalBuffEntry, ResearchEntry};
use crate::data::ship::ShipRecord;

const SS_REVENANT: &str = "ss_revenant";
const BORG_TYPE_03_CREDITS: u64 = 201_289_239;
const CHAOS_MODULE: u64 = 3_253_304_179;

const EL_AURIAN_REVENGE_RID: i64 = 3_861_543_327;
const EL_AURIAN_REVENGE_BID: i64 = 2_638_454_962;

const PRIME_EL_AURIAN_REVENGE_RID: i64 = 268_439_356;
const PRIME_EL_AURIAN_REVENGE_BID: i64 = 1_329_672_204;

const ARMADA_PILLAGER_RID: i64 = 2_567_132_534;
const ARMADA_PILLAGER_BID: i64 = 1_058_042_623;

const PHANTOMS_TITHE_ABILITY: i64 = 2_539_194_335;

fn research_curve(raw: &str, bid: i64) -> Vec<f64> {
    let parse = || {
        let source: serde_json::Value = serde_json::from_str(raw).ok()?;
        let ranks = source["levels"].as_array()?.len();
        let row = source["buffs"]
            .as_array()?
            .iter()
            .find(|r| r["id"] == bid && r["value_is_percentage"] == true)?;
        row["values"]
            .as_array()?
            .get(..ranks)?
            .iter()
            .map(|v| {
                let value = v["value"].as_f64()?;
                (v["chance"].as_f64()? == 1.0 && value.is_finite() && value >= 0.0).then_some(value)
            })
            .collect::<Option<Vec<_>>>()
    };
    parse().unwrap_or_else(|| {
        tracing::warn!(
            bid,
            "Skipping unsupported Revenant/Armada loot research curve"
        );
        Vec::new()
    })
}

fn ship_ability_curve(raw: &str, ability_id: i64) -> Vec<f64> {
    let parse = || {
        let source: serde_json::Value = serde_json::from_str(raw).ok()?;
        let max_level = source["max_level"].as_u64()? as usize;
        let row = source["ability"]
            .as_array()?
            .iter()
            .find(|r| r["id"] == ability_id && r["value_is_percentage"] == true)?;
        row["values"]
            .as_array()?
            .get(..max_level)?
            .iter()
            .map(|v| {
                let value = v["value"].as_f64()?;
                (v["chance"].as_f64()? == 1.0 && value.is_finite() && value >= 0.0).then_some(value)
            })
            .collect::<Option<Vec<_>>>()
    };
    parse().unwrap_or_else(|| {
        tracing::warn!(
            ability_id,
            "Skipping unsupported SS Revenant ship loot ability curve"
        );
        Vec::new()
    })
}

static EL_AURIAN_REVENGE: LazyLock<Vec<f64>> = LazyLock::new(|| {
    research_curve(
        include_str!("../../../data/upstream/data-stfc-space/research/3861543327.json"),
        EL_AURIAN_REVENGE_BID,
    )
});

static PRIME_EL_AURIAN_REVENGE: LazyLock<Vec<f64>> = LazyLock::new(|| {
    research_curve(
        include_str!("../../../data/upstream/data-stfc-space/research/268439356.json"),
        PRIME_EL_AURIAN_REVENGE_BID,
    )
});

static ARMADA_PILLAGER: LazyLock<Vec<f64>> = LazyLock::new(|| {
    research_curve(
        include_str!("../../../data/upstream/data-stfc-space/research/2567132534.json"),
        ARMADA_PILLAGER_BID,
    )
});

static PHANTOMS_TITHE: LazyLock<Vec<f64>> = LazyLock::new(|| {
    ship_ability_curve(
        include_str!("../../../data/upstream/data-stfc-space/ships/4203458856.json"),
        PHANTOMS_TITHE_ABILITY,
    )
});

/// The research project and synced global buff represent one upgrade.
fn owned_research_value(
    rid: i64,
    bid: i64,
    values: &[f64],
    research: &[ResearchEntry],
    buffs: &[GlobalBuffEntry],
    now: i64,
) -> f64 {
    let level = research
        .iter()
        .filter(|r| r.rid == rid && r.level > 0)
        .map(|r| r.level)
        .max()
        .or_else(|| {
            buffs
                .iter()
                .filter(|b| {
                    b.bid == bid && b.level > 0 && b.expiry_time.is_none_or(|expiry| expiry > now)
                })
                .map(|b| b.level)
                .max()
        });
    level
        .filter(|&l| l >= 1 && (l as usize) <= values.len())
        .and_then(|l| values.get(l as usize - 1))
        .copied()
        .unwrap_or_default()
}

fn is_q_continuum(hostile: &HostileRecord) -> bool {
    hostile
        .faction
        .as_ref()
        .is_some_and(|f| f.id == Q_CONTINUUM_FACTION_ID)
}

fn is_borg_type_03_solo_armada(hostile: &HostileRecord) -> bool {
    is_q_continuum(hostile)
        && matches!(hostile.loca_id, Some(73_050..=73_052))
        && hostile
            .resources
            .iter()
            .any(|r| r.resource_id == BORG_TYPE_03_CREDITS)
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RevenantLootBonuses {
    el_aurian_revenge: f64,
    prime_el_aurian_revenge: f64,
    phantoms_tithe: f64,
}

impl RevenantLootBonuses {
    pub(crate) fn resolve(
        hostile: Option<&HostileRecord>,
        ship: Option<&ShipRecord>,
        ship_level: Option<u32>,
        research: &[ResearchEntry],
        buffs: &[GlobalBuffEntry],
        now: i64,
    ) -> Self {
        let Some(hostile) = hostile else {
            return Self::default();
        };
        if ship.is_none_or(|s| s.id != SS_REVENANT) || !is_q_continuum(hostile) {
            return Self::default();
        }
        let (el_aurian_revenge, prime_el_aurian_revenge) = if is_borg_type_03_solo_armada(hostile) {
            (
                owned_research_value(
                    EL_AURIAN_REVENGE_RID,
                    EL_AURIAN_REVENGE_BID,
                    &EL_AURIAN_REVENGE,
                    research,
                    buffs,
                    now,
                ),
                owned_research_value(
                    PRIME_EL_AURIAN_REVENGE_RID,
                    PRIME_EL_AURIAN_REVENGE_BID,
                    &PRIME_EL_AURIAN_REVENGE,
                    research,
                    buffs,
                    now,
                ),
            )
        } else {
            (0.0, 0.0)
        };
        let phantoms_tithe = if hostile
            .resources
            .iter()
            .any(|r| r.resource_id == CHAOS_MODULE)
        {
            crate::data::ship::ship_ability_value_for_level(
                &PHANTOMS_TITHE,
                ship_level.unwrap_or(1),
            )
        } else {
            0.0
        };
        Self {
            el_aurian_revenge,
            prime_el_aurian_revenge,
            phantoms_tithe,
        }
    }

    pub(super) fn bonuses(
        self,
        hostile: &HostileRecord,
        primary_id: u64,
        other_base: f64,
        sources: &mut Vec<String>,
    ) -> (f64, f64) {
        let mut primary_bonus = 0.0;
        let mut other_bonus = 0.0;

        let borg_credit_bonus = self.el_aurian_revenge + self.prime_el_aurian_revenge;
        if borg_credit_bonus > 0.0 {
            let other_credits: f64 = hostile
                .resources
                .iter()
                .filter(|r| r.resource_id != primary_id && r.resource_id == BORG_TYPE_03_CREDITS)
                .map(|r| (r.min.max(0) as f64 + r.max.max(0) as f64) * 0.5)
                .sum();
            let weighted_other = if other_base > 0.0 {
                borg_credit_bonus * (other_credits / other_base)
            } else {
                0.0
            };
            if primary_id == BORG_TYPE_03_CREDITS {
                primary_bonus += borg_credit_bonus;
            }
            other_bonus += weighted_other;
            if primary_id == BORG_TYPE_03_CREDITS || weighted_other > 0.0 {
                for (name, value) in [
                    ("El-Aurian Revenge Strategies", self.el_aurian_revenge),
                    (
                        "Prime El-Aurian Revenge Strategies",
                        self.prime_el_aurian_revenge,
                    ),
                ] {
                    if value > 0.0 {
                        sources.push(format!(
                            "{name} (+{:.0}% Borg Type 03 Solo Armada Credits)",
                            value * 100.0
                        ));
                    }
                }
            }
        }

        if self.phantoms_tithe > 0.0 {
            let other_chaos: f64 = hostile
                .resources
                .iter()
                .filter(|r| r.resource_id != primary_id && r.resource_id == CHAOS_MODULE)
                .map(|r| (r.min.max(0) as f64 + r.max.max(0) as f64) * 0.5)
                .sum();
            let weighted_other = if other_base > 0.0 {
                self.phantoms_tithe * (other_chaos / other_base)
            } else {
                0.0
            };
            if primary_id == CHAOS_MODULE {
                primary_bonus += self.phantoms_tithe;
            }
            other_bonus += weighted_other;
            if primary_id == CHAOS_MODULE || weighted_other > 0.0 {
                sources.push(format!(
                    "Phantom's Tithe (+{:.0}% Chaos Modules)",
                    self.phantoms_tithe * 100.0
                ));
            }
        }

        (primary_bonus, other_bonus)
    }
}

/// Resolves `Armada Pillager` (`rid 2567132534`, `bid 1058042623`, `+30%` to all
/// base loot from defeated Armadas and Invading Entities). Gated on the armada loot
/// pool (`ShipType::Armada` or `EnemyType::InvadingEntities`) at evaluation time.
pub(crate) fn resolve_armada_pillager_bonus(
    research: &[ResearchEntry],
    buffs: &[GlobalBuffEntry],
    now: i64,
) -> f64 {
    owned_research_value(
        ARMADA_PILLAGER_RID,
        ARMADA_PILLAGER_BID,
        &ARMADA_PILLAGER,
        research,
        buffs,
        now,
    )
}

/// Digest of embedded upstream curves absent from normalized combat catalogs.
pub(crate) fn catalog_digest() -> u64 {
    let curves = [
        &*EL_AURIAN_REVENGE,
        &*PRIME_EL_AURIAN_REVENGE,
        &*ARMADA_PILLAGER,
        &*PHANTOMS_TITHE,
    ];
    crate::data::optimize_observations::stable_text_hash(
        &serde_json::to_string(&curves).expect("finite Revenant/Armada loot curves"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::data_registry::DataRegistry;

    #[test]
    fn revenant_and_armada_pillager_curves_match_upstream_tables() {
        assert_eq!(EL_AURIAN_REVENGE.len(), 15);
        assert_eq!(EL_AURIAN_REVENGE[0], 6.0);
        assert_eq!(EL_AURIAN_REVENGE[10], 50.0);
        assert_eq!(EL_AURIAN_REVENGE[14], 100.0);

        assert_eq!(PRIME_EL_AURIAN_REVENGE.len(), 15);
        assert_eq!(PRIME_EL_AURIAN_REVENGE[0], 6.0);
        assert_eq!(PRIME_EL_AURIAN_REVENGE[10], 50.0);
        assert_eq!(PRIME_EL_AURIAN_REVENGE[14], 100.0);

        assert_eq!(ARMADA_PILLAGER.len(), 1);
        assert_eq!(ARMADA_PILLAGER[0], 0.3);

        assert_eq!(PHANTOMS_TITHE.len(), 75);
        assert_eq!(PHANTOMS_TITHE[0], 5.0);
        assert_eq!(PHANTOMS_TITHE[49], 60.0);
        assert_eq!(PHANTOMS_TITHE[74], 140.0);
    }

    #[test]
    fn revenant_loot_gates_and_dedup_hold_across_q_continuum_targets() {
        let registry = DataRegistry::load().unwrap();
        let borg_032 = registry.resolve_hostile("3760158467").unwrap();
        let borg_polygon = registry.resolve_hostile("1620827618").unwrap();
        let coryn = registry.resolve_hostile("1295067482").unwrap();
        let unrelated = registry.resolve_hostile("3919830203").unwrap();
        let revenant = registry.resolve_ship("ss_revenant").unwrap();
        let other_ship = registry.resolve_ship("uss_saladin").unwrap();

        let research = [
            ResearchEntry {
                rid: EL_AURIAN_REVENGE_RID,
                level: 11,
            },
            ResearchEntry {
                rid: PRIME_EL_AURIAN_REVENGE_RID,
                level: 5,
            },
            ResearchEntry {
                rid: ARMADA_PILLAGER_RID,
                level: 1,
            },
        ];
        let buffs = [
            GlobalBuffEntry {
                bid: EL_AURIAN_REVENGE_BID,
                level: 11,
                expiry_time: None,
            },
            GlobalBuffEntry {
                bid: PRIME_EL_AURIAN_REVENGE_BID,
                level: 5,
                expiry_time: Some(10),
            },
            GlobalBuffEntry {
                bid: ARMADA_PILLAGER_BID,
                level: 1,
                expiry_time: Some(10),
            },
        ];

        // L64 Borg Type 03.2 on SS Revenant: El-Aurian (50) + Prime (12), no Phantom's Tithe.
        let on_032 = RevenantLootBonuses::resolve(
            Some(&borg_032),
            Some(&revenant),
            Some(50),
            &research,
            &buffs,
            0,
        );
        assert_eq!(
            (
                on_032.el_aurian_revenge,
                on_032.prime_el_aurian_revenge,
                on_032.phantoms_tithe
            ),
            (50.0, 12.0, 0.0)
        );

        // Non-Revenant ship gets none of the Revenant-gated bonuses.
        let wrong_ship = RevenantLootBonuses::resolve(
            Some(&borg_032),
            Some(&other_ship),
            Some(50),
            &research,
            &buffs,
            0,
        );
        assert_eq!(
            (
                wrong_ship.el_aurian_revenge,
                wrong_ship.prime_el_aurian_revenge,
                wrong_ship.phantoms_tithe
            ),
            (0.0, 0.0, 0.0)
        );

        // Borg Polygon Group Armada drops 76712270, not 201289239 or Chaos Modules.
        let on_polygon = RevenantLootBonuses::resolve(
            Some(&borg_polygon),
            Some(&revenant),
            Some(50),
            &research,
            &buffs,
            0,
        );
        assert_eq!(
            (
                on_polygon.el_aurian_revenge,
                on_polygon.prime_el_aurian_revenge,
                on_polygon.phantoms_tithe
            ),
            (0.0, 0.0, 0.0)
        );

        // Assimilated Coryn-class drops Chaos Modules: gets Phantom's Tithe (L50 = +60.0), not El-Aurian.
        let on_coryn = RevenantLootBonuses::resolve(
            Some(&coryn),
            Some(&revenant),
            Some(50),
            &research,
            &buffs,
            0,
        );
        assert_eq!(
            (
                on_coryn.el_aurian_revenge,
                on_coryn.prime_el_aurian_revenge,
                on_coryn.phantoms_tithe
            ),
            (0.0, 0.0, 60.0)
        );

        // Unrelated hostile gets nothing.
        let on_unrelated = RevenantLootBonuses::resolve(
            Some(&unrelated),
            Some(&revenant),
            Some(50),
            &research,
            &buffs,
            0,
        );
        assert_eq!(
            (
                on_unrelated.el_aurian_revenge,
                on_unrelated.prime_el_aurian_revenge,
                on_unrelated.phantoms_tithe
            ),
            (0.0, 0.0, 0.0)
        );

        // Buff fallback works when research is absent/0 and rejects expired buffs and padded ranks.
        let buff_only = RevenantLootBonuses::resolve(
            Some(&borg_032),
            Some(&revenant),
            Some(50),
            &[ResearchEntry {
                rid: EL_AURIAN_REVENGE_RID,
                level: 0,
            }],
            &buffs,
            10, // Prime buff expired at t=10
        );
        assert_eq!(
            (
                buff_only.el_aurian_revenge,
                buff_only.prime_el_aurian_revenge
            ),
            (50.0, 0.0)
        );

        let padded_rank = RevenantLootBonuses::resolve(
            Some(&borg_032),
            Some(&revenant),
            Some(50),
            &[ResearchEntry {
                rid: EL_AURIAN_REVENGE_RID,
                level: 16,
            }],
            &[],
            0,
        );
        assert_eq!(padded_rank.el_aurian_revenge, 0.0);

        // Armada Pillager deduplicates project + buff and honors expiry.
        assert_eq!(resolve_armada_pillager_bonus(&research, &buffs, 0), 0.3);
        assert_eq!(resolve_armada_pillager_bonus(&[], &buffs, 0), 0.3);
        assert_eq!(resolve_armada_pillager_bonus(&[], &buffs, 10), 0.0);
    }
}
