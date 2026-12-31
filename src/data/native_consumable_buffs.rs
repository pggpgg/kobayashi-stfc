//! Verified setup buffs from native static ConsumableBuffs group 116 only.
//!
//! This group also contains permanent account bonuses. Research, building and
//! forbidden-tech IDs are excluded during extraction, so importing global buff
//! state cannot apply those existing profile sources a second time.
//! GlobalBuffEntry.level is an external one-based level. Historical battle
//! ActiveBuff.Ranks use zero-based indices and are a different input contract.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use serde::Deserialize;

use crate::combat::types::MAX_COMBAT_ROUNDS;
use crate::combat::{
    Ability, AbilityClass, AbilityCondition, AbilityEffect, CombatGameContext, CrewSeat,
    CrewSeatContext, EnemyType, OpponentFactionTag, ShipType, TimingWindow, WeaponTypeScope,
    NO_EXPLICIT_CONTRIBUTION_BATCH,
};
use crate::data::import::GlobalBuffEntry;

const EMBEDDED_CATALOG: &str = include_str!("../../data/native_consumable_buff_catalog.json");

#[derive(Debug, Deserialize)]
pub struct NativeConsumableBuffCatalog {
    schema_version: u32,
    source_group: u32,
    buffs: BTreeMap<i64, NativeBuffSpec>,
}

#[derive(Debug, Clone, Deserialize)]
struct NativeBuffSpec {
    #[serde(default)]
    sha256: String,
    modifier_code: i64,
    operation_code: i32,
    target_code: i32,
    trigger_code: i32,
    #[serde(default)]
    faction_id: i64,
    #[serde(default)]
    num_rounds: i32,
    condition_codes: Vec<i64>,
    attribute_fields: Vec<u32>,
    unknown_fields: Vec<u32>,
    ranked_value_type: i32,
    ranked_values: Vec<f64>,
    ranked_value_count: usize,
    ranked_chances: Vec<f64>,
    ranked_chance_count: usize,
}

impl NativeConsumableBuffCatalog {
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(json)
    }

    pub(crate) fn contains_buff(&self, bid: i64) -> bool {
        self.buffs.contains_key(&bid)
    }

    pub(crate) fn unsupported_officer_stat_ids(
        &self,
        imported: &[GlobalBuffEntry],
        now_unix_seconds: i64,
    ) -> Vec<i64> {
        active_highest_levels(imported, now_unix_seconds)
            .into_iter()
            .filter_map(|(bid, _)| {
                let spec = self.buffs.get(&bid)?;
                (matches!(spec.modifier_code, 56..=59)
                    && supported_officer_stat_sources(spec, self.source_group == 66).is_none())
                .then_some(bid)
            })
            .collect()
    }

    /// Apex Barrier rows were added for scope auditing, not for the native
    /// setup-family replacement. Their presence must not suppress fallback
    /// contributions for unrelated stats.
    pub(crate) fn contains_setup_family_buff(&self, bid: i64) -> bool {
        self.buffs
            .get(&bid)
            .is_some_and(|spec| spec.modifier_code != 67001)
    }

    /// Source rank value for an Apex research buff, before unknown gates.
    pub(crate) fn raw_apex_rank_value(&self, bid: i64, level: i64) -> Option<f64> {
        let spec = self.buffs.get(&bid)?;
        if spec.modifier_code != 67001
            || level <= 0
            || usize::try_from(level).ok()? > spec.ranked_value_count
            || spec.ranked_values.is_empty()
        {
            return None;
        }
        let rank = usize::try_from(level - 1).ok()?;
        let value = spec.ranked_values[rank.min(spec.ranked_values.len() - 1)];
        value.is_finite().then_some(value)
    }
}

fn embedded_catalog() -> &'static NativeConsumableBuffCatalog {
    static CATALOG: OnceLock<NativeConsumableBuffCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        NativeConsumableBuffCatalog::from_json(EMBEDDED_CATALOG)
            .expect("reviewed embedded native consumable catalog must parse")
    })
}

/// Active officer-stat sources whose native predicates or targets cannot be evaluated.
/// Ownership alone never enables these effects.
pub fn quarantined_officer_stat_warning(
    imported: &[GlobalBuffEntry],
    now_unix_seconds: i64,
) -> Option<String> {
    let mut ids: Vec<i64> = [
        embedded_catalog(),
        crate::data::native_building_buffs::embedded_catalog(),
        crate::data::native_research_buffs::embedded_catalog(),
    ]
    .into_iter()
    .flat_map(|catalog| catalog.unsupported_officer_stat_ids(imported, now_unix_seconds))
    .collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return None;
    }
    let examples = ids
        .iter()
        .take(4)
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "{} active officer-stat buff(s) are omitted because their native conditions, timing or targets are unsupported (IDs: {examples}).",
        ids.len()
    ))
}

pub fn quarantined_officer_stat_warning_for_profile(profile_id: Option<&str>) -> Option<String> {
    use crate::data::profile_index::{profile_path, resolve_profile_id_for_api, BUFFS_IMPORTED};
    let id = resolve_profile_id_for_api(profile_id);
    let buffs = crate::data::import::load_imported_buffs(
        &profile_path(&id, BUFFS_IMPORTED).to_string_lossy(),
    )?;
    quarantined_officer_stat_warning(&buffs, chrono::Utc::now().timestamp())
}

/// Bounded diagnostics for inventoried account combat effects that remain
/// quarantined. This deliberately excludes economy buffs and does not infer
/// missing account membership or an effect's scope from an owned buff ID.
pub fn quarantined_account_combat_warning(
    imported: &[GlobalBuffEntry],
    now_unix_seconds: i64,
) -> Option<String> {
    let catalog = embedded_catalog();
    let ids: Vec<_> = active_highest_levels(imported, now_unix_seconds)
        .into_iter()
        .filter_map(|(bid, level)| {
            let spec = catalog.buffs.get(&bid)?;
            let unsupported_apex = spec.modifier_code == 67001
                && !is_exact_stella_archive_apex(spec, bid, level)
                && exact_monaveen_archive_apex_value(spec, bid, level).is_none();
            let unsupported_flat =
                bid == 4_041_662_025 && spec.modifier_code == 2 && spec.operation_code == 1;
            let unsupported_syndicate = matches!(
                bid,
                831_877_216 | 2_118_637_918 | 1_369_297_542 | 313_675_470 | 1_464_566_611
            );
            (unsupported_apex || unsupported_flat || unsupported_syndicate).then_some(bid)
        })
        .collect();
    if ids.is_empty() {
        return None;
    }
    let examples = ids
        .iter()
        .take(4)
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "{} active account combat buff(s) are omitted because their native conditions, timing or flat-damage insertion order are unsupported (IDs: {examples}).",
        ids.len()
    ))
}

pub fn quarantined_account_combat_warning_for_profile(profile_id: Option<&str>) -> Option<String> {
    use crate::data::profile_index::{profile_path, resolve_profile_id_for_api, BUFFS_IMPORTED};
    let id = resolve_profile_id_for_api(profile_id);
    let buffs = crate::data::import::load_imported_buffs(
        &profile_path(&id, BUFFS_IMPORTED).to_string_lossy(),
    )?;
    quarantined_account_combat_warning(&buffs, chrono::Utc::now().timestamp())
}

/// Combine independent native officer-stat and account-combat diagnostics while
/// reading one frozen imported-buff snapshot for this request.
pub fn quarantined_combat_warning_for_profile(profile_id: Option<&str>) -> Option<String> {
    use crate::data::profile_index::{profile_path, resolve_profile_id_for_api, BUFFS_IMPORTED};
    let id = resolve_profile_id_for_api(profile_id);
    let buffs = crate::data::import::load_imported_buffs(
        &profile_path(&id, BUFFS_IMPORTED).to_string_lossy(),
    )?;
    let now = chrono::Utc::now().timestamp();
    let messages: Vec<_> = [
        quarantined_officer_stat_warning(&buffs, now),
        quarantined_account_combat_warning(&buffs, now),
    ]
    .into_iter()
    .flatten()
    .collect();
    (!messages.is_empty()).then(|| messages.join(" "))
}

/// Return additive profile-pool contributions at the imported current levels.
/// `attacker_ship_class` uses native class slugs, including `sentinel`; an absent
/// or unrecognized class cannot satisfy a class-gated definition. Expiry uses
/// Unix seconds, matching the mod's protobuf Timestamp.seconds export.
pub fn bonuses_for_imported_buffs(
    imported: &[GlobalBuffEntry],
    attacker_ship_class: Option<&str>,
    now_unix_seconds: i64,
) -> HashMap<String, f64> {
    bonuses_from_catalog(
        embedded_catalog(),
        imported,
        attacker_ship_class,
        now_unix_seconds,
    )
}

/// Compile native combat-start all-defense rows as conditional virtual ship
/// seats. These are separate from the precombat launch percentage pools.
pub fn combat_start_defense_seats_for_imported_buffs(
    imported: &[GlobalBuffEntry],
    attacker_ship_class: Option<&str>,
    now_unix_seconds: i64,
) -> Vec<CrewSeatContext> {
    combat_start_defense_seats_from_catalog_for_group(
        embedded_catalog(),
        116,
        imported,
        attacker_ship_class,
        now_unix_seconds,
    )
}

/// Reviewed group-116 offensive rows: self, CombatStart, NPC and non-Armada.
/// Keep these out of launch pools and never infer other predicates from names.
pub fn combat_start_offense_seats_for_imported_buffs(
    imported: &[GlobalBuffEntry],
    now_unix_seconds: i64,
) -> Vec<CrewSeatContext> {
    combat_start_offense_seats_from_catalog(embedded_catalog(), imported, now_unix_seconds)
}

/// Native CombatStart all-piercing percentages for an already resolved opponent.
/// The caller must pass false for unknown opponents, players and Armada targets.
///
/// These exact predicates depend only on the fixed opponent category. There is
/// no duration or officer-controlled condition, so scenario construction can add
/// them to its in-memory accuracy/AP/SP pools before computing raw weapon stats.
/// This does not modify the saved profile or multiply completed launch stats.
pub fn combat_start_piercing_bonuses_for_imported_buffs(
    imported: &[GlobalBuffEntry],
    opponent_is_non_armada_npc: bool,
    now_unix_seconds: i64,
) -> HashMap<String, f64> {
    combat_start_piercing_bonuses_from_catalog(
        embedded_catalog(),
        imported,
        opponent_is_non_armada_npc,
        now_unix_seconds,
    )
}

fn combat_start_piercing_bonuses_from_catalog(
    catalog: &NativeConsumableBuffCatalog,
    imported: &[GlobalBuffEntry],
    opponent_is_non_armada_npc: bool,
    now_unix_seconds: i64,
) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    if catalog.schema_version != 1 || catalog.source_group != 116 || !opponent_is_non_armada_npc {
        return out;
    }
    for (bid, level) in active_highest_levels(imported, now_unix_seconds) {
        let Some(spec) = catalog.buffs.get(&bid) else {
            continue;
        };
        if spec.modifier_code != 74
            || spec.operation_code != 3
            || spec.condition_codes != [27, 131]
            || spec.num_rounds != 0
            || combat_start_condition(spec, 116, bid, None).is_none()
        {
            continue;
        }
        let rank = usize::try_from(level - 1).unwrap_or(usize::MAX);
        if rank >= spec.ranked_value_count || rank >= spec.ranked_chance_count {
            continue;
        }
        let value = spec.ranked_values[rank.min(spec.ranked_values.len() - 1)];
        if value != 0.0 {
            for stat in ["accuracy", "armor_piercing", "shield_piercing"] {
                *out.entry(stat.to_string()).or_default() += value;
            }
        }
    }
    out
}

/// Exact source-bound account Apex effects. `owner_ship_id` is the resolved
/// canonical player hull ID, independent of which side is called the attacker
/// by the combat loop. The caller supplies ship-vs-ship PvP context explicitly.
///
/// Only the first Stella archive Apex milestone is bound here. Raw condition 17
/// has no general client predicate binding; its Eclipse scope is established by
/// this exact BuffSpec, native localization 95003 and the observed archive UI.
/// Other Apex predicates, including PvP/ship-station exclusions, stay unsupported.
pub fn combat_start_apex_seats_for_imported_buffs(
    imported: &[GlobalBuffEntry],
    owner_ship_id: Option<&str>,
    opponent_is_player: bool,
    now_unix_seconds: i64,
) -> Vec<CrewSeatContext> {
    combat_start_apex_seats_from_catalog(
        embedded_catalog(),
        imported,
        owner_ship_id,
        opponent_is_player,
        now_unix_seconds,
    )
}

/// Active `21d +250 Infusion Damage` consumable (`bid = 3387754377`, `loca_id = 96900`).
pub const INFUSION_CONSUMABLE_21D_250_BID: i64 = 3_387_754_377;

/// Compile active `21d +250 Infusion Damage` consumable seats from `buffs.imported.json`.
///
/// Applies +250 flat `InfusionCapacitors` at combat begin against Federation, Klingon, or Romulan
/// NPC hostiles while flying an FKR ship or `uss_vengeance` (`summary-consumable.json` / `loca 96900`).
pub fn combat_start_infusion_seats_for_imported_buffs(
    imported: &[GlobalBuffEntry],
    now_unix_seconds: i64,
) -> Vec<CrewSeatContext> {
    if !active_highest_levels(imported, now_unix_seconds)
        .contains_key(&INFUSION_CONSUMABLE_21D_250_BID)
    {
        return Vec::new();
    }
    let condition = AbilityCondition::And(vec![
        AbilityCondition::Or(vec![
            AbilityCondition::AttackerOwnerFactionIs(OpponentFactionTag::Federation),
            AbilityCondition::AttackerOwnerFactionIs(OpponentFactionTag::Klingon),
            AbilityCondition::AttackerOwnerFactionIs(OpponentFactionTag::Romulan),
            AbilityCondition::AttackerShipIdIs("uss_vengeance".to_string()),
        ]),
        AbilityCondition::DefenderIsNpcHostile,
        AbilityCondition::CombatBattleTypeAny(vec![2, 5, 6]),
        AbilityCondition::Or(vec![
            AbilityCondition::DefenderFactionIs(OpponentFactionTag::Federation),
            AbilityCondition::DefenderFactionIs(OpponentFactionTag::Klingon),
            AbilityCondition::DefenderFactionIs(OpponentFactionTag::Romulan),
        ]),
    ]);
    vec![CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            name: "21d +250 Infusion Damage".to_string(),
            class: AbilityClass::ShipAbility,
            timing: TimingWindow::CombatBegin,
            boostable: false,
            effect: AbilityEffect::InfusionCapacitors(250.0),
            condition: Some(condition),
            weapon_scope: WeaponTypeScope::All,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    }]
}

fn combat_start_apex_seats_from_catalog(
    catalog: &NativeConsumableBuffCatalog,
    imported: &[GlobalBuffEntry],
    owner_ship_id: Option<&str>,
    opponent_is_player: bool,
    now_unix_seconds: i64,
) -> Vec<CrewSeatContext> {
    if catalog.schema_version != 1 || catalog.source_group != 116 {
        return Vec::new();
    }
    let non_armada_hostile = || {
        AbilityCondition::And(vec![
            AbilityCondition::DefenderIsNpcHostile,
            AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
                ShipType::Armada,
            ))),
        ])
    };
    active_highest_levels(imported, now_unix_seconds)
        .into_iter()
        .filter_map(|(bid, level)| {
            let spec = catalog.buffs.get(&bid)?;
            if owner_ship_id == Some("stella")
                && !opponent_is_player
                && is_exact_stella_archive_apex(spec, bid, level)
            {
                return Some(CrewSeatContext {
                    seat: CrewSeat::Ship,
                    ability: Ability {
                        name: format!("native_116_{bid}"),
                        class: AbilityClass::ShipAbility,
                        timing: TimingWindow::CombatBegin,
                        boostable: false,
                        effect: AbilityEffect::ApexBarrierBonus(spec.ranked_values[0]),
                        condition: Some(AbilityCondition::And(vec![
                            AbilityCondition::DefenderHullFactionIdIs(1_750_120_904),
                            AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                        ])),
                        weapon_scope: Default::default(),
                    },
                    boosted: false,
                    officer_id: None,
                    contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
                });
            }
            // Monaveen archive milestones already enter via conditional_apex_bonuses_for_imported_buffs;
            // never emit duplicate seats for them.
            if MONAVEEN_ARCHIVE_APEX_SOURCES
                .iter()
                .any(|(monaveen_bid, _, _)| *monaveen_bid == bid)
            {
                return None;
            }
            let rank = usize::try_from(level - 1).ok()?;
            if spec.modifier_code != 67001
                || spec.operation_code != 1
                || spec.target_code != 1
                || spec.trigger_code != 25
                || spec.num_rounds != 0
                || spec.ranked_value_type != 0
                || spec.ranked_values.is_empty()
                || spec.ranked_values.len() > spec.ranked_value_count
                || rank >= spec.ranked_value_count
                || spec.ranked_values.iter().any(|v| !v.is_finite())
                || spec.ranked_chances.is_empty()
                || spec.ranked_chances.len() > spec.ranked_chance_count
                || rank >= spec.ranked_chance_count
                || spec.ranked_chances.iter().any(|v| *v != 1.0)
                || !spec.attribute_fields.is_empty()
                || !spec.unknown_fields.is_empty()
            {
                return None;
            }
            let value = spec.ranked_values[rank.min(spec.ranked_values.len() - 1)];
            if !value.is_finite() || value == 0.0 {
                return None;
            }
            let condition = if bid == 313_675_470
                && spec.sha256 == "31e529c5bd5a087a08912a6bcae9d8ebd18232a2b61921e20cee2034a11a708d"
                && spec.condition_codes == [74005, 137, 246]
            {
                AbilityCondition::And(vec![
                    non_armada_hostile(),
                    AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                    AbilityCondition::AttackerOfficerTalNotOnBridge,
                ])
            } else {
                let mut conds = spec.condition_codes.clone();
                conds.sort_unstable();
                if conds.windows(2).any(|w| w[0] == w[1]) {
                    return None;
                }
                match conds.as_slice() {
                    [28, 137] => AbilityCondition::And(vec![
                        AbilityCondition::DefenderIsPlayerShip,
                        AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                    ]),
                    [28, 137, 246] => AbilityCondition::And(vec![
                        AbilityCondition::DefenderIsPlayerShip,
                        AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                        AbilityCondition::AttackerOfficerTalNotOnBridge,
                    ]),
                    [27, 131] => non_armada_hostile(),
                    [27, 131, 246] => AbilityCondition::And(vec![
                        non_armada_hostile(),
                        AbilityCondition::AttackerOfficerTalNotOnBridge,
                    ]),
                    _ => return None,
                }
            };
            Some(CrewSeatContext {
                seat: CrewSeat::Ship,
                ability: Ability {
                    name: format!("native_116_{bid}"),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: AbilityEffect::ApexBarrierBonus(value),
                    condition: Some(condition),
                    weapon_scope: Default::default(),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            })
        })
        .collect()
}

fn is_exact_stella_archive_apex(spec: &NativeBuffSpec, bid: i64, level: i64) -> bool {
    bid == 3_061_559_261
        && spec.sha256 == "b6e7cca49475cd554ce866576e725b9ab9f54ee15fa5ef1832f37f5b5cc09262"
        && spec.modifier_code == 67001
        && spec.operation_code == 1
        && spec.target_code == 1
        && spec.trigger_code == 25
        && spec.condition_codes == [129, 150, 17]
        && spec.attribute_fields == [8]
        && spec.faction_id == 1_750_120_904
        && spec.num_rounds == 0
        && spec.unknown_fields.is_empty()
        && spec.ranked_value_type == 0
        && spec.ranked_values == [100.0]
        && spec.ranked_value_count == 99
        && spec.ranked_chances == [1.0]
        && spec.ranked_chance_count == 99
        && level > 0
        && usize::try_from(level).is_ok_and(|rank| rank <= spec.ranked_value_count)
}

// Monaveen's twelve archive milestones, bound by native272/273 group116
// BuffSpec SHA256, group114 ConsumableSpec localization72023 and the observed
// mastered archive UI's twelve values [50,50,75,75,100,100,100,150,150,200,200,250].
// The native description declares all-ships PvP. Raw246 independently binds
// CondSelfOfficerTalNotOnBridge; raw28/137 retain their exact source context
// rather than receiving a general predicate interpretation. These are twelve
// owned sources, not a second inferred1500-point Archive level pool.
const MONAVEEN_ARCHIVE_APEX_SOURCES: [(i64, &str, f64); 12] = [
    (
        487851441,
        "5d1c6c9f5b688bfe3de638cdc8973a80270b672d2f31a5f2eba2429ca08c747d",
        150.0,
    ),
    (
        610243845,
        "c8e101130540c857151d4dc57adbec13a4ef18b8fec2ddb16211822c27dc8f5e",
        200.0,
    ),
    (
        1240186710,
        "c2e69aaef0dc6bdb191ae65c1fe4b4447543b7cd7a043f7d569541f3d8171575",
        200.0,
    ),
    (
        1721910014,
        "2676aa79ac5b7ec34a311f50fa0e1763805825d768fd3ed5eb0a2a573c146038",
        100.0,
    ),
    (
        1763915157,
        "9e34286efe49722ec9f2e4c79845bb0df407a970cde5dbdcdaae042612265b0d",
        100.0,
    ),
    (
        2199227326,
        "18b9a52108e043055db5c83d7510d505b6e2f1b206f55e5369adaaaeed2ba88d",
        50.0,
    ),
    (
        2280947091,
        "33072990613edc6dd533ab1fd3f101a669da41a6cd98048d41184740c6a5d60b",
        50.0,
    ),
    (
        2328144758,
        "2a65d71bc80beb2f4f4534cba7a75d6737b4c84678ace37e37593024ba048684",
        150.0,
    ),
    (
        2956393975,
        "20bf1e8d511f6743fa13be87bef6570d6dbbe90fa038cc2e3dee9ab28ef7e614",
        250.0,
    ),
    (
        3378417511,
        "d5d978d54a6185228be830767c510f9569e3881f0be930a86a4c6cb3724401a1",
        75.0,
    ),
    (
        3558267162,
        "99d657af3c783d9d8c5068f12f91b66317e0917789e3434b64d666495e0b3a4c",
        100.0,
    ),
    (
        3663693120,
        "a4cc4994975f92fe758bfb661ef8c2b7e0833dfdf038541540f812eae82145bc",
        75.0,
    ),
];

/// Exact Monaveen archive Apex points, kept under the existing conditional key.
/// Callers must evaluate ship-vs-ship PvP and the owning crew's Tal bridge gate;
/// this map must not become an unconditional launch bonus or a percentage.
pub fn conditional_apex_bonuses_for_imported_buffs(
    imported: &[GlobalBuffEntry],
    now_unix_seconds: i64,
) -> HashMap<String, f64> {
    conditional_apex_bonuses_from_catalog(embedded_catalog(), imported, now_unix_seconds)
}

fn conditional_apex_bonuses_from_catalog(
    catalog: &NativeConsumableBuffCatalog,
    imported: &[GlobalBuffEntry],
    now_unix_seconds: i64,
) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    if catalog.schema_version != 1 || catalog.source_group != 116 {
        return out;
    }
    for (bid, level) in active_highest_levels(imported, now_unix_seconds) {
        let Some(spec) = catalog.buffs.get(&bid) else {
            continue;
        };
        if let Some(points) = exact_monaveen_archive_apex_value(spec, bid, level) {
            *out.entry("apex_barrier_vs_player_tal_not_on_bridge".to_string())
                .or_default() += points;
        }
    }
    out
}

fn exact_monaveen_archive_apex_value(spec: &NativeBuffSpec, bid: i64, level: i64) -> Option<f64> {
    let &(_, expected_hash, points) = MONAVEEN_ARCHIVE_APEX_SOURCES.iter().find(|r| r.0 == bid)?;
    let exact = spec.sha256 == expected_hash
        && spec.modifier_code == 67001
        && spec.operation_code == 1
        && spec.target_code == 1
        && spec.trigger_code == 25
        && spec.condition_codes == [28, 137, 246]
        && spec.attribute_fields.is_empty()
        && spec.unknown_fields.is_empty()
        && spec.num_rounds == 0
        && spec.ranked_value_type == 0
        && spec.ranked_values == [points]
        && spec.ranked_value_count == 99
        && spec.ranked_chances == [1.0]
        && spec.ranked_chance_count == 99
        && (1..=99).contains(&level);
    exact.then_some(points)
}

fn combat_start_offense_seats_from_catalog(
    catalog: &NativeConsumableBuffCatalog,
    imported: &[GlobalBuffEntry],
    now_unix_seconds: i64,
) -> Vec<CrewSeatContext> {
    if catalog.schema_version != 1 || catalog.source_group != 116 {
        return Vec::new();
    }
    active_highest_levels(imported, now_unix_seconds)
        .into_iter()
        .filter_map(|(bid, level)| {
            let spec = catalog.buffs.get(&bid)?;
            if spec.num_rounds != 0 {
                return None;
            }
            // Reuse the reviewed target, trigger, rank and predicate checks;
            // only explicitly verified offensive operations and predicates enter.
            let (effect, condition): (fn(f64) -> AbilityEffect, Option<AbilityCondition>) =
                if spec.condition_codes == [27, 131] {
                    let eff: fn(f64) -> AbilityEffect =
                        match (spec.modifier_code, spec.operation_code) {
                            (2, 3) => AbilityEffect::BaseWeaponDamageBonus,
                            (10, 1) => AbilityEffect::BaseCritDamageBonus,
                            _ => return None,
                        };
                    let cond = combat_start_condition(spec, 116, bid, None)?;
                    (eff, cond)
                } else if spec.condition_codes == [129]
                    && ((spec.modifier_code == 707 && spec.operation_code == 1)
                        || (spec.modifier_code == 2 && spec.operation_code == 3))
                {
                    // Verified Armada Isolytic Damage (mod=707, op=1) and Armada Weapon Damage
                    // (mod=2, op=3) CombatStart buffs (`trig=25, conds=[129]`).
                    let exact = spec.target_code == 1
                        && spec.trigger_code == 25
                        && spec.ranked_value_type == 0
                        && !spec.ranked_values.is_empty()
                        && spec.ranked_values.len() <= spec.ranked_value_count
                        && spec.ranked_values.iter().all(|v| v.is_finite())
                        && !spec.ranked_chances.is_empty()
                        && spec.ranked_chances.len() <= spec.ranked_chance_count
                        && spec.ranked_chances.iter().all(|v| *v == 1.0)
                        && spec.attribute_fields.is_empty()
                        && spec.unknown_fields.is_empty();
                    if !exact {
                        return None;
                    }
                    let eff: fn(f64) -> AbilityEffect = if spec.modifier_code == 707 {
                        AbilityEffect::IsolyticDamageBonus
                    } else {
                        AbilityEffect::BaseWeaponDamageBonus
                    };
                    (
                        eff,
                        Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
                    )
                } else {
                    return None;
                };
            let rank = usize::try_from(level - 1).unwrap_or(usize::MAX);
            let value = spec.ranked_values[rank.min(spec.ranked_values.len() - 1)];
            (value != 0.0).then(|| CrewSeatContext {
                seat: CrewSeat::Ship,
                ability: Ability {
                    name: format!("native_116_{bid}"),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: effect(value),
                    condition,
                    weapon_scope: Default::default(),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            })
        })
        .collect()
}

pub(crate) fn combat_start_defense_seats_from_catalog_for_group(
    catalog: &NativeConsumableBuffCatalog,
    expected_group: u32,
    imported: &[GlobalBuffEntry],
    attacker_ship_class: Option<&str>,
    now_unix_seconds: i64,
) -> Vec<CrewSeatContext> {
    if catalog.schema_version != 1 || catalog.source_group != expected_group {
        return Vec::new();
    }
    active_highest_levels(imported, now_unix_seconds)
        .into_iter()
        .filter_map(|(bid, level)| {
            let spec = catalog.buffs.get(&bid)?;
            if spec.modifier_code != 73 || spec.operation_code != 3 {
                return None;
            }
            let condition = combat_start_condition(spec, expected_group, bid, attacker_ship_class)?;
            let rank = usize::try_from(level - 1).unwrap_or(usize::MAX);
            let value = spec.ranked_values[rank.min(spec.ranked_values.len() - 1)];
            (value != 0.0).then(|| CrewSeatContext {
                seat: CrewSeat::Ship,
                ability: Ability {
                    name: format!("native_{expected_group}_{bid}"),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: AbilityEffect::BaseMitigationStatsBonus(value),
                    condition,
                    weapon_scope: Default::default(),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            })
        })
        .collect()
}

/// Verified CombatStart/RoundStart native research (group 66) and building (group 68)
/// offensive, piercing, isolytic, crit, and hostile crit-damage-reduction seats.
///
/// Only reviewed condition codes and SHA-256-bound native BuffSpec definitions are compiled.
/// Unverified attributes and unsupported predicates remain quarantined.
pub(crate) fn combat_start_research_and_building_seats_from_catalog_for_group(
    catalog: &NativeConsumableBuffCatalog,
    expected_group: u32,
    imported: &[GlobalBuffEntry],
    ship_grade: Option<u32>,
    ship_id: Option<&str>,
    now_unix_seconds: i64,
) -> Vec<CrewSeatContext> {
    combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates(
        catalog,
        expected_group,
        imported,
        ship_grade,
        ship_id,
        &crate::data::profile::SupportBuffResearchGateState::default(),
        now_unix_seconds,
    )
}

pub(crate) fn combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates(
    catalog: &NativeConsumableBuffCatalog,
    expected_group: u32,
    imported: &[GlobalBuffEntry],
    ship_grade: Option<u32>,
    ship_id: Option<&str>,
    support_gates: &crate::data::profile::SupportBuffResearchGateState,
    now_unix_seconds: i64,
) -> Vec<CrewSeatContext> {
    if catalog.schema_version != 1
        || catalog.source_group != expected_group
        || !matches!(expected_group, 66 | 68)
    {
        return Vec::new();
    }

    let make_seat = |bid: i64,
                     timing: TimingWindow,
                     effect: AbilityEffect,
                     condition: Option<AbilityCondition>,
                     weapon_scope: WeaponTypeScope| CrewSeatContext {
        seat: CrewSeat::Ship,
        ability: Ability {
            name: format!("native_{expected_group}_{bid}"),
            class: AbilityClass::ShipAbility,
            timing,
            boostable: false,
            effect,
            condition,
            weapon_scope,
        },
        boosted: false,
        officer_id: None,
        contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
    };

    let non_armada_hostile = || {
        AbilityCondition::And(vec![
            AbilityCondition::DefenderIsNpcHostile,
            AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
                ShipType::Armada,
            ))),
        ])
    };
    let defender_has_any_state = || {
        AbilityCondition::Or(vec![
            AbilityCondition::DefenderBurning,
            AbilityCondition::DefenderHullBreach,
            AbilityCondition::DefenderAssimilated,
        ])
    };
    let space_non_armada = || {
        AbilityCondition::And(vec![
            AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
                ShipType::Armada,
            ))),
            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
        ])
    };
    let fkr_owner = || {
        AbilityCondition::Or(vec![
            AbilityCondition::AttackerOwnerFactionIs(OpponentFactionTag::Federation),
            AbilityCondition::AttackerOwnerFactionIs(OpponentFactionTag::Klingon),
            AbilityCondition::AttackerOwnerFactionIs(OpponentFactionTag::Romulan),
        ])
    };

    active_highest_levels(imported, now_unix_seconds)
        .into_iter()
        .filter_map(|(bid, level)| {
            let spec = catalog.buffs.get(&bid)?;
            let rank = usize::try_from(level - 1).ok()?;
            if spec.ranked_value_type != 0
                || spec.ranked_values.is_empty()
                || spec.ranked_values.len() > spec.ranked_value_count
                || rank >= spec.ranked_value_count
                || spec.ranked_values.iter().any(|v| !v.is_finite())
                || spec.ranked_chances.is_empty()
                || spec.ranked_chances.len() > spec.ranked_chance_count
                || rank >= spec.ranked_chance_count
                || spec.ranked_chances.iter().any(|v| *v != 1.0)
                || !spec.unknown_fields.is_empty()
            {
                return None;
            }
            let value = spec.ranked_values[rank.min(spec.ranked_values.len() - 1)];
            if !value.is_finite() || value == 0.0 {
                return None;
            }

            // 1. Exact SHA-256-bound research (group 66) and building (group 68) rows whose
            //    native conditions use faction attributes, timed round caps, state triggers,
            //    non-Armada condition 57, or opponent crit debuffs.
            if expected_group == 66 {
                if let Some((timing, effect, cond)) = exact_bound_research_combat_seat(
                    bid,
                    spec,
                    value,
                    ship_grade,
                    ship_id,
                    support_gates,
                    &non_armada_hostile,
                    &defender_has_any_state,
                    &space_non_armada,
                ) {
                    return Some(make_seat(bid, timing, effect, cond, WeaponTypeScope::All));
                }
            } else if expected_group == 68 {
                // Court of Q (bid 1768821190): +Crit Damage vs non-Armada hostiles (`conds=[57, 131]`).
                // Live-verified across Reliant Stonn/Morale R1-6 and Survey controls alongside
                // Hostile Stakeout (bid 1450484905, also `conds=[57, 131]`).
                if bid == 1_768_821_190
                    && spec.sha256
                        == "1d5530998472d07734043be95b874d3bce1459932ea0c74d6950fdcd50e22802"
                    && spec.modifier_code == 10
                    && spec.operation_code == 1
                    && spec.target_code == 1
                    && spec.trigger_code == 25
                    && spec.condition_codes == [57, 131]
                    && spec.attribute_fields.is_empty()
                    && spec.num_rounds == 0
                {
                    return Some(make_seat(
                        bid,
                        TimingWindow::CombatBegin,
                        AbilityEffect::BaseCritDamageBonus(value),
                        Some(non_armada_hostile()),
                        WeaponTypeScope::All,
                    ));
                }
                // Tactical Deck (1018_tactical_deck.json keeps buff_1137049964 opaque, so no
                // double-counting): +Weapon Damage vs Cardassian Armadas (`conds=[129, 17]`,
                // `faction_id=3536012672`). Group 68 Armada Control Center (3401661757) stays
                // excluded here because 23_armada_control_center already maps it.
                if bid == 1_137_049_964
                    && spec.sha256
                        == "e94f38de46575819506f9ea6cc7034138a0a968d5056469eda6c3867cd98ea95"
                    && spec.modifier_code == 2
                    && spec.operation_code == 3
                    && spec.target_code == 1
                    && spec.trigger_code == 25
                    && spec.condition_codes == [129, 17]
                    && spec.attribute_fields == [8]
                    && spec.faction_id == 3_536_012_672
                    && spec.num_rounds == 0
                {
                    return Some(make_seat(
                        bid,
                        TimingWindow::CombatBegin,
                        AbilityEffect::BaseWeaponDamageBonus(value),
                        Some(AbilityCondition::And(vec![
                            AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                            AbilityCondition::DefenderHullFactionIdIs(3_536_012_672),
                        ])),
                        WeaponTypeScope::All,
                    ));
                }
            }

            // 1b. Verified faction-gated CombatStart Armada Weapon Damage (group 66,
            //     mod=2, op=3, attrs=[8], verified opponent faction IDs).
            if expected_group == 66
                && spec.modifier_code == 2
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.num_rounds == 0
                && spec.attribute_fields == [8]
                && matches!(
                    spec.faction_id,
                    2_064_723_306 // Federation
                        | 4_153_667_145 // Klingon
                        | 669_838_839 // Romulan
                        | 3_536_012_672 // Cardassian
                        | 1_530_685_377 // Dominion
                        | 1_750_120_904 // Eclipse
                )
            {
                let mut fconds = spec.condition_codes.clone();
                fconds.sort_unstable();
                if !fconds.windows(2).any(|w| w[0] == w[1]) {
                    let condition = match fconds.as_slice() {
                        [17, 129] => Some(AbilityCondition::And(vec![
                            AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                            AbilityCondition::DefenderHullFactionIdIs(spec.faction_id),
                        ])),
                        [17, 129, 176] => Some(AbilityCondition::And(vec![
                            AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                            AbilityCondition::DefenderHullFactionIdIs(spec.faction_id),
                            AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
                        ])),
                        [c @ 0..=2, 17, 129] => Some(AbilityCondition::And(vec![
                            AbilityCondition::AttackerShipTypeIs(native_class_code_to_ship_type(
                                *c,
                            )),
                            AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                            AbilityCondition::DefenderHullFactionIdIs(spec.faction_id),
                        ])),
                        _ => None,
                    };
                    if let Some(cond) = condition {
                        return Some(make_seat(
                            bid,
                            TimingWindow::CombatBegin,
                            AbilityEffect::BaseWeaponDamageBonus(value),
                            Some(cond),
                            WeaponTypeScope::All,
                        ));
                    }
                }
            }

            // General reviewed CombatStart rows require empty attributes, permanent duration,
            // and self target.
            if spec.target_code != 1
                || spec.trigger_code != 25
                || spec.num_rounds != 0
                || !spec.attribute_fields.is_empty()
            {
                return None;
            }

            let mut conds = spec.condition_codes.clone();
            conds.sort_unstable();
            if conds.windows(2).any(|w| w[0] == w[1]) {
                return None;
            }

            // 2. Verified CombatStart Weapon Damage (mod=2, op=3) for group 66 & 68.
            if spec.modifier_code == 2 && spec.operation_code == 3 {
                let (condition, weapon_scope) = match conds.as_slice() {
                    [27] => (
                        Some(AbilityCondition::DefenderIsNpcHostile),
                        WeaponTypeScope::All,
                    ),
                    [27, 131] => (Some(non_armada_hostile()), WeaponTypeScope::All),
                    [c @ 0..=3, 27] if expected_group == 66 => (
                        Some(AbilityCondition::And(vec![
                            AbilityCondition::AttackerShipTypeIs(native_class_code_to_ship_type(
                                *c,
                            )),
                            AbilityCondition::DefenderIsNpcHostile,
                        ])),
                        WeaponTypeScope::All,
                    ),
                    // Exact-bound Advantage / Fragile enemy-class research rows (same
                    // discipline as combat_start_condition for codes 4/5/6).
                    [0, 5] if expected_group == 66 && bid == 1_503_925_774 => (
                        Some(AbilityCondition::And(vec![
                            AbilityCondition::AttackerShipTypeIs(ShipType::Explorer),
                            AbilityCondition::DefenderShipTypeIs(ShipType::Interceptor),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    [1, 6] if expected_group == 66 && bid == 1_830_847_139 => (
                        Some(AbilityCondition::And(vec![
                            AbilityCondition::AttackerShipTypeIs(ShipType::Interceptor),
                            AbilityCondition::DefenderShipTypeIs(ShipType::Battleship),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    [2, 4] if expected_group == 66 && bid == 4_232_981_336 => (
                        Some(AbilityCondition::And(vec![
                            AbilityCondition::AttackerShipTypeIs(ShipType::Battleship),
                            AbilityCondition::DefenderShipTypeIs(ShipType::Explorer),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    [4, 27] if expected_group == 66 && bid == 3_561_086_526 => (
                        Some(AbilityCondition::And(vec![
                            AbilityCondition::DefenderIsNpcHostile,
                            AbilityCondition::DefenderShipTypeIs(ShipType::Explorer),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    [5, 27] if expected_group == 66 && bid == 2_304_511_164 => (
                        Some(AbilityCondition::And(vec![
                            AbilityCondition::DefenderIsNpcHostile,
                            AbilityCondition::DefenderShipTypeIs(ShipType::Interceptor),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    [6, 27] if expected_group == 66 && bid == 2_484_236_851 => (
                        Some(AbilityCondition::And(vec![
                            AbilityCondition::DefenderIsNpcHostile,
                            AbilityCondition::DefenderShipTypeIs(ShipType::Battleship),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    [39] if expected_group == 66 => (None, WeaponTypeScope::EnergyOnly),
                    [40] if expected_group == 66 => (None, WeaponTypeScope::KineticOnly),
                    [39, 123] if expected_group == 66 => (
                        Some(AbilityCondition::LiteralBool(
                            ship_grade.is_some_and(|g| g >= 4),
                        )),
                        WeaponTypeScope::EnergyOnly,
                    ),
                    [40, 123] if expected_group == 66 => (
                        Some(AbilityCondition::LiteralBool(
                            ship_grade.is_some_and(|g| g >= 4),
                        )),
                        WeaponTypeScope::KineticOnly,
                    ),
                    [39, 176] if expected_group == 66 => (
                        Some(AbilityCondition::LiteralBool(
                            ship_grade.is_some_and(|g| g >= 5),
                        )),
                        WeaponTypeScope::EnergyOnly,
                    ),
                    [40, 176] if expected_group == 66 => (
                        Some(AbilityCondition::LiteralBool(
                            ship_grade.is_some_and(|g| g >= 5),
                        )),
                        WeaponTypeScope::KineticOnly,
                    ),
                    [27, 131, 240] if expected_group == 66 => (
                        Some(AbilityCondition::And(vec![
                            fkr_owner(),
                            AbilityCondition::DefenderIsNpcHostile,
                            AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
                                ShipType::Armada,
                            ))),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    // G5+ FKR PvE Damage vs Hostiles and Armadas (bid 1271469369, rid 3499520673).
                    [27, 176, 240] if expected_group == 66 => (
                        Some(AbilityCondition::And(vec![
                            fkr_owner(),
                            AbilityCondition::DefenderIsNpcHostile,
                            AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    // Group 66 Armada Weapon Damage (`cond 129`). Group 68 Armada Control Center
                    // (`3401661757`) is intentionally excluded here to avoid duplicating
                    // `23_armada_control_center`'s `weapon_damage_vs_armada_hostile` mapping.
                    [129] if expected_group == 66 => (
                        Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
                        WeaponTypeScope::All,
                    ),
                    [129, 240] if expected_group == 66 => (
                        Some(AbilityCondition::And(vec![
                            fkr_owner(),
                            AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    [0, 129] if expected_group == 66 => (
                        Some(AbilityCondition::And(vec![
                            AbilityCondition::AttackerShipTypeIs(ShipType::Explorer),
                            AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    // Group 66 Weapon Damage vs Invading Entities / Squadrons (`cond 69001`, bid 936539449).
                    [69001] if expected_group == 66 => (
                        Some(AbilityCondition::EngagementIncludes(
                            EnemyType::InvadingEntities,
                        )),
                        WeaponTypeScope::All,
                    ),
                    // Group 66 Weapon Damage vs Armadas & Invading Entities / Squadrons (`cond 69003`:
                    // DTI Plaque bid 1732846278, Armada Annihilation bid 3274904128).
                    [69003] if expected_group == 66 => (
                        Some(AbilityCondition::Or(vec![
                            AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                            AbilityCondition::EngagementIncludes(EnemyType::InvadingEntities),
                        ])),
                        WeaponTypeScope::All,
                    ),
                    _ => return None,
                };
                return Some(make_seat(
                    bid,
                    TimingWindow::CombatBegin,
                    AbilityEffect::BaseWeaponDamageBonus(value),
                    condition,
                    weapon_scope,
                ));
            }

            // 3. Verified CombatStart Piercing & Defenses vs Hostiles / Armadas / Assaults / Takeover (group 66).
            if expected_group == 66 && spec.operation_code == 3 {
                // Armor Piercing (mod=7): Fascinating [27], Armada Armor Piercing [129] (2635530373).
                if spec.modifier_code == 7 {
                    let condition = match conds.as_slice() {
                        [27] => Some(AbilityCondition::DefenderIsNpcHostile),
                        [129] => Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
                        _ => None,
                    };
                    if let Some(cond) = condition {
                        return Some(make_seat(
                            bid,
                            TimingWindow::CombatBegin,
                            AbilityEffect::BaseArmorPiercingBonus(value),
                            Some(cond),
                            WeaponTypeScope::All,
                        ));
                    }
                }
                // Shield Piercing (mod=8): Armada Shield Piercing [129] (3035764814).
                if spec.modifier_code == 8 && conds == [129] {
                    return Some(make_seat(
                        bid,
                        TimingWindow::CombatBegin,
                        AbilityEffect::BaseShieldPiercingBonus(value),
                        Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
                        WeaponTypeScope::All,
                    ));
                }
                // Accuracy (mod=6): Armada Accuracy [129] (3680634033).
                if spec.modifier_code == 6 && conds == [129] {
                    return Some(make_seat(
                        bid,
                        TimingWindow::CombatBegin,
                        AbilityEffect::BaseAccuracyBonus(value),
                        Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
                        WeaponTypeScope::All,
                    ));
                }
                // All Piercing (mod=74): The Killing Game [129] (3058907679), Cardassian Armor
                // Schematics [231] (1284017479), Territory Piercing [171] (3282480754).
                if spec.modifier_code == 74 {
                    let condition = match conds.as_slice() {
                        [129] => Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
                        [231] => Some(AbilityCondition::EngagementIncludes(EnemyType::Assaults)),
                        [171] => Some(AbilityCondition::CombatGameContextIs(
                            CombatGameContext::Takeover,
                        )),
                        _ => None,
                    };
                    if let Some(cond) = condition {
                        return Some(make_seat(
                            bid,
                            TimingWindow::CombatBegin,
                            AbilityEffect::BasePiercingStatsBonus(value),
                            Some(cond),
                            WeaponTypeScope::All,
                        ));
                    }
                }
                // All Defenses vs Armadas & G5+ FKR PvE (mod=73): Armada Defenses / Obviate
                // Armadas / Adaptive Armada Defense [129], Explorer / Interceptor / Battleship
                // Counterpoint [0..=2, 129], and G5+ FKR PvE Mitigation [27, 176, 240] (4113185067).
                if spec.modifier_code == 73 {
                    let condition = match conds.as_slice() {
                        [129] => Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
                        [c @ 0..=2, 129] => Some(AbilityCondition::And(vec![
                            AbilityCondition::AttackerShipTypeIs(native_class_code_to_ship_type(
                                *c,
                            )),
                            AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                        ])),
                        [27, 176, 240] => Some(AbilityCondition::And(vec![
                            fkr_owner(),
                            AbilityCondition::DefenderIsNpcHostile,
                            AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
                        ])),
                        _ => None,
                    };
                    if let Some(cond) = condition {
                        return Some(make_seat(
                            bid,
                            TimingWindow::CombatBegin,
                            AbilityEffect::BaseMitigationStatsBonus(value),
                            Some(cond),
                            WeaponTypeScope::All,
                        ));
                    }
                }
            }

            // 4. Verified CombatStart Outbound Crit Damage (mod=10, op=1) for group 66 & 68.
            if spec.modifier_code == 10 && spec.operation_code == 1 {
                let condition = if expected_group == 66 {
                    match conds.as_slice() {
                        [27] => Some(AbilityCondition::DefenderIsNpcHostile),
                        [27, 131] => Some(non_armada_hostile()),
                        [27, 176, 240] => Some(AbilityCondition::And(vec![
                            fkr_owner(),
                            AbilityCondition::DefenderIsNpcHostile,
                            AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
                        ])),
                        [129] => Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
                        [129, 176] => Some(AbilityCondition::And(vec![
                            AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                            AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
                        ])),
                        [208] => Some(AbilityCondition::EngagementIncludes(EnemyType::SoloArmadas)),
                        [28] => Some(AbilityCondition::DefenderIsPlayerShip),
                        [1, 28] => Some(AbilityCondition::And(vec![
                            AbilityCondition::AttackerShipTypeIs(ShipType::Interceptor),
                            AbilityCondition::DefenderIsPlayerShip,
                        ])),
                        [28, 137, 240] => Some(AbilityCondition::And(vec![
                            fkr_owner(),
                            AbilityCondition::DefenderIsPlayerShip,
                            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                        ])),
                        [28, 137, 240, 251] => Some(AbilityCondition::And(vec![
                            fkr_owner(),
                            AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 6)),
                            AbilityCondition::DefenderIsPlayerShip,
                            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                        ])),
                        [231] => Some(AbilityCondition::EngagementIncludes(EnemyType::Assaults)),
                        [300] => Some(AbilityCondition::EngagementIncludes(EnemyType::Waves)),
                        _ => return None,
                    }
                } else {
                    match conds.as_slice() {
                        // Class-only [0]/[1]/[2] trig=25 building rows (3126787878, 339347094,
                        // 991568928) already enter native_building_buffs::bonuses_for_imported_buffs
                        // via supported_stats_with_syndicate; do not emit duplicate CombatStart seats.
                        [27, 131, 176, 240] => Some(AbilityCondition::And(vec![
                            fkr_owner(),
                            AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
                            non_armada_hostile(),
                        ])),
                        [28] => Some(AbilityCondition::DefenderIsPlayerShip),
                        [28, 240] => Some(AbilityCondition::And(vec![
                            fkr_owner(),
                            AbilityCondition::DefenderIsPlayerShip,
                        ])),
                        _ => return None,
                    }
                };
                return Some(make_seat(
                    bid,
                    TimingWindow::CombatBegin,
                    AbilityEffect::BaseCritDamageBonus(value),
                    condition,
                    WeaponTypeScope::All,
                ));
            }

            // 5. Verified CombatStart Isolytic Damage (group 66, mod=707, op=1):
            //    - Armada targets (`conds=[129]`: bids 499314272, 1559503198, 3882034536), live-
            //      verified against L42 Borg Type 03.0 and L58 Borg Type 03.2;
            //    - FKR ships vs NPC hostiles (`conds=[27, 240]`: Tachyon Hostile Eruption
            //      2621674186) and G5+ FKR ships vs NPC hostiles (`conds=[27, 176, 240]`:
            //      G5+ FKR PvE Isolytic Damage 3087616214), live-verified to 6 decimal places
            //      across 94 shots on T12 L60 U.S.S. Enterprise-D vs L53 Federation Polaron
            //      Solo Squadron (observed 4.790000 = 2.59 + 0.30 Baleful Tactics + 1.80 + 0.10).
            if expected_group == 66 && spec.modifier_code == 707 && spec.operation_code == 1 {
                let condition = match conds.as_slice() {
                    [129] => Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
                    [27, 240] => Some(AbilityCondition::And(vec![
                        fkr_owner(),
                        AbilityCondition::DefenderIsNpcHostile,
                    ])),
                    [27, 176, 240] => Some(AbilityCondition::And(vec![
                        fkr_owner(),
                        AbilityCondition::DefenderIsNpcHostile,
                        AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
                    ])),
                    _ => None,
                };
                if let Some(cond) = condition {
                    return Some(make_seat(
                        bid,
                        TimingWindow::CombatBegin,
                        AbilityEffect::IsolyticDamageBonus(value),
                        Some(cond),
                        WeaponTypeScope::All,
                    ));
                }
            }

            // 6. Verified CombatStart Outbound Crit Chance vs Armadas (group 66, mod=9, op=1):
            //    Armada Targeting (4269757229), Armada Stakeout (1692687083), and 5★ Armada
            //    Critical Chance (307315449, conds=[129, 176] Grade 5+). Live-verified on T10 L50
            //    S.S. Revenant vs L58 Borg Type 03.2 (observed 28.82% crit rate vs 22% without
            //    Armada Targeting and 27% / 29.5% R1–R2 with Armada Targeting).
            if expected_group == 66 && spec.modifier_code == 9 && spec.operation_code == 1 {
                let condition = match conds.as_slice() {
                    [129] => Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
                    [129, 176] => Some(AbilityCondition::And(vec![
                        AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                        AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
                    ])),
                    _ => return None,
                };
                return Some(make_seat(
                    bid,
                    TimingWindow::CombatBegin,
                    AbilityEffect::CritChanceBonus(value),
                    condition,
                    WeaponTypeScope::All,
                ));
            }

            // 7. Verified CombatStart Conditional Apex Barrier (group 66, mod=67001, op=1,
            //    attrs=[]). Shared with `is_compiled_conditional_apex_research_buff` so
            //    `quarantined_apex_rows()` stays automatically synchronized.
            if expected_group == 66 && spec.modifier_code == 67001 && spec.operation_code == 1 {
                if let Some(cond) = compile_verified_group66_general_apex_condition(
                    conds.as_slice(),
                    &fkr_owner,
                    &non_armada_hostile,
                ) {
                    return Some(make_seat(
                        bid,
                        TimingWindow::CombatBegin,
                        AbilityEffect::ApexBarrierBonus(value),
                        Some(cond),
                        WeaponTypeScope::All,
                    ));
                }
            }

            None
        })
        .collect()
}

fn compile_verified_group66_general_apex_condition(
    sorted_unique_conds: &[i64],
    fkr_owner: &impl Fn() -> AbilityCondition,
    non_armada_hostile: &impl Fn() -> AbilityCondition,
) -> Option<AbilityCondition> {
    match sorted_unique_conds {
        [28, 137] => Some(AbilityCondition::And(vec![
            AbilityCondition::DefenderIsPlayerShip,
            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
        ])),
        [c @ 0..=2, 28, 137] => Some(AbilityCondition::And(vec![
            AbilityCondition::AttackerShipTypeIs(native_class_code_to_ship_type(*c)),
            AbilityCondition::DefenderIsPlayerShip,
            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
        ])),
        [c @ 0..=2, 28, 246] => Some(AbilityCondition::And(vec![
            AbilityCondition::AttackerShipTypeIs(native_class_code_to_ship_type(*c)),
            AbilityCondition::DefenderIsPlayerShip,
            AbilityCondition::AttackerOfficerTalNotOnBridge,
        ])),
        [28, 137, 246] => Some(AbilityCondition::And(vec![
            AbilityCondition::DefenderIsPlayerShip,
            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
            AbilityCondition::AttackerOfficerTalNotOnBridge,
        ])),
        [28, 240, 246] => Some(AbilityCondition::And(vec![
            fkr_owner(),
            AbilityCondition::DefenderIsPlayerShip,
            AbilityCondition::AttackerOfficerTalNotOnBridge,
        ])),
        [28, 137, 240, 246] => Some(AbilityCondition::And(vec![
            fkr_owner(),
            AbilityCondition::DefenderIsPlayerShip,
            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
            AbilityCondition::AttackerOfficerTalNotOnBridge,
        ])),
        [28, 131, 137, 240] => Some(AbilityCondition::And(vec![
            fkr_owner(),
            AbilityCondition::DefenderIsPlayerShip,
            AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
                ShipType::Armada,
            ))),
            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
        ])),
        [28, 171, 240] => Some(AbilityCondition::And(vec![
            fkr_owner(),
            AbilityCondition::DefenderIsPlayerShip,
            AbilityCondition::CombatGameContextIs(CombatGameContext::Takeover),
        ])),
        [28, 137, 171] => Some(AbilityCondition::And(vec![
            AbilityCondition::DefenderIsPlayerShip,
            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
            AbilityCondition::CombatGameContextIs(CombatGameContext::Takeover),
        ])),
        [131, 137] => Some(AbilityCondition::And(vec![
            AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
                ShipType::Armada,
            ))),
            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
        ])),
        [27, 131, 246] => Some(AbilityCondition::And(vec![
            non_armada_hostile(),
            AbilityCondition::AttackerOfficerTalNotOnBridge,
        ])),
        [27, 131, 240, 246] => Some(AbilityCondition::And(vec![
            fkr_owner(),
            non_armada_hostile(),
            AbilityCondition::AttackerOfficerTalNotOnBridge,
        ])),
        _ => None,
    }
}

/// True when a Group 66 `mod=67001` Apex Barrier research buff is compiled into a typed
/// runtime combat seat by [`combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates`].
/// Used by `native_research_buffs::quarantined_apex_rows` so compiled rows do not warn.
pub(crate) fn is_compiled_conditional_apex_research_buff(
    catalog: &NativeConsumableBuffCatalog,
    bid: i64,
) -> bool {
    if matches!(
        bid,
        1_238_401_736 // Annorax's Datapad
            | 2_017_706_284 // Mark III (SS REVENANT)
            | 3_539_049_959 // PvE Temporal Apex Barrier
            | 29_725_734 // Common Apex Barrier vs Mirror Hostiles
            | 543_059_165 // TC PvE Apex Barrier (OGN)
            | 3_663_216_413 // Apex Barrier vs Aggregation
            | 793_369_997 // Active Apex Barrier (USS Dauntless)
            | 3_217_769_440 // Vengeful Defense (PvP RoundStart state)
            | 79_281_386 // Emperor Georgiou's Sword (Burning)
            | 2_161_312_662 // Classic Phaser (Hull Breach)
            | 2_515_924_664 // Sarek's Vulcan Necklace (Morale)
            | 707_027_611 // Ω NSEA Protector Apex Barrier (cond 280)
            | 2_600_848_580 // Serene Squall Apex Barrier vs Suliban (cond 81001; compiled by crate::optimizer::transogen)
            | 3_611_224_086 // Krenim Squadron Apex Barrier (cond 69001)
    ) {
        return true;
    }
    let Some(spec) = catalog.buffs.get(&bid) else {
        return false;
    };
    if spec.modifier_code != 67001
        || spec.operation_code != 1
        || spec.target_code != 1
        || spec.trigger_code != 25
        || spec.num_rounds != 0
        || !spec.attribute_fields.is_empty()
        || !spec.unknown_fields.is_empty()
    {
        return false;
    }
    let mut conds = spec.condition_codes.clone();
    conds.sort_unstable();
    if conds.windows(2).any(|w| w[0] == w[1]) {
        return false;
    }
    let dummy = || AbilityCondition::LiteralBool(true);
    compile_verified_group66_general_apex_condition(conds.as_slice(), &dummy, &dummy).is_some()
}

fn native_class_code_to_ship_type(code: i64) -> ShipType {
    match code {
        0 => ShipType::Explorer,
        1 => ShipType::Interceptor,
        2 => ShipType::Battleship,
        _ => ShipType::Survey,
    }
}

#[allow(clippy::too_many_arguments)]
fn exact_bound_research_combat_seat(
    bid: i64,
    spec: &NativeBuffSpec,
    value: f64,
    ship_grade: Option<u32>,
    ship_id: Option<&str>,
    support_gates: &crate::data::profile::SupportBuffResearchGateState,
    non_armada_hostile: &impl Fn() -> AbilityCondition,
    defender_has_any_state: &impl Fn() -> AbilityCondition,
    space_non_armada: &impl Fn() -> AbilityCondition,
) -> Option<(TimingWindow, AbilityEffect, Option<AbilityCondition>)> {
    if let Some((expected_sha, expected_conds, attacker_class, defender_class)) = match bid {
        // 5★ Interceptor/Battleship/Explorer Susceptibility: +Crit Damage of G5+ class vs enemy class.
        4_007_314_572 => Some((
            "20afcdf4f3048ddbea411b4bf135f634ddab30b2d7b34967be7cccb6c8e6d51a",
            [0_i64, 5, 176],
            ShipType::Explorer,
            ShipType::Interceptor,
        )),
        3_490_750_994 => Some((
            "7b57e628ec0f35aa6d0c269516ce3a7fa7b31ed7f01bb3d1d81cd030f4d8b50b",
            [1, 6, 176],
            ShipType::Interceptor,
            ShipType::Battleship,
        )),
        3_100_322_836 => Some((
            "e5272d4272e7b9fe6c53da12f3ccc507ab1e2d20f2ff93bf86db035fc0685ae4",
            [2, 4, 176],
            ShipType::Battleship,
            ShipType::Explorer,
        )),
        _ => None,
    } {
        let exact = spec.sha256 == expected_sha
            && spec.modifier_code == 10
            && spec.operation_code == 1
            && spec.target_code == 1
            && spec.trigger_code == 25
            && spec.condition_codes == expected_conds
            && spec.attribute_fields.is_empty()
            && spec.num_rounds == 0;
        return exact.then_some((
            TimingWindow::CombatBegin,
            AbilityEffect::BaseCritDamageBonus(value),
            Some(AbilityCondition::And(vec![
                AbilityCondition::AttackerShipTypeIs(attacker_class),
                AbilityCondition::DefenderShipTypeIs(defender_class),
                AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
            ])),
        ));
    }

    if let Some((expected_sha, expected_conds, defender_class)) = match bid {
        // 5★ Explorer/Interceptor/Battleship Vulnerability: +Crit Damage for G5+ ships vs hostile class.
        1_724_044_936 => Some((
            "a6ef5e710d21867b5ffa8373be4562a4a5b775c2e635fcebc53c5d79523a8e60",
            [176_i64, 4],
            ShipType::Explorer,
        )),
        3_143_667_832 => Some((
            "ebf42c91b56da83c08734adfe41515bd6522d43a152dcd4f1635581b373df9b4",
            [176, 5],
            ShipType::Interceptor,
        )),
        104_716_943 => Some((
            "80f5c88ff92656cca6adb47f4d584a9949c24f3e6c7779e8c205ac3c6c6db2fb",
            [176, 6],
            ShipType::Battleship,
        )),
        _ => None,
    } {
        let exact = spec.sha256 == expected_sha
            && spec.modifier_code == 10
            && spec.operation_code == 1
            && spec.target_code == 1
            && spec.trigger_code == 25
            && spec.condition_codes == expected_conds
            && spec.attribute_fields.is_empty()
            && spec.num_rounds == 0;
        return exact.then_some((
            TimingWindow::CombatBegin,
            AbilityEffect::BaseCritDamageBonus(value),
            Some(AbilityCondition::And(vec![
                AbilityCondition::DefenderIsNpcHostile,
                AbilityCondition::DefenderShipTypeIs(defender_class),
                AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
            ])),
        ));
    }

    if let Some((expected_sha, faction_id, faction_tag)) = match bid {
        // Federation / Klingon / Romulan Vulnerability: +Crit Damage vs faction opponents (NPC hull ID or PvP).
        929_907_248 => Some((
            "9f07ca0d3faec5f57aeeb1e376ec1bfccc5307546c9fc90dfbcedb89bf85f3af",
            2_064_723_306_i64,
            OpponentFactionTag::Federation,
        )),
        3_524_208_914 => Some((
            "a2b6e5f76bbdd0fa4eb3a50f781729ab7873dc56c5e1f4543f2a0ed47a5d3c43",
            4_153_667_145,
            OpponentFactionTag::Klingon,
        )),
        4_155_256_588 => Some((
            "3828f502c0df486cebd277ea87d504d613461993389fc680eaa6eacce97d234d",
            669_838_839,
            OpponentFactionTag::Romulan,
        )),
        _ => None,
    } {
        let exact = spec.sha256 == expected_sha
            && spec.modifier_code == 10
            && spec.operation_code == 1
            && spec.target_code == 1
            && spec.trigger_code == 25
            && spec.condition_codes == [17]
            && spec.attribute_fields == [8]
            && spec.faction_id == faction_id
            && spec.num_rounds == 0;
        return exact.then_some((
            TimingWindow::CombatBegin,
            AbilityEffect::BaseCritDamageBonus(value),
            Some(AbilityCondition::Or(vec![
                AbilityCondition::DefenderHullFactionIdIs(faction_id),
                AbilityCondition::And(vec![
                    AbilityCondition::DefenderIsPlayerShip,
                    AbilityCondition::DefenderFactionIs(faction_tag),
                ]),
            ])),
        ));
    }

    match bid {
        // Isolytic Damage vs Augment Exile (rid 3043001700, faction 1306860549).
        1_934_800_456 => {
            let exact = spec.sha256
                == "b59f478b3de5955ef392fc6103ba2d7d5eb4b2afeeda3f4375951a3154530b7a"
                && spec.modifier_code == 707
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [17]
                && spec.attribute_fields == [8]
                && spec.num_rounds == 0
                && spec.faction_id == 1_306_860_549;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::IsolyticDamageBonus(value),
                Some(AbilityCondition::DefenderHullFactionIdIs(1_306_860_549)),
            ))
        }
        // Picard's Ressikin Flute (rid 2058951448): +Isolytic Damage vs non-Armada hostiles, first 3 rounds.
        929_316_566 => {
            let exact = spec.sha256
                == "aa90712adfc4b56b833da285a86afbb18030a6763c1704f42685434b33b7d551"
                && spec.modifier_code == 707
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [27, 131]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 3;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::IsolyticDamageBonus(value),
                Some(AbilityCondition::And(vec![
                    non_armada_hostile(),
                    AbilityCondition::RoundRange { min: 1, max: 3 },
                ])),
            ))
        }
        // King M'Benga's Crown / Kataan Telescope / Riker's Trombone: Isolytic Damage vs Explorer/Interceptor/Battleship.
        1_304_517_723 => {
            let exact = spec.sha256
                == "3812b515ebd7d9a238a17396b7a5dee5c3fc2bb0f1e50efe3ca119d2fbab30ba"
                && spec.modifier_code == 707
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [4]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::IsolyticDamageBonus(value),
                Some(AbilityCondition::DefenderShipTypeIs(ShipType::Explorer)),
            ))
        }
        2_389_331_294 => {
            let exact = spec.sha256
                == "5ea7544da3a190974dcb47c26eb13c60d89b69e3998b9d79baa6f88a91f1747d"
                && spec.modifier_code == 707
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [5]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::IsolyticDamageBonus(value),
                Some(AbilityCondition::DefenderShipTypeIs(ShipType::Interceptor)),
            ))
        }
        2_780_769_926 => {
            let exact = spec.sha256
                == "a25e8f64ad17ba1de0adb907ed276ffc2f104f09f7e8bcd340a7cfce2f14183f"
                && spec.modifier_code == 707
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [6]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::IsolyticDamageBonus(value),
                Some(AbilityCondition::DefenderShipTypeIs(ShipType::Battleship)),
            ))
        }
        // Captain Proton's Blaster (rid 3799864906): Explorer + Morale → +Isolytic Damage at RoundStart.
        3_619_655_850 => {
            let exact = spec.sha256
                == "ba6e2e1e4126387bd7c34fe68b3de7a287d314324efcdf97b3dd1e748c53a4e6"
                && spec.modifier_code == 707
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [0, 33]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::IsolyticDamageBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Explorer),
                    AbilityCondition::MoraleActive,
                ])),
            ))
        }
        // Blade of Tkon (rid 4095357598): Interceptor + Hull Breach → +Isolytic Damage at RoundStart.
        // Live-verified across 567 outbound shots in 11 Dauntless vs L61 Harvester logs:
        // R1–R3 isolytic ratio 3.41000 (base 1.23 + 0.10 Flute + 0.20 NS Morale + 0.20 NS HB
        // + 0.34 Strand + 0.08 Blade of Tkon = 2.15000, ×1.40 Chapel cascade + 0.40 = 3.41000).
        2_917_329_560 => {
            let exact = spec.sha256
                == "dca812a1f84ae526e88bf778d98a64a83678e376cecd4404e7b382ecd9e66ac7"
                && spec.modifier_code == 707
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [1, 37]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::IsolyticDamageBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Interceptor),
                    AbilityCondition::DefenderHullBreach,
                ])),
            ))
        }
        // Vidiian Honatta Organ Harvester (rid 428645899): Battleship + Burning → +Isolytic Damage at RoundStart.
        // Symmetric Battleship twin of Captain Proton's Blaster (3619655850) and Blade of Tkon (2917329560).
        3_696_141_147 => {
            let exact = spec.sha256
                == "43651f70c765284db828e6d77ee4dc0d7152f7ba40893457fc891c74e2559fc9"
                && spec.modifier_code == 707
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [2, 38]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::IsolyticDamageBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Battleship),
                    AbilityCondition::DefenderBurning,
                ])),
            ))
        }
        // Strand of Krenim Hair (rid 664643736): opponent has any state → +Isolytic Damage at RoundStart.
        2_049_749_198 => {
            let exact = spec.sha256
                == "6f68aa3671f9d79173f1d74b6c26bbc041002ff13763cc13c3ce59f3fb2fdea4"
                && spec.modifier_code == 707
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [247]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::IsolyticDamageBonus(value),
                Some(defender_has_any_state()),
            ))
        }
        // DTI Temporal Device (rid 3516345493): opponent has any state → +Isolytic Defense at RoundStart.
        2_079_351_526 => {
            let exact = spec.sha256
                == "f84e17437d8161897438dbb7ca00091c6bfec09b1a801cde2bb6f3e6f56ad989"
                && spec.modifier_code == 808
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [247]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::IsolyticDefenseBonus(value),
                Some(defender_has_any_state()),
            ))
        }
        // Inspiring Leader (rid 1284866097): Morale active → +Crit Damage at RoundStart.
        2_026_294_074 => {
            let exact = spec.sha256
                == "acaaf323451ab856e1a9c41d3e7d033c6d3bd097b2f1c1fa171ffa12af891f25"
                && spec.modifier_code == 10
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [33]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::BaseCritDamageBonus(value),
                Some(AbilityCondition::MoraleActive),
            ))
        }
        // Space Critical Resistance (rid 2641112780): additive enemy crit damage reduction in space (non-Armada).
        1_606_929_203 => {
            let exact = spec.sha256
                == "63a0d9bd2dfcd6605995d85db2642cdeba22cba747114ca9a1391bbdfdecdc26"
                && spec.modifier_code == 10
                && spec.operation_code == 2
                && spec.target_code == 6
                && spec.trigger_code == 25
                && spec.condition_codes == [131, 137, 236]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::HostileCritDamageReduction {
                    reduction: value,
                    duration_rounds: MAX_COMBAT_ROUNDS,
                    additive_percentage_points: true,
                    stacks: false,
                },
                Some(space_non_armada()),
            ))
        }
        // Explorer / Interceptor / Battleship Space Critical Resist (op=2 additive enemy CDR).
        2_477_192_666 => {
            let exact = spec.sha256
                == "f3f1597d9c5feae06f345a0bef542adf33066b6409528cb2939c23615a77778c"
                && spec.modifier_code == 10
                && spec.operation_code == 2
                && spec.target_code == 6
                && spec.trigger_code == 25
                && spec.condition_codes == [0, 131, 137, 236]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::HostileCritDamageReduction {
                    reduction: value,
                    duration_rounds: MAX_COMBAT_ROUNDS,
                    additive_percentage_points: true,
                    stacks: false,
                },
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Explorer),
                    space_non_armada(),
                ])),
            ))
        }
        2_405_624_514 => {
            let exact = spec.sha256
                == "05555896c37775628d894daf11f231ac1d71eb9c28035ef15910c376d3bee7de"
                && spec.modifier_code == 10
                && spec.operation_code == 2
                && spec.target_code == 6
                && spec.trigger_code == 25
                && spec.condition_codes == [1, 131, 137, 236]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::HostileCritDamageReduction {
                    reduction: value,
                    duration_rounds: MAX_COMBAT_ROUNDS,
                    additive_percentage_points: true,
                    stacks: false,
                },
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Interceptor),
                    space_non_armada(),
                ])),
            ))
        }
        1_226_436_064 => {
            let exact = spec.sha256
                == "fc588af63be34ea03efc45c35918b041bf7022e6930713b30370edbe14b0a6d6"
                && spec.modifier_code == 10
                && spec.operation_code == 2
                && spec.target_code == 6
                && spec.trigger_code == 25
                && spec.condition_codes == [2, 131, 137, 236]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::HostileCritDamageReduction {
                    reduction: value,
                    duration_rounds: MAX_COMBAT_ROUNDS,
                    additive_percentage_points: true,
                    stacks: false,
                },
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Battleship),
                    space_non_armada(),
                ])),
            ))
        }
        // Exposed Explorers / Interceptors / Battleships: +Crit Chance vs hostile class.
        841_751_077 => {
            let exact = spec.sha256
                == "8369627f71135c25db95353996d7c478058f80b85cc89e43e6f55eab334f2fac"
                && spec.modifier_code == 9
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [27, 4]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::CritChanceBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderIsNpcHostile,
                    AbilityCondition::DefenderShipTypeIs(ShipType::Explorer),
                ])),
            ))
        }
        3_486_871_817 => {
            let exact = spec.sha256
                == "0c656d65b9373f73f4a5df78dd69720cd761977a00b14dccd044ad66357536d7"
                && spec.modifier_code == 9
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [27, 5]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::CritChanceBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderIsNpcHostile,
                    AbilityCondition::DefenderShipTypeIs(ShipType::Interceptor),
                ])),
            ))
        }
        1_556_752_219 => {
            let exact = spec.sha256
                == "aafbc101b116367973c614ca4b6781da48aba8c4f8d8128b8f4a5e513fe846c4"
                && spec.modifier_code == 9
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [27, 6]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::CritChanceBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderIsNpcHostile,
                    AbilityCondition::DefenderShipTypeIs(ShipType::Battleship),
                ])),
            ))
        }
        // Orb of the Emissary / Orb of Time / Orb of Prophecy and Change:
        // +Crit Chance on Explorer vs Interceptor, Interceptor vs Battleship, Battleship vs Explorer
        // in space combat (not Armadas or stations).
        3_737_933_898 => {
            let exact = spec.sha256
                == "2ada09543b31aa99472bcafd979fe63ec84a8af711b363ae3d7327db3f13e3e1"
                && spec.modifier_code == 9
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [0, 5, 131, 236, 137]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::CritChanceBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Explorer),
                    AbilityCondition::DefenderShipTypeIs(ShipType::Interceptor),
                    space_non_armada(),
                ])),
            ))
        }
        3_114_023_482 => {
            let exact = spec.sha256
                == "28226d43abfe198d067492a9c8fbcd7d7a3e449ef4a73abe75c381f2ace23a3b"
                && spec.modifier_code == 9
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [1, 6, 131, 236, 137]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::CritChanceBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Interceptor),
                    AbilityCondition::DefenderShipTypeIs(ShipType::Battleship),
                    space_non_armada(),
                ])),
            ))
        }
        4_287_505_335 => {
            let exact = spec.sha256
                == "4bb139b800d9c3e5bf1089357d13532c534eb77d393c6c4f4f7ae4b03b81b4d2"
                && spec.modifier_code == 9
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [2, 4, 131, 236, 137]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::CritChanceBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Battleship),
                    AbilityCondition::DefenderShipTypeIs(ShipType::Explorer),
                    space_non_armada(),
                ])),
            ))
        }
        // Guardian of Forever (rid 2607275605): multiplicative enemy CDR (op=8) in space (non-Armada).
        2_885_570_825 => {
            let exact = spec.sha256
                == "7554a387fa0e6def950b4cc732f46988667d08e20dd780e15cc35a9641681a3d"
                && spec.modifier_code == 10
                && spec.operation_code == 8
                && spec.target_code == 6
                && spec.trigger_code == 25
                && spec.condition_codes == [131, 236, 137, 178]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::HostileCritDamageReduction {
                    reduction: value,
                    duration_rounds: MAX_COMBAT_ROUNDS,
                    additive_percentage_points: false,
                    stacks: false,
                },
                Some(space_non_armada()),
            ))
        }
        // Hostile Stakeout (rid 3815065966, Fleet Commander On Duty Selectable):
        // +Crit Chance vs non-Armada hostiles (`conds=[57, 131]`).
        1_450_484_905 => {
            let exact = spec.sha256
                == "5023edefe5c627b32645d71d5cf4e6d4bbcc2a5d7cbbe684a56bb926006affb2"
                && spec.modifier_code == 9
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [57, 131]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::CritChanceBonus(value),
                Some(non_armada_hostile()),
            ))
        }
        // Section 31 Critical Hit Chance (rid 3288612092): +Crit Chance for first 2 rounds.
        3_342_225_309 => {
            let exact = spec.sha256
                == "acb97d3b1afcb9b9ddb4cfcbb5c0d9d81715ef131f37d8de4b4d18e95f4245a3"
                && spec.modifier_code == 9
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes.is_empty()
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 2;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::CritChanceBonus(value),
                Some(AbilityCondition::RoundRange { min: 1, max: 2 }),
            ))
        }
        // Section 31 Critical Hit Damage (rid 1699482325): +Crit Damage for first 2 rounds.
        2_900_801_564 => {
            let exact = spec.sha256
                == "0fcde8a0ad02c1f2edd392a55b5874c769e2089414dd98b7a1eb61792dd24864"
                && spec.modifier_code == 10
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes.is_empty()
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 2;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseCritDamageBonus(value),
                Some(AbilityCondition::RoundRange { min: 1, max: 2 }),
            ))
        }
        // KSG Critical Chance Reduction (rid 2808040372): -Opponent Crit Chance for first 2 rounds.
        10_304_068 => {
            let exact = spec.sha256
                == "a17e3cec4aa69b3565e7db27f26d92194f554fc1ff83ce06626ab46f2c2c406b"
                && spec.modifier_code == 9
                && spec.operation_code == 2
                && spec.target_code == 6
                && spec.trigger_code == 25
                && spec.condition_codes.is_empty()
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 2;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::HostileCritChanceReduction(value),
                Some(AbilityCondition::RoundRange { min: 1, max: 2 }),
            ))
        }
        // Annorax's Datapad (rid 263993849): +Apex Barrier vs non-Armada hostiles when Tal is
        // not on the bridge (`conds=[74005, 246]`). Live-verified across 12/12 non-Armada fights
        // (Realta/Vi'dar/AB Hostile +800, Reliant 50,000+800=50,800) and 3/3 Armada controls (0).
        1_238_401_736 => {
            let exact = spec.sha256
                == "1b435bb3b76903ecc2f8b3bdb93b1ebfc4f73471b200829d861047bc6a3cbd3b"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [74005, 246]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::And(vec![
                    non_armada_hostile(),
                    AbilityCondition::AttackerOfficerTalNotOnBridge,
                ])),
            ))
        }
        // PvE Temporal Apex Barrier (rid 2162562510): +Apex Barrier vs non-Armada hostiles in
        // space when Tal is not on the bridge (`conds=[74005, 137, 246]`).
        3_539_049_959 => {
            let exact = spec.sha256
                == "eff089de4dd57b495f5fc60595fcdb262cfaa208dbf3b740225737364a311f1e"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [74005, 137, 246]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::And(vec![
                    non_armada_hostile(),
                    AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                    AbilityCondition::AttackerOfficerTalNotOnBridge,
                ])),
            ))
        }
        // Common Apex Barrier vs Mirror Hostiles (`conds=[137, 17]`, `faction_id=2504833658` Mirror).
        29_725_734 => {
            let exact = spec.sha256
                == "4165628701deba061c69d2f70cbbb6e6ba0a0a103bfb2e23d8f20c455899f888"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [137, 17]
                && spec.attribute_fields == [8]
                && spec.faction_id == 2_504_833_658
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                    AbilityCondition::DefenderHullFactionIdIs(2_504_833_658),
                ])),
            ))
        }
        // TC PvE Apex Barrier (`conds=[17, 27, 131]`, `faction_id=3132466015` Origin Sector [OGN]).
        543_059_165 => {
            let exact = spec.sha256
                == "43e683725e67a51f21321d636c6aaa4b3d9ef30624a7ffa312c5772e0cd41daa"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [17, 27, 131]
                && spec.attribute_fields == [8]
                && spec.faction_id == 3_132_466_015
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::And(vec![
                    non_armada_hostile(),
                    AbilityCondition::DefenderHullFactionIdIs(3_132_466_015),
                ])),
            ))
        }
        // Apex Barrier vs Aggregation (`conds=[17]`, `faction_id=2532010776`).
        3_663_216_413 => {
            let exact = spec.sha256
                == "bab64064ae356ac8f47e4fcb15d1566c0f372fb84f87a102b6a3f58fcb6f261d"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [17]
                && spec.attribute_fields == [8]
                && spec.faction_id == 2_532_010_776
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::DefenderHullFactionIdIs(2_532_010_776)),
            ))
        }
        // Active Apex Barrier (`conds=[83001, 27, 131, 83002]`): U.S.S. Dauntless Seek and Destroy
        // twin of 3677857189 (+Crit Damage).
        793_369_997 => {
            let exact = ship_id == Some("uss_dauntless")
                && spec.sha256
                    == "4d11449722ee3b3544bfb446c82b74001b5b619b0a58bd2a420dda6e1e632db3"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [83001, 27, 131, 83002]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ApexBarrierBonus(value),
                Some(non_armada_hostile()),
            ))
        }
        // Ω NSEA Protector Apex Barrier (`conds=[280, 137, 131]`): live-verified on 2026-12-29
        // NSEA Protector vs L60 Freebooter Explorer (`B = 1,150.0` vs `1,100.0` Vi'dar baseline,
        // exact +50.0 at rank 1).
        707_027_611 => {
            let exact = ship_id == Some("nsea_protector")
                && spec.sha256
                    == "a2c931eac600402a08554c677a0a4903976aa64c8fe8661ca14ca7513af0cd30"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [280, 137, 131]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ApexBarrierBonus(value),
                Some(space_non_armada()),
            ))
        }
        // Serene Squall Apex Barrier (`2600848580`, `conds=[81001, 14, 137, 17]`,
        // `faction_id=3292196998` Transogen / Suliban) is live-verified on 2026-12-29 Serene
        // Squall defending floating (Automated Defenses OFF) vs L32 Suliban Transport
        // (`(1,100 + 10,000) / (1 + 5.0) = 1,850.0` observed to 5 digits), and is already
        // compiled directly by `crate::optimizer::transogen` (marked compiled in
        // `is_compiled_conditional_apex_research_buff` so it is neither double-counted nor
        // warned as omitted).
        //
        // Krenim Squadron Apex Barrier (`conds=[69001, 17, 246]`, `faction_id=3522167047` Krenim):
        // live-verified on 2026-12-29 U.S.S. Relativity vs L50 Static Krenim Warships (`1,100 +
        // 8,000 = 9,100.0` exact at rank 10).
        3_611_224_086 => {
            let exact = spec.sha256
                == "d269bcbdda4debe1ce97494cc235443b3af3a6f17d247b43bcb0a2390a25fe76"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [69001, 17, 246]
                && spec.attribute_fields == [8]
                && spec.faction_id == 3_522_167_047
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::EngagementIncludes(EnemyType::InvadingEntities),
                    AbilityCondition::DefenderHullFactionIdIs(3_522_167_047),
                    AbilityCondition::AttackerOfficerTalNotOnBridge,
                ])),
            ))
        }
        // Krenim Squadron Weapon Damage (`mod=2, op=3, conds=[17, 69001]`, `faction_id=3522167047`):
        // shares the verified InvadingEntities + Krenim faction gate with 3611224086.
        1_567_481_980 => {
            let exact = spec.sha256
                == "057239b714f60458ceec36922b0006713f8bf036bc5c83b13f5d7e41f0e55b53"
                && spec.modifier_code == 2
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [17, 69001]
                && spec.attribute_fields == [8]
                && spec.faction_id == 3_522_167_047
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::EngagementIncludes(EnemyType::InvadingEntities),
                    AbilityCondition::DefenderHullFactionIdIs(3_522_167_047),
                ])),
            ))
        }
        // Vengeful Defense (`trig=18 RoundStart, num_rounds=1, conds=[28, 137, 246, 247]`):
        // PvP open space, Tal not on bridge, opponent has any state.
        3_217_769_440 => {
            let exact = spec.sha256
                == "075e035e8e2f9f9711bf84c2e505e3a607aa6b027211d7bf3e0a4118b79b006e"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [28, 137, 246, 247]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderIsPlayerShip,
                    AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                    AbilityCondition::AttackerOfficerTalNotOnBridge,
                    defender_has_any_state(),
                ])),
            ))
        }
        // Emperor Georgiou's Sword / Classic Phaser / Sarek's Vulcan Necklace (`trig=18 RoundStart,
        // num_rounds=1, conds=[74005, 137, 38/37/33]`): +Apex Barrier vs non-Armada hostiles in
        // space while target is Burning / Hull Breached or ship has Morale.
        79_281_386 => {
            let exact = spec.sha256
                == "6d7c8348078bb14f121748f01db127f55bc3f25e75656e8065df305acb84f702"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [74005, 137, 38]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::And(vec![
                    non_armada_hostile(),
                    AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                    AbilityCondition::DefenderBurning,
                ])),
            ))
        }
        2_161_312_662 => {
            let exact = spec.sha256
                == "8eb4e414101ac94045c8d75eae5afdbcdfcdf5feb422383c9a1c603a20c87d81"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [74005, 137, 37]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::And(vec![
                    non_armada_hostile(),
                    AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                    AbilityCondition::DefenderHullBreach,
                ])),
            ))
        }
        2_515_924_664 => {
            let exact = spec.sha256
                == "44b3844cbbd096333e2ffe0b520a8bfb3f190c344171d4ac66fce89c84d2cffe"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [74005, 137, 33]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::And(vec![
                    non_armada_hostile(),
                    AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                    AbilityCondition::MoraleActive,
                ])),
            ))
        }
        // 5★ Explorer Targeting Array (`mod=6 Accuracy, op=3, [0, 5, 176]`) and
        // 5★ Battleship Shield Piercing (`mod=8 ShieldPiercing, op=3, [2, 4, 176]`).
        673_716_117 => {
            let exact = spec.sha256
                == "1ee9db234374e3bf62c72e9bfe30c3566e8b6763eaa6b757a537fbd1b737dc2f"
                && spec.modifier_code == 6
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [0, 5, 176]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseAccuracyBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Explorer),
                    AbilityCondition::DefenderShipTypeIs(ShipType::Interceptor),
                    AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
                ])),
            ))
        }
        1_334_510_254 => {
            let exact = spec.sha256
                == "e187911c6362e9c5eaea91a9d2bc2c39f9b4781370289e5769ad14d427015e7b"
                && spec.modifier_code == 8
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [2, 4, 176]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseShieldPiercingBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerShipTypeIs(ShipType::Battleship),
                    AbilityCondition::DefenderShipTypeIs(ShipType::Explorer),
                    AbilityCondition::LiteralBool(ship_grade.is_some_and(|g| g >= 5)),
                ])),
            ))
        }
        // Anarchist Weaponry (Eclipse 1750120904) & Rotating Frequencies (Borg 157476182):
        // +All Piercing (`mod=74, op=3, [17]`).
        1_407_234_564 | 2_198_824_419 => {
            let (expected_sha, faction_id) = if bid == 1_407_234_564 {
                (
                    "a3dceb7e92415b296ac586e9df8710ca2e48ecf1bc96c4697c5e9b530904be41",
                    1_750_120_904_i64,
                )
            } else {
                (
                    "6d656acec2c625073f5ff4c43923903bcaf6227f24cc13621a1bc857601c359c",
                    157_476_182_i64,
                )
            };
            let exact = spec.sha256 == expected_sha
                && spec.modifier_code == 74
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [17]
                && spec.attribute_fields == [8]
                && spec.faction_id == faction_id
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BasePiercingStatsBonus(value),
                Some(AbilityCondition::DefenderHullFactionIdIs(faction_id)),
            ))
        }
        // Federation / Klingon / Romulan Vulnerabilities (`mod=74, op=3, [17, 28]`):
        // +All Piercing vs player ships of that faction.
        2_610_190_811 | 1_960_298_662 | 687_745_254 => {
            let (expected_sha, faction_id, faction_tag) = match bid {
                2_610_190_811 => (
                    "ad6dcc99a755a310f42f3cfa9ae9df64b1483ff44a79db6a49768cebc9489546",
                    2_064_723_306_i64,
                    OpponentFactionTag::Federation,
                ),
                1_960_298_662 => (
                    "c60adcf667652698352e5e58e596d591fef2c58bdd31bc5fcd8ae270f80559f2",
                    4_153_667_145_i64,
                    OpponentFactionTag::Klingon,
                ),
                _ => (
                    "66c7deb985c725496b1e7488f8b33980764b4f3857c84b3a24f79fba14f158d6",
                    669_838_839_i64,
                    OpponentFactionTag::Romulan,
                ),
            };
            let exact = spec.sha256 == expected_sha
                && spec.modifier_code == 74
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [17, 28]
                && spec.attribute_fields == [8]
                && spec.faction_id == faction_id
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BasePiercingStatsBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderIsPlayerShip,
                    AbilityCondition::Or(vec![
                        AbilityCondition::DefenderHullFactionIdIs(faction_id),
                        AbilityCondition::DefenderFactionIs(faction_tag),
                    ]),
                ])),
            ))
        }
        // Sisko's Tenacity (Fed 124), Tomalak's Fury (Rom 125), Martok's Valor (Klg 126):
        // +All Piercing vs Cardassian Armadas (`mod=74, op=3, [129, 17, 124/125/126]`).
        2_788_053_878 | 3_911_070_176 | 541_802_144 => {
            let (expected_sha, owner_code, owner_tag) = match bid {
                2_788_053_878 => (
                    "a3563999772a1a13ea8e1c628238300afa2d6f165a0b97f4daa76c09f51bc96b",
                    124_i64,
                    OpponentFactionTag::Federation,
                ),
                3_911_070_176 => (
                    "e1308f87988c4e6ad6ed14378d948763a5c0ec47bf750995c15191e3f270927b",
                    125_i64,
                    OpponentFactionTag::Romulan,
                ),
                _ => (
                    "38048587a91670f1ffd8a347016f49eeee25d14f765204fd2857a487ea329726",
                    126_i64,
                    OpponentFactionTag::Klingon,
                ),
            };
            let exact = spec.sha256 == expected_sha
                && spec.modifier_code == 74
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [129, 17, owner_code]
                && spec.attribute_fields == [8]
                && spec.faction_id == 3_536_012_672
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BasePiercingStatsBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerOwnerFactionIs(owner_tag),
                    AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                    AbilityCondition::DefenderHullFactionIdIs(3_536_012_672),
                ])),
            ))
        }
        // O'Brien's Ingenuity (Fed 124), T'Rul's Vigilance (Rom 125), Gowron's Ambition (Klg 126):
        // +All Defenses vs Cardassian Armadas (`mod=73, op=3, [129, 17, 124/125/126]`).
        3_379_715_801 | 1_552_783_215 | 293_847_512 => {
            let (expected_sha, owner_code, owner_tag) = match bid {
                3_379_715_801 => (
                    "4043c1c19ee6b4d5ffc35e1ac9c430414a0e2555eb53f3d18cdd6d982f695095",
                    124_i64,
                    OpponentFactionTag::Federation,
                ),
                1_552_783_215 => (
                    "f61ec1a1d6a55ac12309f23e0ccda90a2e49ac4bd63486aa96c4fbd835965323",
                    125_i64,
                    OpponentFactionTag::Romulan,
                ),
                _ => (
                    "dea0b597d28d60d163911615b19a96f49972d409de268423a7bf46edbb1e3ae6",
                    126_i64,
                    OpponentFactionTag::Klingon,
                ),
            };
            let exact = spec.sha256 == expected_sha
                && spec.modifier_code == 73
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [129, 17, owner_code]
                && spec.attribute_fields == [8]
                && spec.faction_id == 3_536_012_672
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseMitigationStatsBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::AttackerOwnerFactionIs(owner_tag),
                    AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                    AbilityCondition::DefenderHullFactionIdIs(3_536_012_672),
                ])),
            ))
        }
        // Cardassian Station Mitigation (`mod=73, op=3, [129, 17]`, Cardassian 3536012672).
        793_645_538 => {
            let exact = spec.sha256
                == "2ac55c361b9b63c7a2cb292648011ddd9cfa234bbe85f5945c624a926e8f31d5"
                && spec.modifier_code == 73
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [129, 17]
                && spec.attribute_fields == [8]
                && spec.faction_id == 3_536_012_672
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseMitigationStatsBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                    AbilityCondition::DefenderHullFactionIdIs(3_536_012_672),
                ])),
            ))
        }
        // Mark II (SS REVENANT) refit (rid 2798426755, loca 73501): +10 flat shots per weapon on
        // the S.S. Revenant against Borg Type 03 and Borg Polygon Armadas (`conds=[129, 17]`,
        // `faction_id=4145760809` Q-Continuum, `mod=3 ShotsPerAttack`, `op=1 Add`). Live-verified
        // across three captures (T6 L30 vs L52 Borg Type 03.1, T10 L50 vs L42 Borg Type 03.0, and
        // T10 L50 vs L58 Borg Type 03.2): base shots `4, 2, 2, 4` fire `14, 12, 12, 14` without
        // Dajash Tolra and `18, 14, 14, 18` with Dajash Tolra (+100% base shots).
        2_784_440_724 => {
            let exact = ship_id == Some("ss_revenant")
                && spec.sha256
                    == "e0af25871515a6f38804530a411cea940517e7f2ccb891fda802b9ae27f630dc"
                && spec.modifier_code == 3
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [129, 17]
                && spec.attribute_fields == [8]
                && spec.faction_id == 4_145_760_809
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::FlatShotsBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderIsNpcHostile,
                    AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                    AbilityCondition::DefenderHullFactionIdIs(4_145_760_809),
                ])),
            ))
        }
        // Mark III (SS REVENANT) refit (rid 2820514009, loca 73502): +40,000 Apex Barrier on the
        // S.S. Revenant against Borg Type 03 and Borg Polygon Armadas (`conds=[129, 17]`,
        // `faction_id=4145760809` Q-Continuum). Live-verified on T10 L50 SS Revenant vs L42 Borg
        // Type 03.0: both incoming shots recorded exact 80.0000% Apex Barrier reduction
        // (`40,000 / (10,000 + 40,000)`).
        2_017_706_284 => {
            let exact = ship_id == Some("ss_revenant")
                && spec.sha256
                    == "f65b476ac30bd4324fe8c8d3533dfabf38702ab5368eb760b122c4d870950c7d"
                && spec.modifier_code == 67001
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [129, 17]
                && spec.attribute_fields == [8]
                && spec.faction_id == 4_145_760_809
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ApexBarrierBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderIsNpcHostile,
                    AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                    AbilityCondition::DefenderHullFactionIdIs(4_145_760_809),
                ])),
            ))
        }
        // Krenim Time Weapon (rid 1814841677): +Crit Damage (`mod=10, op=1, trig=18 RoundStart,
        // num_rounds=1`) against Armadas and Invading Entities (`cond 69003`, identical to native
        // Group 17 TargetIsArmadaOrInvadingEntity on Dajash Tolra / Demarco / Toli) while the
        // target has Burning, Hull Breach, or Assimilated (`cond 247`). Live-verified on T10 L50
        // S.S. Revenant vs L58 Borg Type 03.2: rank-2 +1.20 lifts R3–R11 crit multiplier from
        // 10.14× to 11.94× (observed 11.95–12.03×) and R1–R2 to 12.315×.
        3_613_142_172 => {
            let exact = spec.sha256
                == "a5f27c6a8a87fbdd468b84482ec9602ca4477021e26f5b1afe268818c7901f5a"
                && spec.modifier_code == 10
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [69_003, 247]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::BaseCritDamageBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::Or(vec![
                        AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                        AbilityCondition::EngagementIncludes(EnemyType::InvadingEntities),
                    ]),
                    defender_has_any_state(),
                ])),
            ))
        }
        // Priority 1: Isolytic Defense (rid 2557535644): +Isolytic Defense vs NPC hostiles and
        // Armadas (`conds=[27]`).
        2_704_899_214 => {
            let exact = spec.sha256
                == "879bee096ab60caa40e8096e62901bd0c45163e659297b82a8df36f33cd8cf00"
                && spec.modifier_code == 808
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [27]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::IsolyticDefenseBonus(value),
                Some(AbilityCondition::DefenderIsNpcHostile),
            ))
        }
        // NS HB Crit Damage Reduction (rid 3407808029): additive enemy crit-damage reduction
        // (`mod=10, op=2 Sub, target=6 EnemyShip, trig=18 RoundStart, num_rounds=1`) when the
        // target has Hull Breach (cond 37) in space (cond 137 = !AtStation).
        // Live-verified across 27/27 zero-damage hostile crits in L61 Harvester logs with
        // B'Elanna Hull Breach (`1.50 - 0.60 - 2.00 -> 0.00`) vs 7/7 1.28× hostile crits in
        // L65 Harvester control without Hull Breach (`(1.50 - 0.60) * 0.95 * 1.50 = 1.2825`).
        981_948_123 => {
            let exact = spec.sha256
                == "14b30497734e8d846e25a6bd5350e1ae9c4682a691c5b97794b0fde2ab50c313"
                && spec.modifier_code == 10
                && spec.operation_code == 2
                && spec.target_code == 6
                && spec.trigger_code == 18
                && spec.condition_codes == [37, 137]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 1;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::HostileCritDamageReduction {
                    reduction: value,
                    duration_rounds: 1,
                    additive_percentage_points: true,
                    stacks: false,
                },
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderHullBreach,
                    AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                ])),
            ))
        }
        // Seek and Destroy Critical Damage (rid 3072782009): +Crit Damage on U.S.S. Dauntless
        // (cond 83001) while Seek and Destroy is active (cond 83002) vs non-Armada hostiles
        // (conds 27, 131). Strictly gated on `ship_id == Some("uss_dauntless")` alongside the
        // Dauntless ship abilities (`1905773933` Active Sweep and `985810609` Apex Barrier).
        // Live-verified across 223 outbound crits: L65 Harvester control (`8.21 + 0.80 = 9.01×`
        // vs observed `9.02×`) and 11 L61 Harvester fights (`(9.01 + 0.80 + 0.90) * 1.5 = 16.065×`
        // R3+ / `16.440×` R1–R2 vs observed `16.18×` / `16.63×`).
        3_677_857_189 => {
            let exact = ship_id == Some("uss_dauntless")
                && spec.sha256
                    == "22830a50b35e90eeec642aad87a3cbce3496e53688d764bbb5a3f6fb15053a8b"
                && spec.modifier_code == 10
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [83001, 27, 131, 83002]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseCritDamageBonus(value),
                Some(non_armada_hostile()),
            ))
        }
        // Titan-A Fortified (cond 242), Max Fortified (cond 241), and dual Cerritos+Fortified
        // (conds [242, 194]) native research seats, strictly gated on `support_gates`.
        // Live-verified 2026-11-28 across 6 U.S.S. Dauntless vs L65 Planet Harvester fights with
        // Max Fortification: crit chance 30% + 30% (Titan's Fortune) = 60% vs 57.8% observed;
        // R3+ crit mult 9.46 + 1.00 (Titan's Spear) + 0.25 (Fortify) = 10.71x vs 10.71x midpoint;
        // Titan Force +12% SHP vs hostiles verified to 5 digits in journal initial_ship_shps.
        // Titan's Fist (rid 1110389612): +base weapon damage while Fortified.
        1_045_432_573 => {
            let exact = support_gates.titan_fortify
                && spec.sha256
                    == "5abc153b745ce7fface5ddf6536120251cfb4eb5d80283c1cef55c1d813cf96d"
                && spec.modifier_code == 2
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [242]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(value),
                None,
            ))
        }
        // Clash of Titan (rid 3414721139): +base weapon damage vs Armadas while Fortified.
        444_897_346 => {
            let exact = support_gates.titan_fortify
                && spec.sha256
                    == "35026066579edf95b5404b0f4b3b7af40dc8bf170e18f0eb6d60b913beabc059"
                && spec.modifier_code == 2
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [242, 129]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(value),
                Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
            ))
        }
        // Vindicator Taunt research (conds 71001 = ship is The Vindicator, 71002 = Taunt active),
        // strictly gated on `ship_id == the_vindicator` and the `vindicator_taunt` support toggle.
        // Codes 71001/71002 are inferred from the research descriptions and the matching Dauntless
        // 83001/83002 pair; the values are not yet fight-verified. Damage and repair ranked values
        // apply raw (native op 3 convention, no /100). Rids: Taunt Damage 3236045502, vs Federation
        // 3386226439, vs Klingon 2690330521, vs Romulan 2184415371, vs Solo 3504357841, Taunt
        // Shield Mitigation 4096757820, Armada Shield Repair 2508137129, Ultimate Plating (cond 252
        // bound to Grade 6 solo armadas in non-station combat).
        3_978_421_159 => {
            let exact = ship_id == Some(crate::data::profile::VINDICATOR_SHIP_ID)
                && support_gates.vindicator_taunt
                && spec.sha256
                    == "70bc5615e4580a14d4de4c72608fd246eb2a8400f3f39e3183f39fc43a0e132d"
                && spec.modifier_code == 2
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [71001, 129, 71002]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(value),
                Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
            ))
        }
        3_059_116_659 | 1_233_558_635 | 186_378_507 => {
            let (expected_sha, faction_id) = match bid {
                3_059_116_659 => (
                    "c43f3b9bc71b195780634415cc461038dd421823a5ac6ed6668132d3eddf33fa",
                    2_064_723_306_i64,
                ),
                1_233_558_635 => (
                    "ecd2a5eda7339bba5d9fd78989c7fe375bc38dc646154d1b939e28c4fe9780e2",
                    4_153_667_145,
                ),
                _ => (
                    "83dfc6d567200fbd4c0a265c3c98d706c9f39988157bcc985f8fb678dc214fdd",
                    669_838_839,
                ),
            };
            let exact = ship_id == Some(crate::data::profile::VINDICATOR_SHIP_ID)
                && support_gates.vindicator_taunt
                && spec.sha256 == expected_sha
                && spec.modifier_code == 2
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [71001, 17, 129, 71002]
                && spec.attribute_fields == [8]
                && spec.faction_id == faction_id
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                    AbilityCondition::DefenderHullFactionIdIs(faction_id),
                ])),
            ))
        }
        1_351_338_859 => {
            let exact = ship_id == Some(crate::data::profile::VINDICATOR_SHIP_ID)
                && support_gates.vindicator_taunt
                && spec.sha256
                    == "ac147dc1e5301c8693862270ccc7f4b8af16b48f88aa48533cf742a5cd6677da"
                && spec.modifier_code == 2
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [71001, 208, 71002]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(value),
                Some(AbilityCondition::EngagementIncludes(EnemyType::SoloArmadas)),
            ))
        }
        4_181_985_846 => {
            let exact = ship_id == Some(crate::data::profile::VINDICATOR_SHIP_ID)
                && support_gates.vindicator_taunt
                && spec.sha256
                    == "2218c98e8e0c3b87587561db125995220ba90bd43acc6add288a1ec9f8ee54cf"
                && spec.modifier_code == 76
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [71001, 129, 71002]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::AttackerShieldMitigationBonus(value),
                Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
            ))
        }
        2_320_550_224 => {
            let exact = ship_id == Some(crate::data::profile::VINDICATOR_SHIP_ID)
                && support_gates.vindicator_taunt
                && spec.sha256
                    == "399556a7babcf6433097f825437283700ccfaf9ad51a4912dd1d24326575c875"
                && spec.modifier_code == 16
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 18
                && spec.condition_codes == [71001, 129, 71002]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::RoundStart,
                AbilityEffect::ShieldRegenMaxFraction(value),
                Some(AbilityCondition::DefenderShipTypeIs(ShipType::Armada)),
            ))
        }
        3_556_967_991 => {
            let exact = ship_id == Some(crate::data::profile::VINDICATOR_SHIP_ID)
                && support_gates.vindicator_taunt
                && spec.sha256
                    == "26446bbd4a1f4c2fd4d3b12b81de7dfd45e995f0567cc6ba5c0101ffecc8d347"
                && spec.modifier_code == 808
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [71001, 208, 252, 137, 71002]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::IsolyticDefenseBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::EngagementIncludes(EnemyType::SoloArmadas),
                    AbilityCondition::DefenderHullGradeIs(6),
                    AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                ])),
            ))
        }
        // Titan Force (rid 2448831923): +SHP vs Hostiles while Fortified.
        2_177_587_410 => {
            let exact = support_gates.titan_fortify
                && spec.sha256
                    == "21bd3933a19b0f25db71287edebd95ad4c65a15270c1b1f1fb833578aab744c3"
                && spec.modifier_code == 60
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [242, 27]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ShieldHpMultiplier(value),
                Some(AbilityCondition::DefenderIsNpcHostile),
            ))
        }
        // Titan Power (rid 3591450656): +SHP vs Players while Fortified.
        1_605_616_822 => {
            let exact = support_gates.titan_fortify
                && spec.sha256
                    == "b7ebd70c3cb4a49fe713e41c779341f0a77e767181c5e4803c1a32842feb1d88"
                && spec.modifier_code == 60
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [242, 28]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::ShieldHpMultiplier(value),
                Some(AbilityCondition::DefenderIsPlayerShip),
            ))
        }
        // Titan's Fortune (rid 1724539590): +Crit Chance while Fortified.
        2_819_655_580 => {
            let exact = support_gates.titan_fortify
                && spec.sha256
                    == "f280b1803921c1e012838e5f1b1f546d0f778a314ee8ca6d7f3da64e65c15af1"
                && spec.modifier_code == 9
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [242]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::CritChanceBonus(value),
                None,
            ))
        }
        // Titan's Spear (rid 122225579): +Crit Damage while Max Fortified.
        1_478_449_249 => {
            let exact = support_gates.titan_max_fortification
                && spec.sha256
                    == "08ee9d5ba246bf19aa605def3ce917f923461ce78f6ba5da9ba7447598f819cd"
                && spec.modifier_code == 10
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [241]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseCritDamageBonus(value),
                None,
            ))
        }
        // Dynamic Efficiency (rid 1231049311): +base weapon damage while Max Fortified.
        1_125_188_134 => {
            let exact = support_gates.titan_max_fortification
                && spec.sha256
                    == "e159a1fc2c6dd67e63e16d693b5386a2a9a9ae7ead2421450a81a2a42ba90ab4"
                && spec.modifier_code == 2
                && spec.operation_code == 3
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [241]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(value),
                None,
            ))
        }
        // Titan Wrecker (rid 1212216403): +Crit Damage while simultaneously Cerritos-supported and Fortified.
        2_226_262_548 => {
            let exact = support_gates.titan_fortify
                && support_gates.cerritos_support
                && spec.sha256
                    == "71f21adfed20986c892627e5d6f1337752efa0df0c94a64311dce3bc98424e77"
                && spec.modifier_code == 10
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [242, 194]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseCritDamageBonus(value),
                None,
            ))
        }
        // Swarm Crusher (rid 2332212262): +Crit Damage vs Swarm hostiles (`faction.id == 2489857622`).
        4_030_146_637 => {
            let exact = spec.sha256
                == "769ad7e4427339392577044bbcbd24d891dd9f30d8a25609fe9f83efb3247352"
                && spec.modifier_code == 10
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [17]
                && spec.attribute_fields == [8]
                && spec.faction_id == 2_489_857_622
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseCritDamageBonus(value),
                Some(AbilityCondition::DefenderHullFactionIdIs(2_489_857_622)),
            ))
        }
        // Merciless Outlaw (rid 2742656240): +Crit Damage on Stella vs Eclipse enemies (`faction.id == 1750120904`).
        1_624_645_617 => {
            let exact = ship_id == Some("stella")
                && spec.sha256
                    == "5d6d8f1168bc5c99de5aff0b3ddba4d30ca4dc182306d40daac3ac405f187f91"
                && spec.modifier_code == 10
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [17, 150]
                && spec.attribute_fields == [8]
                && spec.faction_id == 1_750_120_904
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseCritDamageBonus(value),
                Some(AbilityCondition::DefenderHullFactionIdIs(1_750_120_904)),
            ))
        }
        // Cybernetic Enhancements (rid 4114549617): +Crit Damage while supported by Cerritos.
        1_706_292_061 => {
            let exact = support_gates.cerritos_support
                && spec.sha256
                    == "846d75bd8194539a63af99a169b7faac241a31a847d758289e1a2a174ed40d96"
                && spec.modifier_code == 10
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [194]
                && spec.attribute_fields.is_empty()
                && spec.num_rounds == 0;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseCritDamageBonus(value),
                None,
            ))
        }
        // The Deepest Cut (rid 3660671385): +Crit Damage vs players for first 4 rounds.
        3_067_488_031 => {
            let exact = spec.sha256
                == "1a1bf3eb3aec29178b0bdce5758403265af33f8839e8951682042dce566ffb3b"
                && spec.modifier_code == 10
                && spec.operation_code == 1
                && spec.target_code == 1
                && spec.trigger_code == 25
                && spec.condition_codes == [28]
                && spec.attribute_fields == [2, 8]
                && spec.num_rounds == 4;
            exact.then_some((
                TimingWindow::CombatBegin,
                AbilityEffect::BaseCritDamageBonus(value),
                Some(AbilityCondition::And(vec![
                    AbilityCondition::DefenderIsPlayerShip,
                    AbilityCondition::RoundRange { min: 1, max: 4 },
                ])),
            ))
        }
        _ => None,
    }
}

/// Verified CombatStart enemy weapon-damage reduction research (`Defensive Tactics`,
/// rid `1914017763`, bid `2859405133`: `AllDamage` `MultiplySub` on `EnemyShip` vs
/// non-Armada hostiles, ranks 1–5 = `5%..30%`). Verified against 2026-11-26 live
/// captures (baseline `0.70×` hostile damage and PMC additive `1.00 - 0.30 - 0.66 = 0.04×`).
pub(crate) fn combat_start_opponent_weapon_damage_reduction_seats_from_catalog_for_group(
    catalog: &NativeConsumableBuffCatalog,
    expected_group: u32,
    imported: &[GlobalBuffEntry],
    now_unix_seconds: i64,
) -> Vec<CrewSeatContext> {
    const DEFENSIVE_TACTICS_BID: i64 = 2_859_405_133;
    const DEFENSIVE_TACTICS_SHA256: &str =
        "6e1756ede11a14a8785377fb806764ee7d99323a8798753ff85e32f85c8cc49d";
    const DEFENSIVE_TACTICS_RANKS: [f64; 6] = [0.05, 0.1, 0.15, 0.2, 0.3, 0.0];

    if catalog.schema_version != 1 || catalog.source_group != expected_group || expected_group != 66
    {
        return Vec::new();
    }
    active_highest_levels(imported, now_unix_seconds)
        .into_iter()
        .filter_map(|(bid, level)| {
            if bid != DEFENSIVE_TACTICS_BID {
                return None;
            }
            let spec = catalog.buffs.get(&bid)?;
            let exact = spec.sha256 == DEFENSIVE_TACTICS_SHA256
                && spec.modifier_code == 2
                && spec.operation_code == 4
                && spec.target_code == 6
                && spec.trigger_code == 25
                && spec.condition_codes == [27, 131]
                && spec.attribute_fields.is_empty()
                && spec.unknown_fields.is_empty()
                && spec.num_rounds == 0
                && spec.ranked_value_type == 0
                && spec.ranked_values == DEFENSIVE_TACTICS_RANKS
                && spec.ranked_value_count == 99
                && spec.ranked_chances == [1.0]
                && spec.ranked_chance_count == 99;
            if !exact {
                return None;
            }
            let rank = usize::try_from(level - 1).ok()?;
            if rank >= spec.ranked_value_count || rank >= spec.ranked_chance_count {
                return None;
            }
            let value = spec.ranked_values[rank.min(spec.ranked_values.len() - 1)];
            (value.is_finite() && value > 0.0).then(|| CrewSeatContext {
                seat: CrewSeat::Ship,
                ability: Ability {
                    name: format!("native_{expected_group}_{bid}"),
                    class: AbilityClass::ShipAbility,
                    timing: TimingWindow::CombatBegin,
                    boostable: false,
                    effect: AbilityEffect::OpponentWeaponDamageReduction {
                        reduction: value,
                        cumulative: false,
                    },
                    condition: Some(AbilityCondition::And(vec![
                        AbilityCondition::DefenderIsNpcHostile,
                        AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
                            ShipType::Armada,
                        ))),
                    ])),
                    weapon_scope: Default::default(),
                },
                boosted: false,
                officer_id: None,
                contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
            })
        })
        .collect()
}

fn combat_start_condition(
    spec: &NativeBuffSpec,
    source_group: u32,
    bid: i64,
    attacker_ship_class: Option<&str>,
) -> Option<Option<AbilityCondition>> {
    // The native condition enum does not expose condition 17's predicate.
    // This exact research row is separately bound by its frozen BuffSpec hash,
    // faction attribute, and Eclipse project/localization evidence. Keep this
    // exception narrower than the other condition-17/attribute-8 rows.
    if source_group == 66 && bid == 1238121830 {
        const ECLIPSE_RANKS: [f64; 11] = [0.5, 1.0, 1.6, 2.1, 2.8, 3.6, 4.4, 5.2, 6.0, 7.0, 0.0];
        let exact = spec.sha256
            == "4f04a8d92ca23d5966f461f6e9339ec8a403d14c8a755e617765750f8bce1013"
            && spec.modifier_code == 73
            && spec.operation_code == 3
            && spec.target_code == 1
            && spec.trigger_code == 25
            && spec.condition_codes == [17]
            && spec.attribute_fields == [8]
            && spec.unknown_fields.is_empty()
            && spec.num_rounds == 0
            && spec.faction_id == 1_750_120_904
            && spec.ranked_value_type == 0
            && spec.ranked_values == ECLIPSE_RANKS
            && spec.ranked_value_count == 99
            && spec.ranked_chances == [1.0]
            && spec.ranked_chance_count == 99;
        return exact.then_some(Some(AbilityCondition::DefenderHullFactionIdIs(
            1_750_120_904,
        )));
    }
    if spec.target_code != 1
        || spec.trigger_code != 25
        || spec.ranked_value_type != 0
        || spec.ranked_values.is_empty()
        || spec.ranked_values.len() > spec.ranked_value_count
        || spec.ranked_values.iter().any(|v| !v.is_finite())
        || spec.ranked_chances.is_empty()
        || spec.ranked_chances.len() > spec.ranked_chance_count
        || spec.ranked_chances.iter().any(|v| *v != 1.0)
        || !spec.attribute_fields.is_empty()
        || !spec.unknown_fields.is_empty()
    {
        return None;
    }
    let mut conditions = Vec::new();
    let mut seen = HashSet::new();
    let mut class_count = 0;
    for code in &spec.condition_codes {
        if !seen.insert(*code) {
            return None;
        }
        let condition = match code {
            0 => AbilityCondition::AttackerShipTypeIs(ShipType::Explorer),
            1 => AbilityCondition::AttackerShipTypeIs(ShipType::Interceptor),
            2 => AbilityCondition::AttackerShipTypeIs(ShipType::Battleship),
            3 => AbilityCondition::AttackerShipTypeIs(ShipType::Survey),
            // Sentinel is a native class but not a simulator ShipType. The
            // scenario hull class is fixed before combat, so retain its gate.
            116 => AbilityCondition::LiteralBool(attacker_ship_class == Some("sentinel")),
            27 => AbilityCondition::DefenderIsNpcHostile,
            // These three exact research IDs have independent native project
            // localization binding the selected condition to an enemy class.
            // The enum evaluator does not establish a general 4/5/6 meaning.
            4 if source_group == 66 && bid == 2708670536 => {
                AbilityCondition::DefenderShipTypeIs(ShipType::Explorer)
            }
            5 if source_group == 66 && bid == 266932754 => {
                AbilityCondition::DefenderShipTypeIs(ShipType::Interceptor)
            }
            6 if source_group == 66 && bid == 455315064 => {
                AbilityCondition::DefenderShipTypeIs(ShipType::Battleship)
            }
            131 => AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
                ShipType::Armada,
            ))),
            _ => return None,
        };
        if matches!(code, 0 | 1 | 2 | 3 | 116) {
            class_count += 1;
            if class_count > 1 {
                return None;
            }
        }
        conditions.push(condition);
    }
    Some(match conditions.len() {
        0 => None,
        1 => Some(conditions.remove(0)),
        _ => Some(AbilityCondition::And(conditions)),
    })
}

fn active_highest_levels(
    imported: &[GlobalBuffEntry],
    now_unix_seconds: i64,
) -> BTreeMap<i64, i64> {
    // Sync ingress stores one row per bid; duplicate inputs still select the
    // highest nonexpired current level deterministically.
    let mut levels = BTreeMap::new();
    for buff in imported.iter().filter(|buff| {
        buff.bid > 0
            && buff.level > 0
            && buff
                .expiry_time
                .is_none_or(|expiry| expiry > now_unix_seconds)
    }) {
        levels
            .entry(buff.bid)
            .and_modify(|level: &mut i64| *level = (*level).max(buff.level))
            .or_insert(buff.level);
    }
    levels
}

/// Native launch HP/defense percentages gated on the resolved owner's hull, minimum
/// grade or faction. These predicates are disjoint from the class/Syndicate
/// setup route, so a row cannot enter both pools. Active BID membership selects
/// the source once; project ownership and building levels never add another copy.
pub(crate) fn ship_gated_setup_bonuses_for_imported_buffs(
    imported: &[GlobalBuffEntry],
    ship_grade: Option<u32>,
    owner_faction: Option<&str>,
    ship_id: &str,
    ship_class: Option<&str>,
    now_unix_seconds: i64,
) -> HashMap<String, f64> {
    ship_gated_setup_bonuses_from_catalogs(
        &[
            embedded_catalog(),
            crate::data::native_building_buffs::embedded_catalog(),
            crate::data::native_research_buffs::embedded_catalog(),
        ],
        imported,
        ship_grade,
        owner_faction,
        ship_id,
        ship_class,
        now_unix_seconds,
    )
}

fn ship_gated_setup_bonuses_from_catalogs(
    catalogs: &[&NativeConsumableBuffCatalog],
    imported: &[GlobalBuffEntry],
    ship_grade: Option<u32>,
    owner_faction: Option<&str>,
    ship_id: &str,
    ship_class: Option<&str>,
    now_unix_seconds: i64,
) -> HashMap<String, f64> {
    let owner = owner_faction.map(|s| s.trim().to_ascii_lowercase());
    let mut out = HashMap::new();
    for (bid, level) in active_highest_levels(imported, now_unix_seconds) {
        let mut sources = catalogs.iter().filter_map(|catalog| {
            (catalog.schema_version == 1 && matches!(catalog.source_group, 66 | 68 | 116))
                .then(|| catalog.buffs.get(&bid))
                .flatten()
        });
        let Some(spec) = sources.next() else { continue };
        // An ambiguous source-group collision is not evidence for two bonuses.
        if sources.next().is_some() {
            continue;
        }
        let rank = usize::try_from(level - 1).unwrap_or(usize::MAX);
        let is_surge_crit_damage = spec.modifier_code == 10 && spec.operation_code == 1;
        // Faction-gated setup Isolytic Damage (Baleful Tactics 613511856 [124] Fed,
        // Tan Qalanq's Edge 4206468573 [125] Rom, De-lak DOH! 369533179 [126] Klg).
        // Live-verified on T12 L60 Enterprise-D (`INITIATOR stats["707"] = 2.71 = 1 + 1.41 + 0.30`).
        let is_faction_isolytic_damage = spec.modifier_code == 707 && spec.operation_code == 1;
        let is_op3_setup_modifier = matches!(
            spec.modifier_code,
            2 | 6 | 7 | 8 | 11 | 12 | 13 | 60 | 61 | 73
        ) && spec.operation_code == 3;
        if (!is_surge_crit_damage && !is_faction_isolytic_damage && !is_op3_setup_modifier)
            || spec.target_code != 1
            || spec.trigger_code != 24
            || spec.num_rounds != 0
            || spec.ranked_value_type != 0
            || spec.ranked_values.is_empty()
            || spec.ranked_values.len() > spec.ranked_value_count
            || rank >= spec.ranked_value_count
            || spec.ranked_values.iter().any(|v| !v.is_finite())
            || spec.ranked_chances.is_empty()
            || spec.ranked_chances.len() > spec.ranked_chance_count
            || rank >= spec.ranked_chance_count
            || spec.ranked_chances.iter().any(|v| *v != 1.0)
            || !spec.attribute_fields.is_empty()
            || !spec.unknown_fields.is_empty()
        {
            continue;
        }
        // Native BuffCondition.Values: Grade4/5/6 retain the minimum-grade
        // interpretation independently reviewed for Direct Hit / Surge. Owner faction
        // and class predicates are separate from the opponent's class/faction.
        let matches_scope = if is_surge_crit_damage {
            spec.condition_codes.as_slice() == [251] && ship_grade.is_some_and(|grade| grade >= 6)
        } else if is_faction_isolytic_damage {
            match spec.condition_codes.as_slice() {
                [124] => owner.as_deref() == Some("federation"),
                [125] => owner.as_deref() == Some("romulan"),
                [126] => owner.as_deref() == Some("klingon"),
                _ => false,
            }
        } else {
            match spec.condition_codes.as_slice() {
                [123] => ship_grade.is_some_and(|grade| grade >= 4),
                [176] => ship_grade.is_some_and(|grade| grade >= 5),
                [124] => owner.as_deref() == Some("federation"),
                [125] => owner.as_deref() == Some("romulan"),
                [126] => owner.as_deref() == Some("klingon"),
                [240] => matches!(owner.as_deref(), Some("federation" | "klingon" | "romulan")),
                [217] => ship_id == "uss_enterprise_d",
                [83001] => ship_id == "uss_dauntless",
                [71001] => ship_id == crate::data::profile::VINDICATOR_SHIP_ID,
                [class @ (0..=3), 123] => {
                    ship_grade.is_some_and(|grade| grade >= 4)
                        && ship_class
                            == Some(match class {
                                0 => "explorer",
                                1 => "interceptor",
                                2 => "battleship",
                                _ => "survey",
                            })
                }
                _ => false,
            }
        };
        if matches_scope {
            let stats: &[&str] = match spec.modifier_code {
                2 => &["weapon_damage"],
                6 => &["accuracy"],
                7 => &["armor_piercing"],
                8 => &["shield_piercing"],
                10 => &["crit_damage_flat"],
                61 => &["hull_hp"],
                60 => &["shield_hp"],
                11 => &["dodge"],
                12 => &["armor"],
                13 => &["shield_deflection"],
                73 => &["armor", "shield_deflection", "dodge"],
                707 => &["isolytic_damage"],
                _ => unreachable!(),
            };
            let value = spec.ranked_values[rank.min(spec.ranked_values.len() - 1)];
            for stat in stats {
                *out.entry((*stat).to_owned()).or_insert(0.0) += value;
            }
        }
    }
    out
}

/// Explicit-catalog variant for validation and future runtime data reloads.
pub fn bonuses_from_catalog(
    catalog: &NativeConsumableBuffCatalog,
    imported: &[GlobalBuffEntry],
    attacker_ship_class: Option<&str>,
    now_unix_seconds: i64,
) -> HashMap<String, f64> {
    bonuses_from_catalog_for_group(
        catalog,
        116,
        imported,
        attacker_ship_class,
        None,
        now_unix_seconds,
    )
}

pub(crate) fn bonuses_from_catalog_for_group(
    catalog: &NativeConsumableBuffCatalog,
    expected_group: u32,
    imported: &[GlobalBuffEntry],
    attacker_ship_class: Option<&str>,
    syndicate_level: Option<u32>,
    now_unix_seconds: i64,
) -> HashMap<String, f64> {
    bonuses_from_catalog_for_ship(
        catalog,
        expected_group,
        imported,
        attacker_ship_class,
        syndicate_level,
        None,
        now_unix_seconds,
    )
}

pub(crate) fn bonuses_from_catalog_for_ship(
    catalog: &NativeConsumableBuffCatalog,
    expected_group: u32,
    imported: &[GlobalBuffEntry],
    attacker_ship_class: Option<&str>,
    syndicate_level: Option<u32>,
    ship_grade: Option<u32>,
    now_unix_seconds: i64,
) -> HashMap<String, f64> {
    let mut out = HashMap::new();
    if catalog.schema_version != 1 || catalog.source_group != expected_group {
        return out;
    }
    for (bid, level) in active_highest_levels(imported, now_unix_seconds) {
        let Some(spec) = catalog.buffs.get(&bid) else {
            continue;
        };
        let stats = if matches!(spec.modifier_code, 56..=59) {
            supported_officer_stat_sources(spec, expected_group == 66)
        } else if matches!(expected_group, 66 | 116) && matches!(spec.modifier_code, 6 | 7 | 8 | 74)
        {
            supported_launch_piercing_sources(spec, attacker_ship_class, ship_grade)
        } else {
            supported_stats_with_syndicate(
                spec,
                attacker_ship_class,
                syndicate_level,
                expected_group == 68,
            )
        };
        let Some(stats) = stats else {
            continue;
        };
        let rank = usize::try_from(level - 1).unwrap_or(usize::MAX);
        let value = spec.ranked_values[rank.min(spec.ranked_values.len() - 1)];
        if value != 0.0 {
            for stat in stats {
                *out.entry((*stat).to_owned()).or_insert(0.0) += value;
            }
        }
    }
    out
}

/// Deterministic launch multipliers on officer base stats. Research's native
/// selector binds Captain to slot 0, Bridge to slots 0/1/2, and BelowDeck to
/// every other crewed officer. Global/building inventories establish target 5.
fn supported_officer_stat_sources(
    spec: &NativeBuffSpec,
    allow_seat_scopes: bool,
) -> Option<&'static [&'static str]> {
    if spec.operation_code != 3
        || spec.trigger_code != 24
        || spec.num_rounds != 0
        || !spec.condition_codes.is_empty()
        || !spec.attribute_fields.is_empty()
        || !spec.unknown_fields.is_empty()
        || spec.ranked_value_type != 0
        || spec.ranked_values.is_empty()
        || spec.ranked_values.len() > spec.ranked_value_count
        || spec.ranked_values.iter().any(|value| !value.is_finite())
        || spec.ranked_chances.is_empty()
        || spec.ranked_chances.len() > spec.ranked_chance_count
        || spec.ranked_chances.iter().any(|chance| *chance != 1.0)
        || (spec.target_code != 5 && !allow_seat_scopes)
    {
        return None;
    }
    match (spec.target_code, spec.modifier_code) {
        (5, 56) => Some(&["officer_attack"]),
        (5, 57) => Some(&["officer_defense"]),
        (5, 58) => Some(&["officer_health"]),
        (5, 59) => Some(&["officer_attack", "officer_defense", "officer_health"]),
        (3, 56) => Some(&["officer_attack_captain"]),
        (3, 57) => Some(&["officer_defense_captain"]),
        (3, 58) => Some(&["officer_health_captain"]),
        (3, 59) => Some(&[
            "officer_attack_captain",
            "officer_defense_captain",
            "officer_health_captain",
        ]),
        (4, 56) => Some(&["officer_attack_bridge"]),
        (4, 57) => Some(&["officer_defense_bridge"]),
        (4, 58) => Some(&["officer_health_bridge"]),
        (4, 59) => Some(&[
            "officer_attack_bridge",
            "officer_defense_bridge",
            "officer_health_bridge",
        ]),
        (11, 56) => Some(&["officer_attack_below_decks"]),
        (11, 57) => Some(&["officer_defense_below_decks"]),
        (11, 58) => Some(&["officer_health_below_decks"]),
        (11, 59) => Some(&[
            "officer_attack_below_decks",
            "officer_defense_below_decks",
            "officer_health_below_decks",
        ]),
        _ => None,
    }
}

/// Reviewed research/global launch piercing families, distinct from damage-through
/// pierce and officer stats. Native source group does not change the stat's units.
fn supported_launch_piercing_sources(
    spec: &NativeBuffSpec,
    ship_class: Option<&str>,
    ship_grade: Option<u32>,
) -> Option<&'static [&'static str]> {
    if spec.operation_code != 3
        || spec.trigger_code != 24
        || spec.num_rounds != 0
        || spec.ranked_value_type != 0
        || spec.ranked_values.is_empty()
        || spec.ranked_values.len() > spec.ranked_value_count
        || spec.ranked_values.iter().any(|v| !v.is_finite())
        || spec.ranked_chances.is_empty()
        || spec.ranked_chances.len() > spec.ranked_chance_count
        || spec.ranked_chances.iter().any(|v| *v != 1.0)
        || !spec.attribute_fields.is_empty()
        || !spec.unknown_fields.is_empty()
    {
        return None;
    }
    if spec.target_code != 1 {
        return None;
    }
    let matches_scope = match spec.condition_codes.as_slice() {
        [] => true,
        [0] => ship_class == Some("explorer"),
        [1] => ship_class == Some("interceptor"),
        [2] => ship_class == Some("battleship"),
        [3] => ship_class == Some("survey"),
        [116] => ship_class == Some("sentinel"),
        [123] if spec.modifier_code == 74 => ship_grade.is_some_and(|grade| grade >= 4),
        _ => false,
    };
    if !matches_scope {
        return None;
    }
    match spec.modifier_code {
        6 => Some(&["accuracy"]),
        7 => Some(&["armor_piercing"]),
        8 => Some(&["shield_piercing"]),
        74 => Some(&["accuracy", "armor_piercing", "shield_piercing"]),
        _ => None,
    }
}

#[cfg(test)]
fn supported_stats(
    spec: &NativeBuffSpec,
    ship_class: Option<&str>,
) -> Option<&'static [&'static str]> {
    supported_stats_with_syndicate(spec, ship_class, None, false)
}

fn supported_stats_with_syndicate(
    spec: &NativeBuffSpec,
    ship_class: Option<&str>,
    syndicate_level: Option<u32>,
    allow_syndicate: bool,
) -> Option<&'static [&'static str]> {
    if spec.target_code != 1
        || !matches!(spec.trigger_code, 24 | 25)
        || spec.ranked_value_type != 0
        || spec.ranked_values.is_empty()
        || spec.ranked_values.len() > spec.ranked_value_count
        || spec.ranked_values.iter().any(|v| !v.is_finite())
        || spec.ranked_chances.is_empty()
        || spec.ranked_chances.len() > spec.ranked_chance_count
        || spec.ranked_chances.iter().any(|v| *v != 1.0)
        || !spec.attribute_fields.is_empty()
        || !spec.unknown_fields.is_empty()
    {
        return None;
    }
    let required_class = match spec.condition_codes.as_slice() {
        [] => None,
        [0] => Some("explorer"),
        [1] => Some("interceptor"),
        [2] => Some("battleship"),
        [3] => Some("survey"),
        [116] => Some("sentinel"),
        [code @ 203..=205] if allow_syndicate => {
            let minimum = match code {
                203 => 30,
                204 => 33,
                _ => 35,
            };
            if syndicate_level.is_none_or(|level| level < minimum) {
                return None;
            }
            None
        }
        _ => return None,
    };
    if required_class.is_some() && required_class != ship_class {
        return None;
    }
    // All values are native doubles. ADD is absolute HP or a direct addition to
    // critical/isolytic baselines; MULT is the additive percentage pool. The
    // new defense families are limited to proven launch-time effects.
    if matches!(spec.modifier_code, 11 | 12 | 13 | 73) && spec.trigger_code != 24 {
        return None;
    }
    match (spec.modifier_code, spec.operation_code) {
        (61, 1) => Some(&["hull_hp_flat"]),
        (60, 1) => Some(&["shield_hp_flat"]),
        (61, 3) => Some(&["hull_hp"]),
        (60, 3) => Some(&["shield_hp"]),
        (2, 3) => Some(&["weapon_damage"]),
        (9, 1) => Some(&["crit_chance"]),
        (10, 1) => Some(&["crit_damage_flat"]),
        // Native ModIsolyticDamage707 ADD enters the baseline pool. MULT is a
        // separate downstream cascade and cannot be flattened into this key.
        (707, 1) => Some(&["isolytic_damage"]),
        // Native ModIsolyticDefense808 ADD enters the defense baseline pool.
        (808, 1) => Some(&["isolytic_defense"]),
        (11, 3) => Some(&["dodge"]),
        (12, 3) => Some(&["armor"]),
        (13, 3) => Some(&["shield_deflection"]),
        (73, 3) => Some(&["armor", "shield_deflection", "dodge"]),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::{CombatContext, EnemyTypes, OpponentFactionTag};
    use std::sync::Arc;

    fn entry(bid: i64, level: i64, expiry_time: Option<i64>) -> GlobalBuffEntry {
        GlobalBuffEntry {
            bid,
            level,
            expiry_time,
        }
    }

    fn spec() -> NativeBuffSpec {
        NativeBuffSpec {
            sha256: String::new(),
            modifier_code: 61,
            operation_code: 3,
            target_code: 1,
            trigger_code: 24,
            faction_id: -1,
            num_rounds: 0,
            condition_codes: vec![],
            attribute_fields: vec![],
            unknown_fields: vec![],
            ranked_value_type: 0,
            ranked_values: vec![0.5, 5.0, 0.0],
            ranked_value_count: 3,
            ranked_chances: vec![1.0],
            ranked_chance_count: 3,
        }
    }

    fn catalog(rows: Vec<(i64, NativeBuffSpec)>) -> NativeConsumableBuffCatalog {
        NativeConsumableBuffCatalog {
            schema_version: 1,
            source_group: 116,
            buffs: rows.into_iter().collect(),
        }
    }

    #[test]
    fn native_launch_hp_uses_resolved_minimum_grade_owner_and_hull_gates() {
        for (condition, grade, faction, hull, applies) in [
            (123, Some(4), None, "unknown", true),
            (123, Some(5), None, "unknown", true),
            (123, Some(3), None, "unknown", false),
            (123, None, None, "unknown", false),
            (176, Some(5), None, "unknown", true),
            (176, Some(4), None, "unknown", false),
            (124, None, Some(" FEDERATION "), "unknown", true),
            (124, None, Some("romulan"), "unknown", false),
            (125, None, Some("romulan"), "unknown", true),
            (125, None, Some("klingon"), "unknown", false),
            (126, None, Some("klingon"), "unknown", true),
            (126, None, Some("romulan"), "unknown", false),
            (240, None, Some("federation"), "unknown", true),
            (240, None, Some("klingon"), "unknown", true),
            (240, None, Some("romulan"), "unknown", true),
            (240, None, Some("independent"), "unknown", false),
            (240, None, None, "unknown", false),
            (217, None, None, "uss_enterprise_d", true),
            (217, None, None, "uss_enterprise", false),
            (83001, None, None, "uss_dauntless", true),
            (83001, None, None, "uss_reliant", false),
            (71001, None, None, "the_vindicator", true),
            (71001, None, None, "uss_dauntless", false),
        ] {
            let mut row = spec();
            row.condition_codes = vec![condition];
            let c = catalog(vec![(1, row)]);
            let out = ship_gated_setup_bonuses_from_catalogs(
                &[&c],
                &[entry(1, 2, None)],
                grade,
                faction,
                hull,
                None,
                100,
            );
            assert_eq!(
                out.get("hull_hp").copied(),
                applies.then_some(5.0),
                "condition {condition}"
            );
        }
    }

    #[test]
    fn native_launch_defense_preserves_axis_grade_owner_and_class_conjunctions() {
        for (modifier, expected) in [
            (11, vec!["dodge"]),
            (12, vec!["armor"]),
            (13, vec!["shield_deflection"]),
            (73, vec!["armor", "shield_deflection", "dodge"]),
        ] {
            let mut row = spec();
            row.modifier_code = modifier;
            row.condition_codes = vec![0, 123];
            let c = catalog(vec![(1, row)]);
            for (grade, class, applies) in [
                (Some(4), Some("explorer"), true),
                (Some(5), Some("explorer"), true),
                (Some(3), Some("explorer"), false),
                (None, Some("explorer"), false),
                (Some(5), Some("battleship"), false),
                (Some(5), None, false),
            ] {
                let out = ship_gated_setup_bonuses_from_catalogs(
                    &[&c],
                    &[entry(1, 2, None)],
                    grade,
                    Some("federation"),
                    "fixture",
                    class,
                    100,
                );
                assert_eq!(out.len(), if applies { expected.len() } else { 0 });
                if applies {
                    for axis in &expected {
                        assert_eq!(out[*axis], 5.0);
                    }
                }
            }
            assert!(
                bonuses_from_catalog(&c, &[entry(1, 2, None)], Some("explorer"), 100).is_empty(),
                "classANDgrade sources must not also enter the ordinary setup route"
            );
        }
        let mut fed = spec();
        fed.modifier_code = 73;
        fed.condition_codes = vec![124];
        let c = catalog(vec![(1, fed)]);
        assert_eq!(
            ship_gated_setup_bonuses_from_catalogs(
                &[&c],
                &[entry(1, 2, None)],
                Some(5),
                Some("federation"),
                "fixture",
                Some("explorer"),
                100
            )
            .len(),
            3
        );
        assert!(ship_gated_setup_bonuses_from_catalogs(
            &[&c],
            &[entry(1, 2, None)],
            Some(5),
            Some("klingon"),
            "fixture",
            Some("explorer"),
            100
        )
        .is_empty());
    }

    #[test]
    fn native_launch_defense_real_grade_and_federation_rows_retain_source_fractions() {
        let rows = [
            entry(1_019_365_535, 6, None),
            entry(3_249_974_457, 10, None),
            entry(2_880_082_268, 10, None),
            entry(1_728_837_131, 10, None),
            entry(2_580_220_592, 10, None),
            entry(1_024_053_940, 10, None),
        ];
        let out = ship_gated_setup_bonuses_for_imported_buffs(
            &rows,
            Some(5),
            Some("federation"),
            "uss_enterprise_d",
            Some("explorer"),
            100,
        );
        assert_eq!(out.len(), 3);
        assert!((out["armor"] - 3.65).abs() < 1e-12);
        assert!((out["dodge"] - 3.65).abs() < 1e-12);
        assert!((out["shield_deflection"] - 6.55).abs() < 1e-12);
    }

    #[test]
    fn native_launch_hp_deduplicates_active_ids_and_preserves_other_setup_families() {
        let ordinary = spec();
        let mut gated = spec();
        gated.modifier_code = 60;
        gated.condition_codes = vec![123];
        let c = catalog(vec![(1, ordinary), (2, gated)]);
        let imported = [
            entry(1, 1, None),
            entry(2, 1, None),
            entry(2, 2, None),
            entry(2, 3, Some(99)),
        ];
        let ordinary = bonuses_from_catalog(&c, &imported, Some("explorer"), 100);
        assert_eq!(ordinary.get("hull_hp"), Some(&0.5));
        assert!(!ordinary.contains_key("shield_hp"));
        let gated = ship_gated_setup_bonuses_from_catalogs(
            &[&c],
            &imported,
            Some(5),
            Some("federation"),
            "uss_enterprise_d",
            None,
            100,
        );
        assert_eq!(gated.len(), 1);
        assert_eq!(gated.get("shield_hp"), Some(&5.0));
        // A collision between catalog source groups is ambiguous, not additive.
        assert!(ship_gated_setup_bonuses_from_catalogs(
            &[&c, &c],
            &imported,
            Some(5),
            Some("federation"),
            "uss_enterprise_d",
            None,
            100,
        )
        .is_empty());
    }

    #[test]
    fn native_launch_hp_keeps_unknown_timing_attributes_and_ranks_quarantined() {
        for variant in 0..9 {
            let mut row = spec();
            row.condition_codes = vec![123];
            match variant {
                0 => row.trigger_code = 25,
                1 => row.condition_codes.push(999),
                2 => row.target_code = 6,
                3 => row.operation_code = 5,
                4 => row.attribute_fields.push(8),
                5 => row.unknown_fields.push(99),
                6 => row.num_rounds = 1,
                7 => row.ranked_chances = vec![0.5],
                _ => row.ranked_value_count = 1,
            }
            let c = catalog(vec![(1, row)]);
            assert!(
                ship_gated_setup_bonuses_from_catalogs(
                    &[&c],
                    &[entry(1, 2, None)],
                    Some(5),
                    Some("federation"),
                    "uss_enterprise_d",
                    None,
                    100,
                )
                .is_empty(),
                "variant {variant}"
            );
        }
    }

    #[test]
    fn combat_start_piercing_is_a_gated_additive_three_axis_pool() {
        let imported = [
            entry(1_404_701_608, 1, None),
            entry(1_404_701_608, 61, None),
        ];
        let out = combat_start_piercing_bonuses_for_imported_buffs(&imported, true, 100);
        assert_eq!(out.len(), 3);
        for key in ["accuracy", "armor_piercing", "shield_piercing"] {
            assert!((out[key] - 0.1).abs() < 1e-12);
        }
        assert!(!out.contains_key("pierce"));
        assert!(
            combat_start_piercing_bonuses_for_imported_buffs(&imported, false, 100).is_empty(),
            "players, Armadas and unresolved opponents fail the setup gate"
        );
        for class in ["explorer", "interceptor", "battleship", "survey"] {
            let mut profile = crate::data::profile::PlayerProfile::default();
            profile.bonuses.extend(bonuses_for_imported_buffs(
                &[entry(1_333_781_883, 61, None)],
                Some(class),
                100,
            ));
            for (key, value) in &out {
                *profile.bonuses.entry(key.clone()).or_default() += value;
            }
            let mut raw = crate::combat::AttackerStats {
                accuracy: 100.0,
                armor_piercing: 200.0,
                shield_piercing: 300.0,
            };
            crate::data::profile::apply_profile_piercing_to_attacker_stats(
                &mut raw, &profile, None,
            );
            assert!((raw.accuracy - 150.0).abs() < 1e-12);
            assert!((raw.armor_piercing - 300.0).abs() < 1e-12);
            assert!((raw.shield_piercing - 450.0).abs() < 1e-12);
        }
        assert!(
            bonuses_for_imported_buffs(&imported, Some("explorer"), 100).is_empty(),
            "conditional CombatStart sources never become unconditional launch buffs"
        );
    }

    #[test]
    fn combat_start_piercing_preserves_rank_expiry_and_all_nine_verified_rows() {
        let mut row = spec();
        row.modifier_code = 74;
        row.trigger_code = 25;
        row.condition_codes = vec![27, 131];
        row.ranked_values = vec![0.1, 0.2, 0.0];
        let c = catalog(vec![(1, row)]);
        let out = combat_start_piercing_bonuses_from_catalog(
            &c,
            &[entry(1, 1, None), entry(1, 2, None), entry(1, 3, Some(100))],
            true,
            100,
        );
        assert_eq!(out["accuracy"], 0.2);
        for imported in [
            vec![entry(1, 0, None)],
            vec![entry(1, 4, None)],
            vec![entry(1, 2, Some(100))],
        ] {
            assert!(
                combat_start_piercing_bonuses_from_catalog(&c, &imported, true, 100).is_empty()
            );
        }
        let rows: Vec<_> = [
            1277497908, 1404701608, 1610041024, 2363932725, 2886123067, 3504434200, 3714771770,
            3885426739, 3888142903,
        ]
        .into_iter()
        .map(|id| entry(id, 61, None))
        .collect();
        let total = combat_start_piercing_bonuses_for_imported_buffs(&rows, true, 100);
        for axis in ["accuracy", "armor_piercing", "shield_piercing"] {
            assert!((total[axis] - 3.0).abs() < 1e-12);
        }
    }

    #[test]
    fn combat_start_piercing_rejects_changed_native_gates_and_units() {
        let mut base = spec();
        base.modifier_code = 74;
        base.trigger_code = 25;
        base.condition_codes = vec![27, 131];
        let mut mutants = vec![base.clone(); 14];
        mutants[0].modifier_code = 7;
        mutants[1].operation_code = 1;
        mutants[2].trigger_code = 24;
        mutants[3].target_code = 5;
        mutants[4].num_rounds = 1;
        mutants[5].ranked_chances = vec![0.5];
        mutants[6].attribute_fields = vec![8];
        mutants[7].unknown_fields = vec![99];
        mutants[8].condition_codes = vec![27];
        mutants[9].condition_codes = vec![27, 131, 246];
        mutants[10].ranked_value_type = 1;
        mutants[11].ranked_values = vec![f64::INFINITY];
        mutants[12].ranked_chances.clear();
        mutants[13].ranked_chance_count = 0;
        for row in mutants {
            let c = catalog(vec![(1, row)]);
            assert!(combat_start_piercing_bonuses_from_catalog(
                &c,
                &[entry(1, 1, None)],
                true,
                100
            )
            .is_empty());
        }
    }

    #[test]
    fn exact_stella_archive_apex_uses_owner_hull_and_eclipse_armada_scope() {
        let imported = [
            entry(3_061_559_261, 1, None),
            entry(3_061_559_261, 99, None),
        ];
        let seats =
            combat_start_apex_seats_for_imported_buffs(&imported, Some("stella"), false, 100);
        assert_eq!(seats.len(), 1, "one active BID contributes once");
        assert_eq!(
            seats[0].ability.effect,
            AbilityEffect::ApexBarrierBonus(100.0)
        );
        assert_eq!(seats[0].ability.timing, TimingWindow::CombatBegin);
        assert!(!seats[0].ability.boostable);
        assert!(!seats[0].boosted);
        let condition = seats[0].ability.condition.as_ref().unwrap();
        let mut ctx = combat_context();
        ctx.defender_hull_faction_id = 1_750_120_904;
        ctx.defender_ship_type = ShipType::Armada;
        assert!(condition.evaluate(&ctx));
        // Owner scope was evaluated by the compiler, not by attacker-relative runtime context.
        ctx.attacker_ship_id = Arc::from("different_combat_loop_role");
        assert!(condition.evaluate(&ctx));
        ctx.defender_ship_type = ShipType::Battleship;
        assert!(!condition.evaluate(&ctx));
        ctx.defender_ship_type = ShipType::Armada;
        ctx.defender_hull_faction_id = 99;
        assert!(!condition.evaluate(&ctx));
        for owner in [None, Some("realta"), Some("monaveen")] {
            assert!(
                combat_start_apex_seats_for_imported_buffs(&imported, owner, false, 100).is_empty()
            );
        }
        assert!(
            combat_start_apex_seats_for_imported_buffs(&imported, Some("stella"), true, 100)
                .is_empty()
        );
        for level in [0, -1, 100] {
            assert!(combat_start_apex_seats_for_imported_buffs(
                &[entry(3_061_559_261, level, None)],
                Some("stella"),
                false,
                100
            )
            .is_empty());
        }
        assert!(combat_start_apex_seats_for_imported_buffs(
            &[entry(3_061_559_261, 1, Some(100))],
            Some("stella"),
            false,
            100
        )
        .is_empty());
        assert!(
            bonuses_for_imported_buffs(&imported, Some("battleship"), 100).is_empty(),
            "Apex must not also enter launch pools"
        );
    }

    #[test]
    fn exact_stella_archive_apex_rejects_changed_predicates_hash_rank_or_units() {
        let base = embedded_catalog().buffs[&3_061_559_261].clone();
        let mut mutants = vec![base.clone(); 14];
        mutants[0].sha256 = "unverified".into();
        mutants[1].condition_codes = vec![129, 150];
        mutants[2].faction_id = 99;
        mutants[3].attribute_fields = vec![];
        mutants[4].num_rounds = 1;
        mutants[5].unknown_fields = vec![99];
        mutants[6].operation_code = 3;
        mutants[7].target_code = 2;
        mutants[8].trigger_code = 24;
        mutants[9].ranked_value_type = 1;
        mutants[10].ranked_chances = vec![0.5];
        mutants[11].ranked_values = vec![0.1];
        mutants[12].ranked_value_count = 98;
        mutants[13].ranked_chance_count = 98;
        for row in mutants {
            let c = catalog(vec![(3_061_559_261, row)]);
            assert!(combat_start_apex_seats_from_catalog(
                &c,
                &[entry(3_061_559_261, 1, None)],
                Some("stella"),
                false,
                100
            )
            .is_empty());
        }
        let c = catalog(vec![(999, base)]);
        assert!(combat_start_apex_seats_from_catalog(
            &c,
            &[entry(999, 1, None)],
            Some("stella"),
            false,
            100
        )
        .is_empty());
        // Unbound Stella Eclipse rows (1434397842, 69592781) and unknown-condition Group 116
        // Apex rows (1542409263 cond 170, 2926959017 cond 59) do not inherit Stella's binding.
        for bid in [1_434_397_842, 69_592_781, 1_542_409_263, 2_926_959_017] {
            assert!(
                combat_start_apex_seats_for_imported_buffs(
                    &[entry(bid, 1, None)],
                    Some("stella"),
                    false,
                    100
                )
                .is_empty(),
                "other source identities do not inherit this exact binding (bid={bid})"
            );
        }
    }

    #[test]
    fn global_launch_piercing_maps_fractional_axes_without_damage_through_pierce() {
        let rows = [(6, 0.1), (7, 0.2), (8, 0.3), (74, 0.5)]
            .into_iter()
            .map(|(code, value)| {
                let mut row = spec();
                row.modifier_code = code;
                row.ranked_values = vec![value];
                (code, row)
            })
            .collect();
        let c = catalog(rows);
        let imported: Vec<_> = [6, 7, 8, 74]
            .into_iter()
            .map(|id| entry(id, 1, None))
            .collect();
        let out = bonuses_from_catalog(&c, &imported, None, 100);
        assert_eq!(out.len(), 3);
        assert!((out["accuracy"] - 0.6).abs() < 1e-12);
        assert!((out["armor_piercing"] - 0.7).abs() < 1e-12);
        assert!((out["shield_piercing"] - 0.8).abs() < 1e-12);
        assert!(!out.contains_key("pierce"));
    }

    #[test]
    fn global_launch_piercing_preserves_class_grade_rank_and_expiry_gates() {
        let mut row = spec();
        row.modifier_code = 74;
        row.condition_codes = vec![0];
        let mut graded = row.clone();
        graded.condition_codes = vec![123];
        let c = catalog(vec![(1, row), (2, graded)]);
        let imported = [entry(1, 1, None), entry(1, 2, None), entry(1, 3, Some(100))];
        for class in [None, Some("battleship"), Some("unknown")] {
            assert!(bonuses_from_catalog(&c, &imported, class, 100).is_empty());
        }
        let out = bonuses_from_catalog(&c, &imported, Some("explorer"), 100);
        assert_eq!(
            out["accuracy"], 5.0,
            "highest live one-based rank is applied once"
        );
        assert!(
            bonuses_from_catalog(&c, &[entry(1, 2, Some(100))], Some("explorer"), 100).is_empty()
        );
        for grade in [None, Some(3)] {
            assert!(bonuses_from_catalog_for_ship(
                &c,
                116,
                &[entry(2, 2, None)],
                None,
                None,
                grade,
                100
            )
            .is_empty());
        }
        let out =
            bonuses_from_catalog_for_ship(&c, 116, &[entry(2, 2, None)], None, None, Some(4), 100);
        assert_eq!(out["shield_piercing"], 5.0);
        assert!(
            bonuses_from_catalog(&c, &[entry(2, 2, None)], None, 100).is_empty(),
            "unknown grade cannot turn a minimum-grade source into an unconditional buff"
        );
    }

    #[test]
    fn global_launch_piercing_rejects_combat_start_and_unverified_native_facts() {
        let mut base = spec();
        base.modifier_code = 74;
        let mut rows = vec![base.clone(); 9];
        rows[0].operation_code = 1;
        rows[1].trigger_code = 25;
        rows[2].target_code = 5;
        rows[3].num_rounds = 2;
        rows[4].condition_codes = vec![27, 131];
        rows[5].condition_codes = vec![999];
        rows[6].attribute_fields = vec![8];
        rows[7].unknown_fields = vec![99];
        rows[8].ranked_chances = vec![0.5];
        let c = catalog(
            rows.into_iter()
                .enumerate()
                .map(|(i, row)| (i as i64 + 1, row))
                .collect(),
        );
        let imported: Vec<_> = (1..=9).map(|id| entry(id, 1, None)).collect();
        assert!(bonuses_from_catalog(&c, &imported, Some("explorer"), 100).is_empty());
    }

    #[test]
    fn embedded_global_piercing_keeps_six_launch_sources_and_nine_combat_start_rows_separate() {
        let launch = [
            609129565, 675636702, 1085339663, 1333781883, 2259348690, 3809461333,
        ];
        let imported: Vec<_> = launch.into_iter().map(|id| entry(id, 61, None)).collect();
        let out = bonuses_for_imported_buffs(&imported, Some("explorer"), 100);
        for axis in ["accuracy", "armor_piercing", "shield_piercing"] {
            assert!((out[axis] - 6.4).abs() < 1e-12);
        }
        assert_eq!(out.len(), 3);
        let combat_start = [
            1277497908, 1404701608, 1610041024, 2363932725, 2886123067, 3504434200, 3714771770,
            3885426739, 3888142903,
        ];
        let imported: Vec<_> = combat_start
            .into_iter()
            .map(|id| entry(id, 1, None))
            .collect();
        assert!(bonuses_for_imported_buffs(&imported, Some("explorer"), 100).is_empty());
    }

    #[test]
    fn officer_axis_and_all_stats_compose_across_native_source_groups() {
        for group in [66, 68, 116] {
            let mut defense = spec();
            defense.modifier_code = 57;
            defense.target_code = 5;
            defense.ranked_values = vec![0.25, 0.5];
            let mut all = defense.clone();
            all.modifier_code = 59;
            all.ranked_values = vec![0.1, 0.2];
            let mut c = catalog(vec![(101, defense), (102, all)]);
            c.source_group = group;
            let result = bonuses_from_catalog_for_group(
                &c,
                group,
                &[
                    entry(101, 1, None),
                    entry(101, 2, None),
                    entry(102, 2, None),
                ],
                None,
                None,
                100,
            );
            assert_eq!(result.len(), 3);
            assert!((result["officer_defense"] - 0.7).abs() < 1e-12);
            assert!((result["officer_attack"] - 0.2).abs() < 1e-12);
            assert!((result["officer_health"] - 0.2).abs() < 1e-12);
            assert!(!result.contains_key("armor"));
            assert!(!result.contains_key("pierce"));
        }
    }

    #[test]
    fn research_officer_seat_sources_keep_their_native_scope() {
        let mut rows = Vec::new();
        for target in [3, 4, 11] {
            let mut row = spec();
            row.modifier_code = 59;
            row.target_code = target;
            rows.push((i64::from(target), row));
        }
        let mut c = catalog(rows);
        c.source_group = 66;
        let active = [entry(3, 1, None), entry(4, 1, None), entry(11, 1, None)];
        let result = bonuses_from_catalog_for_group(&c, 66, &active, None, None, 100);
        assert_eq!(result.len(), 9);
        for scope in ["captain", "bridge", "below_decks"] {
            for axis in ["attack", "defense", "health"] {
                assert_eq!(result[&format!("officer_{axis}_{scope}")], 0.5);
            }
        }
        assert!(!result.contains_key("officer_defense"));
        // The building/global audit establishes only crew-wide officer targets.
        for group in [68, 116] {
            c.source_group = group;
            assert!(bonuses_from_catalog_for_group(&c, group, &active, None, None, 100).is_empty());
            assert_eq!(c.unsupported_officer_stat_ids(&active, 100), vec![3, 4, 11]);
        }
    }

    #[test]
    fn officer_stat_unknown_gates_and_expired_sources_are_not_applied() {
        let mut base = spec();
        base.modifier_code = 57;
        base.target_code = 5;
        let mut mutants = vec![base.clone(); 8];
        mutants[0].operation_code = 5;
        mutants[1].trigger_code = 25;
        mutants[2].num_rounds = 2;
        mutants[3].condition_codes = vec![231];
        mutants[4].attribute_fields = vec![9];
        mutants[5].unknown_fields = vec![99];
        mutants[6].ranked_chances = vec![0.5];
        mutants[7].target_code = 7;
        let mut rows = vec![(100, base)];
        rows.extend(
            mutants
                .into_iter()
                .enumerate()
                .map(|(i, row)| (i as i64 + 1, row)),
        );
        let c = catalog(rows);
        let mut active: Vec<_> = (1..=8).map(|bid| entry(bid, 1, None)).collect();
        active.push(entry(100, 1, Some(100)));
        assert!(bonuses_from_catalog(&c, &active, None, 100).is_empty());
        assert_eq!(
            c.unsupported_officer_stat_ids(&active, 100),
            (1..=8).collect::<Vec<_>>()
        );
    }

    #[test]
    fn newly_inventoried_real_sources_preserve_rank_values_and_units() {
        let global = bonuses_for_imported_buffs(&[entry(476178618, 3, None)], None, 100);
        assert_eq!(global["officer_defense"], 0.15);
        let building = crate::data::native_building_buffs::bonuses_for_imported_buffs(
            &[entry(334143899, 2, None)],
            None,
            None,
            100,
        );
        for axis in ["attack", "defense", "health"] {
            assert_eq!(building[&format!("officer_{axis}")], 0.02);
        }
        let research = crate::data::native_research_buffs::research_bonuses_for_imported_buffs(
            &[entry(104229770, 1, None), entry(304385043, 2, None)],
            None,
            100,
        )
        .unwrap();
        assert_eq!(research["officer_attack"], 0.4);
        assert_eq!(research["officer_defense"], 0.19);
    }

    #[test]
    fn active_quarantined_officer_sources_are_reported_and_expired_ones_are_not() {
        let active = [entry(3988908241, 1, None), entry(4178575394, 1, None)];
        let warning = quarantined_officer_stat_warning(&active, 100).unwrap();
        assert!(warning.starts_with("2 active officer-stat buff(s)"));
        assert!(warning.contains("3988908241, 4178575394"));
        assert!(
            quarantined_officer_stat_warning(&[entry(3988908241, 1, Some(100))], 100).is_none()
        );
        assert!(quarantined_officer_stat_warning(&[entry(476178618, 3, None)], 100).is_none());
    }

    #[test]
    fn account_combat_warning_is_bounded_deduplicated_and_excludes_supported_effects() {
        let active = [
            entry(831_877_216, 1, None),
            entry(831_877_216, 61, None),
            entry(2_118_637_918, 61, None),
            entry(1_369_297_542, 61, None),
            entry(313_675_470, 61, None),
            entry(1_464_566_611, 61, None),
            entry(4_041_662_025, 61, None),
            entry(3_061_559_261, 99, None),
        ];
        let warning = quarantined_account_combat_warning(&active, 100).unwrap();
        assert!(warning.starts_with("6 active account combat buff(s)"));
        assert!(warning.contains("313675470, 831877216, 1369297542, 1464566611"));
        assert!(!warning.contains("2118637918"), "show at most four IDs");
        assert!(
            !warning.contains("3061559261"),
            "exact supported Stella source"
        );
        assert!(warning.contains("flat-damage insertion order"));
        for imported in [
            vec![entry(831_877_216, 1, Some(100))],
            vec![entry(831_877_216, 0, None)],
            vec![entry(3_061_559_261, 99, None)],
            vec![entry(1_404_701_608, 61, None)],
            vec![entry(1_333_781_883, 61, None)],
            vec![entry(476_178_618, 3, None)],
            vec![entry(1, 1, None)],
        ] {
            assert!(quarantined_account_combat_warning(&imported, 100).is_none());
        }
        assert!(
            quarantined_account_combat_warning(&[entry(1_157_216_071, 61, None)], 100).is_some(),
            "other Apex sources remain quarantined"
        );
        assert!(
            quarantined_account_combat_warning(&[entry(3_061_559_261, 100, None)], 100).is_some(),
            "a rank beyond the exact supported source remains unsupported"
        );
    }

    #[test]
    fn monaveen_archive_apex_sums_owned_milestones_as_conditional_raw_points() {
        const KEY: &str = "apex_barrier_vs_player_tal_not_on_bridge";
        let all: Vec<_> = MONAVEEN_ARCHIVE_APEX_SOURCES
            .iter()
            .map(|&(id, _, _)| entry(id, 61, None))
            .collect();
        let total = conditional_apex_bonuses_for_imported_buffs(&all, 100);
        assert_eq!(total.len(), 1);
        assert_eq!(total[KEY], 1500.0);
        assert!(quarantined_account_combat_warning(&all, 100).is_none());
        assert!(
            bonuses_for_imported_buffs(&all, Some("explorer"), 100).is_empty(),
            "conditional Apex never enters unconditional launch pools"
        );
        let partial = [
            entry(2_199_227_326, 1, None),
            entry(2_956_393_975, 99, None),
        ];
        assert_eq!(
            conditional_apex_bonuses_for_imported_buffs(&partial, 100)[KEY],
            300.0
        );
        let duplicated = [
            entry(2_199_227_326, 1, None),
            entry(2_199_227_326, 61, None),
            entry(2_199_227_326, 99, Some(100)),
            entry(2_956_393_975, 99, Some(100)),
        ];
        assert_eq!(
            conditional_apex_bonuses_for_imported_buffs(&duplicated, 100)[KEY],
            50.0
        );
        for rank in [-1, 0, 100] {
            assert!(conditional_apex_bonuses_for_imported_buffs(
                &[entry(2_199_227_326, rank, None)],
                100
            )
            .is_empty());
        }
        for id in [
            1_369_297_542,
            313_675_470,
            143_261_594,
            249_883_926,
            3_061_559_261,
        ] {
            assert!(
                conditional_apex_bonuses_for_imported_buffs(&[entry(id, 61, None)], 100).is_empty(),
                "Syndicate, consumables and other archive families remain separate"
            );
        }
    }

    #[test]
    fn monaveen_archive_apex_rejects_changed_hash_units_or_predicates() {
        let bid = 2_199_227_326;
        let base = embedded_catalog().buffs[&bid].clone();
        let mut mutants = vec![base.clone(); 15];
        mutants[0].sha256 = "unverified".into();
        mutants[1].modifier_code = 73;
        mutants[2].operation_code = 3;
        mutants[3].target_code = 5;
        mutants[4].trigger_code = 24;
        mutants[5].condition_codes = vec![28, 137];
        mutants[6].condition_codes = vec![28, 137, 246, 17];
        mutants[7].attribute_fields = vec![8];
        mutants[8].unknown_fields = vec![99];
        mutants[9].num_rounds = 1;
        mutants[10].ranked_value_type = 1;
        mutants[11].ranked_values = vec![0.5];
        mutants[12].ranked_value_count = 100;
        mutants[13].ranked_chances = vec![0.5];
        mutants[14].ranked_chance_count = 100;
        for row in mutants {
            let c = catalog(vec![(bid, row)]);
            assert!(
                conditional_apex_bonuses_from_catalog(&c, &[entry(bid, 61, None)], 100).is_empty()
            );
        }
        let unknown = catalog(vec![(1, base)]);
        assert!(
            conditional_apex_bonuses_from_catalog(&unknown, &[entry(1, 61, None)], 100).is_empty(),
            "matching-looking unknown IDs cannot inherit exact source support"
        );
    }

    fn combat_context() -> CombatContext {
        CombatContext {
            round_index: 1,
            defender_hull_pct: 1.0,
            defender_shield_pct: 1.0,
            attacker_hull_pct: 1.0,
            attacker_hull_pct_of_fight_start: None,
            attacker_shield_pct: 1.0,
            attacker_morale_active: false,
            defender_morale_active: false,
            defender_burning_active: false,
            defender_hull_breach_active: false,
            attacker_burning_active: false,
            attacker_hull_breach_active: false,
            defender_assimilated_active: false,
            defender_faction: OpponentFactionTag::Unknown,
            attacker_owner_faction: OpponentFactionTag::Unknown,
            defender_hull_faction_id: 0,
            defender_hull_grade: 0,
            defender_ship_type: ShipType::Battleship,
            attacker_ship_type: ShipType::Explorer,
            attacker_ship_id: Arc::from("test_ship"),
            defender_is_npc_hostile: true,
            defender_is_player_ship: false,
            attacker_tal_assigned_captain_or_bridge: false,
            defender_hostile_tag_mask: 0,
            engagement_enemy_types: Arc::new(EnemyTypes::default()),
            combat_battle_type_id: None,
            combat_game_context: crate::combat::CombatGameContext::OpenSpace,
            attacker_is_defending: false,
            attacker_at_station: false,
            defender_level: None,
        }
    }

    #[test]
    fn combat_start_defense_seat_keeps_npc_non_armada_and_self_class_gates() {
        let mut row = spec();
        row.modifier_code = 73;
        row.trigger_code = 25;
        row.condition_codes = vec![0, 27, 131];
        row.ranked_values = vec![1.25, 2.5, 0.0];
        let c = catalog(vec![(42, row)]);
        let imported = [
            entry(42, 1, None),
            entry(42, 2, None),
            entry(42, 3, Some(100)),
        ];
        let seats = combat_start_defense_seats_from_catalog_for_group(
            &c,
            116,
            &imported,
            Some("explorer"),
            100,
        );
        assert_eq!(seats.len(), 1);
        let seat = &seats[0];
        assert_eq!(seat.seat, CrewSeat::Ship);
        assert_eq!(seat.ability.name, "native_116_42");
        assert_eq!(seat.ability.class, AbilityClass::ShipAbility);
        assert_eq!(seat.ability.timing, TimingWindow::CombatBegin);
        assert!(!seat.ability.boostable);
        assert_eq!(
            seat.ability.effect,
            AbilityEffect::BaseMitigationStatsBonus(2.5)
        );
        let condition = seat.ability.condition.as_ref().unwrap();
        assert!(condition.evaluate(&combat_context()));
        let mut pvp = combat_context();
        pvp.defender_is_npc_hostile = false;
        pvp.defender_is_player_ship = true;
        assert!(!condition.evaluate(&pvp));
        let mut armada = combat_context();
        armada.defender_ship_type = ShipType::Armada;
        assert!(!condition.evaluate(&armada));
        let mut interceptor = combat_context();
        interceptor.attacker_ship_type = ShipType::Interceptor;
        assert!(!condition.evaluate(&interceptor));
        assert!(combat_start_defense_seats_from_catalog_for_group(
            &c,
            68,
            &imported,
            Some("explorer"),
            100,
        )
        .is_empty());
        assert!(combat_start_defense_seats_from_catalog_for_group(
            &c,
            116,
            &[entry(42, 3, None)],
            Some("explorer"),
            100,
        )
        .is_empty());
    }

    #[test]
    fn combat_start_defense_rejects_unproven_conditions_and_bad_native_facts() {
        let mut valid = spec();
        valid.modifier_code = 73;
        valid.trigger_code = 25;
        valid.ranked_values = vec![1.0];
        let mut unsupported = Vec::new();
        for codes in [
            vec![4],
            vec![5],
            vec![6],
            vec![27, 4],
            vec![0, 1],
            vec![27, 27],
        ] {
            let mut row = valid.clone();
            row.condition_codes = codes;
            unsupported.push(row);
        }
        for change in [
            (1, 24, 3, 1),
            (73, 18, 3, 1),
            (73, 25, 1, 1),
            (73, 25, 3, 6),
        ] {
            let mut row = valid.clone();
            (
                row.modifier_code,
                row.trigger_code,
                row.operation_code,
                row.target_code,
            ) = change;
            unsupported.push(row);
        }
        for change in [1, 2, 3, 4] {
            let mut row = valid.clone();
            match change {
                1 => row.ranked_values = vec![f64::INFINITY],
                2 => row.ranked_chances = vec![0.5],
                3 => row.attribute_fields = vec![12],
                _ => row.unknown_fields = vec![99],
            }
            unsupported.push(row);
        }
        for row in unsupported {
            assert!(combat_start_defense_seats_from_catalog_for_group(
                &catalog(vec![(42, row)]),
                116,
                &[entry(42, 1, None)],
                Some("explorer"),
                0,
            )
            .is_empty());
        }
        let mut sentinel = valid;
        sentinel.condition_codes = vec![116, 27];
        let c = catalog(vec![(42, sentinel)]);
        let seats = combat_start_defense_seats_from_catalog_for_group(
            &c,
            116,
            &[entry(42, 1, None)],
            Some("sentinel"),
            0,
        );
        assert_eq!(seats.len(), 1);
        assert_eq!(
            seats[0].ability.condition,
            Some(AbilityCondition::And(vec![
                AbilityCondition::LiteralBool(true),
                AbilityCondition::DefenderIsNpcHostile,
            ]))
        );
    }

    #[test]
    fn exact_research_enemy_class_rows_preserve_localized_static_scope() {
        let rows = [
            (2708670536, 4, ShipType::Explorer),
            (266932754, 5, ShipType::Interceptor),
            (455315064, 6, ShipType::Battleship),
        ];
        for (bid, code, class) in rows {
            let mut row = spec();
            row.modifier_code = 73;
            row.trigger_code = 25;
            row.condition_codes = vec![27, code];
            row.ranked_values = vec![0.75];
            let mut c = catalog(vec![(bid, row.clone())]);
            c.source_group = 66;
            let seats = combat_start_defense_seats_from_catalog_for_group(
                &c,
                66,
                &[entry(bid, 1, None)],
                Some("explorer"),
                0,
            );
            assert_eq!(seats.len(), 1);
            let condition = seats[0].ability.condition.as_ref().unwrap();
            let mut matching = combat_context();
            matching.defender_ship_type = class;
            assert!(condition.evaluate(&matching));
            matching.defender_is_npc_hostile = false;
            matching.defender_is_player_ship = true;
            assert!(!condition.evaluate(&matching));
            let mut other_class = combat_context();
            other_class.defender_ship_type = if class == ShipType::Explorer {
                ShipType::Battleship
            } else {
                ShipType::Explorer
            };
            assert!(!condition.evaluate(&other_class));
            c.buffs.remove(&bid);
            c.buffs.insert(999, row);
            assert!(combat_start_defense_seats_from_catalog_for_group(
                &c,
                66,
                &[entry(999, 1, None)],
                Some("explorer"),
                0,
            )
            .is_empty());
            assert!(combat_start_defense_seats_from_catalog_for_group(
                &c,
                116,
                &[entry(999, 1, None)],
                Some("explorer"),
                0,
            )
            .is_empty());
        }
    }

    #[test]
    fn eclipse_combat_start_buff_requires_the_exact_native_row_and_faction() {
        let catalog = NativeConsumableBuffCatalog::from_json(include_str!(
            "../../data/research/client_buff_semantics_2026-10-20.json"
        ))
        .unwrap();
        let imported = [entry(1238121830, 10, None)];
        let seats = combat_start_defense_seats_from_catalog_for_group(
            &catalog,
            66,
            &imported,
            Some("explorer"),
            0,
        );
        assert_eq!(seats.len(), 1);
        assert_eq!(
            seats[0].ability.effect,
            AbilityEffect::BaseMitigationStatsBonus(7.0)
        );
        let condition = seats[0].ability.condition.as_ref().unwrap();
        let mut eclipse = combat_context();
        eclipse.defender_hull_faction_id = 1_750_120_904;
        assert!(condition.evaluate(&eclipse));
        eclipse.defender_hull_faction_id = 157_476_182;
        assert!(!condition.evaluate(&eclipse));
        assert!(combat_start_defense_seats_from_catalog_for_group(
            &catalog,
            116,
            &imported,
            Some("explorer"),
            0,
        )
        .is_empty());

        // Same broad native condition/attribute shape, but a different BID,
        // faction and rank curve: never infer a generic condition-17 meaning.
        assert!(combat_start_defense_seats_from_catalog_for_group(
            &catalog,
            66,
            &[entry(2117532952, 10, None)],
            Some("explorer"),
            0,
        )
        .is_empty());

        let row = catalog.buffs.get(&1238121830).unwrap().clone();
        let mut altered = Vec::new();
        for change in 0..6 {
            let mut candidate = row.clone();
            match change {
                0 => candidate.sha256.push('x'),
                1 => candidate.faction_id += 1,
                2 => candidate.condition_codes = vec![17, 27],
                3 => candidate.target_code = 2,
                4 => candidate.ranked_values[9] = 6.9,
                _ => candidate.ranked_chances[0] = 0.5,
            }
            altered.push(candidate);
        }
        for candidate in altered {
            let wrong = NativeConsumableBuffCatalog {
                schema_version: 1,
                source_group: 66,
                buffs: [(1238121830, candidate)].into_iter().collect(),
            };
            assert!(combat_start_defense_seats_from_catalog_for_group(
                &wrong,
                66,
                &imported,
                Some("explorer"),
                0,
            )
            .is_empty());
        }
        assert!(combat_start_defense_seats_from_catalog_for_group(
            &catalog,
            66,
            &[],
            Some("explorer"),
            0,
        )
        .is_empty());
        assert!(combat_start_defense_seats_from_catalog_for_group(
            &catalog,
            66,
            &[entry(1238121830, 10, Some(100))],
            Some("explorer"),
            100,
        )
        .is_empty());
        assert!(combat_start_defense_seats_from_catalog_for_group(
            &catalog,
            66,
            &[entry(1238121830, 0, None)],
            Some("explorer"),
            0,
        )
        .is_empty());
        assert!(
            bonuses_from_catalog_for_group(&catalog, 66, &imported, Some("explorer"), None, 0,)
                .is_empty(),
            "CombatStart source must not be duplicated in launch pools"
        );
    }

    #[test]
    fn pike_realta_active_npc_account_rows_sum_three_without_launch_leak() {
        let ids = [
            4285570420, 3568908575, 3241601998, 2646870581, 1531532954, 1232730640, 446001877,
            361450259, 35633979,
        ];
        let imported: Vec<_> = ids.into_iter().map(|bid| entry(bid, 61, None)).collect();
        let seats = combat_start_defense_seats_for_imported_buffs(&imported, Some("explorer"), 0);
        assert_eq!(seats.len(), 9);
        let total: f64 = seats
            .iter()
            .map(|seat| match seat.ability.effect {
                AbilityEffect::BaseMitigationStatsBonus(value) => value,
                other => panic!("unexpected {other:?}"),
            })
            .sum();
        assert!((total - 3.0).abs() < 1e-12);
        assert!(seats
            .iter()
            .all(|seat| seat.ability.condition == Some(AbilityCondition::DefenderIsNpcHostile)));
        let launch = bonuses_for_imported_buffs(&imported, Some("explorer"), 0);
        assert!(!launch.contains_key("armor"));
    }

    #[test]
    fn rank_units_expiry_and_dedup_do_not_revive_or_multiply_bonuses() {
        let c = catalog(vec![(1, spec())]);
        let eval = |rows: Vec<_>| bonuses_from_catalog(&c, &rows, None, 100);
        assert_eq!(eval(vec![entry(1, 2, None)]).get("hull_hp"), Some(&5.0));
        assert!(eval(vec![entry(1, 0, None), entry(1, -1, None)]).is_empty());
        assert!(eval(vec![entry(1, 3, None), entry(1, 100, None)]).is_empty());
        assert!(eval(vec![entry(1, 2, Some(100)), entry(1, 2, Some(99))]).is_empty());
        assert_eq!(
            eval(vec![
                entry(1, 1, None),
                entry(1, 2, Some(101)),
                entry(1, 2, None)
            ])
            .get("hull_hp"),
            Some(&5.0)
        );
        assert_eq!(
            eval(vec![entry(1, 1, None), entry(1, 2, Some(99))]).get("hull_hp"),
            Some(&0.5)
        );
    }

    #[test]
    fn unsupported_native_scope_never_becomes_unconditional() {
        let mut changes = vec![];
        let mut s = spec();
        s.condition_codes = vec![0, 999];
        changes.push(s);
        let mut s = spec();
        s.condition_codes = vec![999];
        changes.push(s);
        let mut s = spec();
        s.target_code = 6;
        changes.push(s);
        let mut s = spec();
        s.operation_code = 4;
        changes.push(s);
        let mut s = spec();
        s.trigger_code = 18;
        changes.push(s);
        let mut s = spec();
        s.ranked_value_type = 1;
        changes.push(s);
        let mut s = spec();
        s.ranked_chances = vec![0.5];
        changes.push(s);
        let mut s = spec();
        s.attribute_fields = vec![12];
        changes.push(s);
        let mut s = spec();
        s.unknown_fields = vec![99];
        changes.push(s);
        let mut s = spec();
        s.modifier_code = 0;
        changes.push(s);
        let mut s = spec();
        s.ranked_values = vec![f64::NAN];
        changes.push(s);
        for s in changes {
            assert!(bonuses_from_catalog(
                &catalog(vec![(1, s)]),
                &[entry(1, 1, None)],
                Some("explorer"),
                100
            )
            .is_empty());
        }
    }

    #[test]
    fn native_class_and_flat_additions_keep_their_distinct_meanings() {
        for (code, class) in [
            (0, "explorer"),
            (1, "interceptor"),
            (2, "battleship"),
            (3, "survey"),
            (116, "sentinel"),
        ] {
            let mut s = spec();
            s.condition_codes = vec![code];
            s.operation_code = 1;
            s.ranked_values = vec![3400.0];
            let c = catalog(vec![(1, s)]);
            assert_eq!(
                bonuses_from_catalog(&c, &[entry(1, 1, None)], Some(class), 0).get("hull_hp_flat"),
                Some(&3400.0)
            );
            assert!(bonuses_from_catalog(&c, &[entry(1, 1, None)], None, 0).is_empty());
            assert!(bonuses_from_catalog(&c, &[entry(1, 1, None)], Some("other"), 0).is_empty());
        }
        let mut s = spec();
        s.modifier_code = 10;
        s.operation_code = 1;
        s.ranked_values = vec![0.69];
        let c = catalog(vec![(1, s)]);
        let out = bonuses_from_catalog(&c, &[entry(1, 1, None)], None, 0);
        assert_eq!(out.get("crit_damage_flat"), Some(&0.69));
        assert!(!out.contains_key("crit_damage"));
    }

    #[test]
    fn isolytic_add_is_a_baseline_and_mult_or_unknown_scope_is_not() {
        let mut add = spec();
        add.modifier_code = 707;
        add.operation_code = 1;
        add.ranked_values = vec![0.015, 0.1, 0.11];
        let mut mult = add.clone();
        mult.operation_code = 3;
        let mut unknown = add.clone();
        unknown.condition_codes = vec![129];
        let c = catalog(vec![(1, add), (2, mult), (3, unknown)]);
        let out = bonuses_from_catalog(
            &c,
            &[entry(1, 3, None), entry(2, 3, None), entry(3, 3, None)],
            Some("explorer"),
            0,
        );
        assert_eq!(out.get("isolytic_damage"), Some(&0.11));
        assert_eq!(out.len(), 1);
        assert!(bonuses_from_catalog(&c, &[entry(1, 3, Some(0))], None, 0).is_empty());
        assert!(
            bonuses_from_catalog_for_group(&c, 68, &[entry(1, 3, None)], None, None, 0).is_empty()
        );
    }

    #[test]
    fn isolytic_defense_add_is_raw_and_unknown_scope_cannot_enter_setup_pool() {
        let mut add = spec();
        add.modifier_code = 808;
        add.operation_code = 1;
        add.ranked_values = vec![0.2, 0.63];
        let mut mult = add.clone();
        mult.operation_code = 3;
        let mut unknown = add.clone();
        unknown.condition_codes = vec![28];
        let c = catalog(vec![(1, add), (2, mult), (3, unknown)]);
        let out = bonuses_from_catalog(
            &c,
            &[entry(1, 2, None), entry(2, 2, None), entry(3, 2, None)],
            Some("explorer"),
            0,
        );
        assert_eq!(out.get("isolytic_defense"), Some(&0.63));
        assert_eq!(out.len(), 1);
        assert!(bonuses_from_catalog(&c, &[entry(1, 2, Some(0))], None, 0).is_empty());
    }

    #[test]
    fn launch_defense_modifier_maps_three_axes_and_quarantines_combat_start() {
        let mut all = spec();
        all.modifier_code = 73;
        all.ranked_values = vec![0.5, 1.25];
        let mut combat_start = all.clone();
        combat_start.trigger_code = 25;
        let mut plating = all.clone();
        plating.modifier_code = 12;
        plating.ranked_values = vec![0.2];
        let mut absorption = plating.clone();
        absorption.modifier_code = 13;
        let mut dodge = plating.clone();
        dodge.modifier_code = 11;
        let c = catalog(vec![
            (1, all),
            (2, combat_start),
            (3, plating),
            (4, absorption),
            (5, dodge),
        ]);
        let out = bonuses_from_catalog(
            &c,
            &[
                entry(1, 2, None),
                entry(2, 2, None),
                entry(3, 1, None),
                entry(4, 1, None),
                entry(5, 1, None),
            ],
            Some("explorer"),
            0,
        );
        assert_eq!(out.get("armor"), Some(&1.45));
        assert_eq!(out.get("shield_deflection"), Some(&1.45));
        assert_eq!(out.get("dodge"), Some(&1.45));
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn realta_launch_defense_account_buffs_sum_verified_native_ranks() {
        let rows = [
            entry(2413654195, 61, None),
            entry(1037434034, 61, None),
            entry(542496768, 61, None),
            entry(291258618, 61, None),
            entry(158369823, 61, None),
            entry(109639085, 61, None),
        ];
        let out = bonuses_for_imported_buffs(&rows, Some("explorer"), 0);
        for stat in ["armor", "shield_deflection", "dodge"] {
            assert!((out[stat] - 6.5).abs() < 1e-12);
        }
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn embedded_source_never_reimports_research_building_or_forbidden_tech_ids() {
        let out = bonuses_for_imported_buffs(
            &[
                entry(434613423, 10, None),  // research flat hull
                entry(4191797822, 10, None), // research flat shield
                entry(488045092, 20, None),  // Ablative hull
                entry(3207768523, 20, None), // Ablative shield
                entry(1474824297, 48, None), // building hull
            ],
            Some("explorer"),
            0,
        );
        assert!(out.is_empty());
        let c = embedded_catalog();
        assert_eq!(c.source_group, 116);
        // Original 285 definitions plus 56 newly inventoried officer-stat sources.
        // The original 341 definitions are unchanged; the same frozen cache adds
        // fifteen ModAllPiercing74 rows and thirty-three inventoried Apex rows.
        // Apex inventory does not imply generic eligibility: only the exact
        // source-bound first Stella milestone has an admitted conditional seat.
        assert_eq!(c.buffs.len(), 389);
        assert_eq!(
            c.buffs
                .values()
                .filter(|spec| matches!(spec.modifier_code, 56..=59))
                .count(),
            56
        );
        let classes = [
            None,
            Some("explorer"),
            Some("interceptor"),
            Some("battleship"),
            Some("survey"),
            Some("sentinel"),
        ];
        assert_eq!(
            c.buffs
                .values()
                .filter(|spec| classes
                    .iter()
                    .any(|class| supported_stats(spec, *class).is_some()))
                .count(),
            114
        );
    }

    #[test]
    fn ship_gated_launch_weapon_damage_and_piercing_respect_grade_class_and_faction() {
        let rows = [
            entry(1_521_707_639, 10, None), // 4★ Explorer Weaponry [0, 123] -> 1.5
            entry(749_152_584, 5, None),    // Federation Firepower [124] -> 0.3
            entry(3_610_365_465, 10, None), // 4★ Targeting Array [123] -> accuracy
            entry(618_925_636, 10, None),   // 4★ Explorer Targeting Array [0, 123] -> accuracy
            entry(113_240_864, 10, None),   // 4★ Piercing Shots [123] -> armor_piercing
            entry(3_390_416_265, 10, None), // 4★ Shield Penetration [123] -> shield_piercing
        ];
        let g4_fed_exp = ship_gated_setup_bonuses_for_imported_buffs(
            &rows,
            Some(4),
            Some("federation"),
            "uss_reliant",
            Some("explorer"),
            0,
        );
        assert!(g4_fed_exp["weapon_damage"] > 1.7);
        assert!(g4_fed_exp["accuracy"] > 3.0);
        assert!(g4_fed_exp["armor_piercing"] > 2.0);
        assert!(g4_fed_exp["shield_piercing"] > 2.0);

        let g3_kli_int = ship_gated_setup_bonuses_for_imported_buffs(
            &rows,
            Some(3),
            Some("klingon"),
            "d4",
            Some("interceptor"),
            0,
        );
        assert!(g3_kli_int.is_empty());
    }

    #[test]
    fn combat_start_research_and_building_seats_compile_verified_rows_and_quarantine_unverified() {
        let res_catalog = crate::data::native_research_buffs::embedded_catalog();
        let bld_catalog = crate::data::native_building_buffs::embedded_catalog();

        let res_rows = [
            entry(197_969_115, 1, None),    // Priority 1: Hostile Calibrations [27]
            entry(525_563_984, 5, None),    // Common Damage vs Hostiles [27, 131]
            entry(1_194_910_297, 3, None),  // Omega Energy Weaponry [39]
            entry(547_426_046, 3, None),    // Omega Kinetic Weaponry [40]
            entry(1_406_350_044, 5, None),  // 4★ Energy Blast [123, 39]
            entry(1_503_925_774, 5, None),  // Advantage Explorer [0, 5]
            entry(1_811_839_815, 5, None),  // Fascinating AP [27]
            entry(3_983_708_462, 3, None),  // Combat Ferocity crit [27]
            entry(2_026_294_074, 9, None),  // Inspiring Leader Morale crit (+0.80)
            entry(1_934_800_456, 6, None),  // Isolytic Damage vs Augment Exile (+2.00)
            entry(929_316_566, 20, None),   // Picard's Ressikin Flute (+0.10, R1-3)
            entry(2_389_331_294, 2, None),  // Kataan Telescope (+0.015 vs Interceptor)
            entry(3_619_655_850, 20, None), // Captain Proton's Blaster (+0.08 Exp+Morale)
            entry(2_917_329_560, 20, None), // Blade of Tkon (+0.08 Int+HB)
            entry(3_696_141_147, 20, None), // Vidiian Honatta Organ Harvester (+0.08 BS+Burning)
            entry(2_049_749_198, 4, None),  // Strand of Krenim Hair (+0.34 opp state)
            entry(2_079_351_526, 1, None),  // DTI Temporal Device (+0.09 iso def opp state)
            entry(1_606_929_203, 10, None), // Space Critical Resistance (-0.30 additive CDR)
            entry(2_477_192_666, 10, None), // Explorer Space Critical Resist (-0.30 additive CDR)
            entry(981_948_123, 10, None), // NS HB Crit Damage Reduction (-2.00 additive CDR, HB+space)
            entry(2_885_570_825, 4, None), // Guardian of Forever (0.05 mult CDR)
            entry(3_486_871_817, 5, None), // Exposed Interceptors (+0.025 crit chance vs hostile int)
            entry(3_737_933_898, 8, None), // Orb of the Emissary (+0.09 crit chance Exp vs Int)
            entry(1_450_484_905, 14, None), // Hostile Stakeout (+0.08 crit chance vs non-Armada)
            entry(3_342_225_309, 5, None), // Section 31 Crit Hit Chance (+0.025, R1-2)
            entry(2_900_801_564, 5, None), // Section 31 Crit Hit Damage (+0.25, R1-2)
            entry(10_304_068, 5, None),    // KSG Critical Chance Reduction (-0.025, R1-2)
            entry(1_238_401_736, 4, None), // Annorax's Datapad (+800 Apex Barrier vs non-Armada, no Tal)
            entry(3_677_857_189, 3, None), // Seek and Destroy Crit Dmg [83001,27,131,83002] -> Dauntless only
        ];
        let seats = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &res_rows,
            Some(4),
            None,
            0,
        );
        assert_eq!(
            seats.len(),
            28,
            "all 28 verified non-ship-specific rows compile; Dauntless-only rows stay gated off for None/other ships"
        );
        assert!(
            seats
                .iter()
                .all(|s| s.ability.name != "native_66_3677857189"),
            "Seek and Destroy Crit Damage must not activate when ship_id is None"
        );
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_2917329560"
                && s.ability.timing == TimingWindow::RoundStart
                && matches!(s.ability.effect, AbilityEffect::IsolyticDamageBonus(v) if (v - 0.08).abs() < 1e-12)
        }));
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_3696141147"
                && s.ability.timing == TimingWindow::RoundStart
                && matches!(s.ability.effect, AbilityEffect::IsolyticDamageBonus(v) if (v - 0.08).abs() < 1e-12)
        }));
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_981948123"
                && s.ability.timing == TimingWindow::RoundStart
                && matches!(
                    s.ability.effect,
                    AbilityEffect::HostileCritDamageReduction {
                        reduction,
                        duration_rounds: 1,
                        additive_percentage_points: true,
                        stacks: false,
                    } if (reduction - 2.0).abs() < 1e-12
                )
        }));
        let dauntless_seats = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &res_rows,
            Some(4),
            Some("uss_dauntless"),
            0,
        );
        assert_eq!(dauntless_seats.len(), 29);
        assert!(dauntless_seats.iter().any(|s| {
            s.ability.name == "native_66_3677857189"
                && matches!(s.ability.effect, AbilityEffect::BaseCritDamageBonus(v) if (v - 0.80).abs() < 1e-12)
        }));
        let reliant_seats = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &res_rows,
            Some(4),
            Some("uss_reliant"),
            0,
        );
        assert!(
            reliant_seats
                .iter()
                .all(|s| s.ability.name != "native_66_3677857189"),
            "Seek and Destroy Crit Damage must stay off for non-Dauntless ships"
        );
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_1450484905"
                && matches!(s.ability.effect, AbilityEffect::CritChanceBonus(v) if (v - 0.08).abs() < 1e-12)
        }));
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_2900801564"
                && matches!(s.ability.effect, AbilityEffect::BaseCritDamageBonus(v) if (v - 0.25).abs() < 1e-12)
                && s.ability.condition == Some(AbilityCondition::RoundRange { min: 1, max: 2 })
        }));
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_10304068"
                && matches!(s.ability.effect, AbilityEffect::HostileCritChanceReduction(v) if (v - 0.025).abs() < 1e-12)
                && s.ability.condition == Some(AbilityCondition::RoundRange { min: 1, max: 2 })
        }));
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_1238401736"
                && matches!(s.ability.effect, AbilityEffect::ApexBarrierBonus(v) if (v - 800.0).abs() < 1e-12)
        }));
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_1194910297"
                && s.ability.weapon_scope == WeaponTypeScope::EnergyOnly
        }));
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_547426046"
                && s.ability.weapon_scope == WeaponTypeScope::KineticOnly
        }));
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_1934800456"
                && matches!(s.ability.effect, AbilityEffect::IsolyticDamageBonus(v) if (v - 2.0).abs() < 1e-12)
                && s.ability.condition == Some(AbilityCondition::DefenderHullFactionIdIs(1_306_860_549))
        }));
        assert!(seats.iter().any(|s| {
            s.ability.name == "native_66_2885570825"
                && matches!(
                    s.ability.effect,
                    AbilityEffect::HostileCritDamageReduction {
                        reduction,
                        additive_percentage_points: false,
                        ..
                    } if (reduction - 0.05).abs() < 1e-12
                )
        }));

        let bld_seats = combat_start_research_and_building_seats_from_catalog_for_group(
            bld_catalog,
            68,
            &[
                entry(3_580_741_235, 2, None),
                entry(1_768_821_190, 62, None),
            ],
            Some(4),
            None,
            0,
        );
        assert_eq!(bld_seats.len(), 2);
        assert!(bld_seats.iter().any(|s| {
            s.ability.name == "native_68_3580741235"
                && matches!(s.ability.effect, AbilityEffect::BaseWeaponDamageBonus(v) if (v - 10.0).abs() < 1e-12)
        }));
        assert!(bld_seats.iter().any(|s| {
            s.ability.name == "native_68_1768821190"
                && matches!(s.ability.effect, AbilityEffect::BaseCritDamageBonus(v) if (v - 1.9).abs() < 1e-12)
        }));
    }

    #[test]
    fn titan_fortify_and_max_fortified_native_research_seats_gate_strictly_on_support_state() {
        use crate::data::profile::SupportBuffResearchGateState;

        let res_catalog = crate::data::native_research_buffs::embedded_catalog();
        let rows = [
            entry(1_045_432_573, 10, None), // Titan's Fist (+1.50 WD, Fortified)
            entry(444_897_346, 8, None),    // Clash of Titan (+1.10 WD vs Armada, Fortified)
            entry(2_177_587_410, 2, None),  // Titan Force (+0.12 SHP vs Hostile, Fortified)
            entry(1_605_616_822, 1, None),  // Titan Power (+0.10 SHP vs Player, Fortified)
            entry(2_819_655_580, 10, None), // Titan's Fortune (+0.30 CC, Fortified)
            entry(1_478_449_249, 8, None),  // Titan's Spear (+1.00 CD, Max Fortified)
            entry(1_125_188_134, 7, None),  // Dynamic Efficiency (+1.20 WD, Max Fortified)
            entry(2_226_262_548, 1, None),  // Titan Wrecker (+0.15 CD, Cerritos + Fortified)
        ];

        // No support buffs active: none of the 8 may activate.
        let none =
            combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates(
                res_catalog,
                66,
                &rows,
                Some(4),
                Some("uss_dauntless"),
                &SupportBuffResearchGateState::default(),
                0,
            );
        assert!(
            none.is_empty(),
            "expected 0 Fortified seats without support buff, got {}",
            none.len()
        );

        // Fortified only: 5 Fortified seats activate; Max-only (Spear, Dynamic Efficiency) and dual (Wrecker) stay off.
        let fort =
            combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates(
                res_catalog,
                66,
                &rows,
                Some(4),
                Some("uss_dauntless"),
                &SupportBuffResearchGateState {
                    titan_fortify: true,
                    ..Default::default()
                },
                0,
            );
        assert_eq!(fort.len(), 5);
        assert!(fort.iter().any(|s| {
            s.ability.name == "native_66_2819655580"
                && matches!(s.ability.effect, AbilityEffect::CritChanceBonus(v) if (v - 0.30).abs() < 1e-12)
        }));
        assert!(fort.iter().any(|s| {
            s.ability.name == "native_66_2177587410"
                && matches!(s.ability.effect, AbilityEffect::ShieldHpMultiplier(v) if (v - 0.12).abs() < 1e-12)
                && s.ability.condition == Some(AbilityCondition::DefenderIsNpcHostile)
        }));

        // Max Fortified: 7 seats activate (5 Fortified + Titan's Spear + Dynamic Efficiency); dual Wrecker stays off.
        let max_fort =
            combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates(
                res_catalog,
                66,
                &rows,
                Some(4),
                Some("uss_dauntless"),
                &SupportBuffResearchGateState {
                    titan_fortify: true,
                    titan_max_fortification: true,
                    ..Default::default()
                },
                0,
            );
        assert_eq!(max_fort.len(), 7);
        assert!(max_fort.iter().any(|s| {
            s.ability.name == "native_66_1478449249"
                && matches!(s.ability.effect, AbilityEffect::BaseCritDamageBonus(v) if (v - 1.0).abs() < 1e-12)
        }));
        assert!(max_fort.iter().any(|s| {
            s.ability.name == "native_66_1125188134"
                && matches!(s.ability.effect, AbilityEffect::BaseWeaponDamageBonus(v) if (v - 1.2).abs() < 1e-12)
        }));

        // Max Fortified + Cerritos: all 8 activate including Titan Wrecker (+0.15 CD).
        let dual =
            combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates(
                res_catalog,
                66,
                &rows,
                Some(4),
                Some("uss_dauntless"),
                &SupportBuffResearchGateState {
                    titan_fortify: true,
                    titan_max_fortification: true,
                    cerritos_support: true,
                    ..Default::default()
                },
                0,
            );
        assert_eq!(dual.len(), 8);
        assert!(dual.iter().any(|s| {
            s.ability.name == "native_66_2226262548"
                && matches!(s.ability.effect, AbilityEffect::BaseCritDamageBonus(v) if (v - 0.15).abs() < 1e-12)
        }));
    }

    #[test]
    fn vindicator_taunt_native_research_seats_gate_strictly_on_ship_and_support_state() {
        use crate::data::profile::SupportBuffResearchGateState;

        let res_catalog = crate::data::native_research_buffs::embedded_catalog();
        let rows = [
            entry(3_978_421_159, 10, None), // Taunt Damage
            entry(3_059_116_659, 1, None),  // Taunt vs Federation Armadas
            entry(1_233_558_635, 2, None),  // Taunt vs Klingon Armadas
            entry(186_378_507, 3, None),    // Taunt vs Romulan Armadas
            entry(1_351_338_859, 4, None),  // Taunt vs Solo Armadas
            entry(4_181_985_846, 10, None), // Taunt Shield Mitigation
            entry(2_320_550_224, 10, None), // Armada Shield Repair
            entry(3_556_967_991, 10, None), // Ultimate Plating
        ];
        let seats = |ship: &str, gates: &SupportBuffResearchGateState| {
            combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates(
                res_catalog,
                66,
                &rows,
                Some(4),
                Some(ship),
                gates,
                0,
            )
        };
        let taunt = SupportBuffResearchGateState {
            vindicator_taunt: true,
            ..Default::default()
        };

        assert!(seats("the_vindicator", &SupportBuffResearchGateState::default()).is_empty());
        assert!(seats("uss_dauntless", &taunt).is_empty());

        let on = seats("the_vindicator", &taunt);
        assert_eq!(on.len(), 8, "all eight Taunt research seats must resolve");
        let armada = AbilityCondition::DefenderShipTypeIs(ShipType::Armada);
        let faction = |id: i64| {
            Some(AbilityCondition::And(vec![
                armada.clone(),
                AbilityCondition::DefenderHullFactionIdIs(id),
            ]))
        };
        let ultimate_cond = Some(AbilityCondition::And(vec![
            AbilityCondition::EngagementIncludes(EnemyType::SoloArmadas),
            AbilityCondition::DefenderHullGradeIs(6),
            AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
        ]));
        for (bid, timing, expected_effect, condition) in [
            (
                3_978_421_159_i64,
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(50.0),
                Some(armada.clone()),
            ),
            (
                3_059_116_659,
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(5.0),
                faction(2_064_723_306),
            ),
            (
                1_233_558_635,
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(10.0),
                faction(4_153_667_145),
            ),
            (
                186_378_507,
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(15.0),
                faction(669_838_839),
            ),
            (
                1_351_338_859,
                TimingWindow::CombatBegin,
                AbilityEffect::BaseWeaponDamageBonus(20.0),
                Some(AbilityCondition::EngagementIncludes(EnemyType::SoloArmadas)),
            ),
            (
                4_181_985_846,
                TimingWindow::CombatBegin,
                AbilityEffect::AttackerShieldMitigationBonus(0.15),
                Some(armada.clone()),
            ),
            (
                2_320_550_224,
                TimingWindow::RoundStart,
                AbilityEffect::ShieldRegenMaxFraction(0.30),
                Some(armada.clone()),
            ),
            (
                3_556_967_991,
                TimingWindow::CombatBegin,
                AbilityEffect::IsolyticDefenseBonus(1.50),
                ultimate_cond,
            ),
        ] {
            let name = format!("native_66_{bid}");
            assert!(
                on.iter().any(|s| {
                    s.ability.name == name
                        && s.ability.timing == timing
                        && match (s.ability.effect, expected_effect) {
                            (
                                AbilityEffect::BaseWeaponDamageBonus(a),
                                AbilityEffect::BaseWeaponDamageBonus(b),
                            ) => (a - b).abs() < 1e-9,
                            (
                                AbilityEffect::AttackerShieldMitigationBonus(a),
                                AbilityEffect::AttackerShieldMitigationBonus(b),
                            ) => (a - b).abs() < 1e-9,
                            (
                                AbilityEffect::ShieldRegenMaxFraction(a),
                                AbilityEffect::ShieldRegenMaxFraction(b),
                            ) => (a - b).abs() < 1e-9,
                            (
                                AbilityEffect::IsolyticDefenseBonus(a),
                                AbilityEffect::IsolyticDefenseBonus(b),
                            ) => (a - b).abs() < 1e-9,
                            _ => false,
                        }
                        && s.ability.condition == condition
                }),
                "missing or wrong Taunt seat {name}"
            );
        }

        // The Vindicator SHP launch row [71001] must not leak any Taunt (71002) row.
        let setup = ship_gated_setup_bonuses_from_catalogs(
            &[res_catalog],
            &rows,
            None,
            None,
            "the_vindicator",
            None,
            100,
        );
        assert!(setup.is_empty(), "Taunt rows leaked into setup: {setup:?}");
    }

    #[test]
    fn pve_temporal_apex_barrier_and_priority1_isolytic_defense_compile_with_exact_gates() {
        let res_catalog = crate::data::native_research_buffs::embedded_catalog();
        let rows = [
            entry(3_539_049_959, 1, None), // PvE Temporal Apex Barrier L1 (+150)
            entry(2_704_899_214, 1, None), // Priority 1: Isolytic Defense L1 (+0.05)
        ];
        let seats = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &rows,
            Some(4),
            None,
            0,
        );
        assert_eq!(seats.len(), 2);

        let apex_seat = seats
            .iter()
            .find(|s| s.ability.name == "native_66_3539049959")
            .expect("PvE Temporal Apex Barrier seat");
        assert!(matches!(
            apex_seat.ability.effect,
            AbilityEffect::ApexBarrierBonus(v) if (v - 150.0).abs() < 1e-12
        ));
        assert_eq!(
            apex_seat.ability.condition,
            Some(AbilityCondition::And(vec![
                AbilityCondition::And(vec![
                    AbilityCondition::DefenderIsNpcHostile,
                    AbilityCondition::Not(Box::new(AbilityCondition::DefenderShipTypeIs(
                        ShipType::Armada,
                    ))),
                ]),
                AbilityCondition::Not(Box::new(AbilityCondition::AttackerAtStation)),
                AbilityCondition::AttackerOfficerTalNotOnBridge,
            ]))
        );

        // Mark II (SS REVENANT) compiles only for ss_revenant against NPC Q-Continuum Armadas.
        let mk2_rows = [entry(2_784_440_724, 1, None)];
        let mk2_other_ship = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &mk2_rows,
            Some(4),
            Some("uss_enterprise"),
            0,
        );
        assert!(
            mk2_other_ship.is_empty(),
            "Mark II must not compile for non-Revenant ships"
        );
        let mk2_rev = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &mk2_rows,
            Some(4),
            Some("ss_revenant"),
            0,
        );
        assert_eq!(mk2_rev.len(), 1);
        assert_eq!(mk2_rev[0].ability.timing, TimingWindow::CombatBegin);
        assert!(matches!(
            mk2_rev[0].ability.effect,
            AbilityEffect::FlatShotsBonus(v) if (v - 10.0).abs() < 1e-12
        ));
        assert_eq!(
            mk2_rev[0].ability.condition,
            Some(AbilityCondition::And(vec![
                AbilityCondition::DefenderIsNpcHostile,
                AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                AbilityCondition::DefenderHullFactionIdIs(4_145_760_809),
            ]))
        );

        // Mark III (SS REVENANT) compiles only for ss_revenant against NPC Q-Continuum Armadas.
        let mk3_rows = [entry(2_017_706_284, 1, None)];
        let mk3_other_ship = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &mk3_rows,
            Some(4),
            Some("uss_enterprise"),
            0,
        );
        assert!(
            mk3_other_ship.is_empty(),
            "Mark III must not compile for non-Revenant ships"
        );
        let mk3_rev = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &mk3_rows,
            Some(4),
            Some("ss_revenant"),
            0,
        );
        assert_eq!(mk3_rev.len(), 1);
        assert!(matches!(
            mk3_rev[0].ability.effect,
            AbilityEffect::ApexBarrierBonus(v) if (v - 40_000.0).abs() < 1e-12
        ));
        assert_eq!(
            mk3_rev[0].ability.condition,
            Some(AbilityCondition::And(vec![
                AbilityCondition::DefenderIsNpcHostile,
                AbilityCondition::DefenderShipTypeIs(ShipType::Armada),
                AbilityCondition::DefenderHullFactionIdIs(4_145_760_809),
            ]))
        );

        let iso_def_seat = seats
            .iter()
            .find(|s| s.ability.name == "native_66_2704899214")
            .expect("Priority 1: Isolytic Defense seat");
        assert!(matches!(
            iso_def_seat.ability.effect,
            AbilityEffect::IsolyticDefenseBonus(v) if (v - 0.05).abs() < 1e-12
        ));
        assert_eq!(
            iso_def_seat.ability.condition,
            Some(AbilityCondition::DefenderIsNpcHostile)
        );
    }

    #[test]
    fn infusion_21d_consumable_compiles_when_active_and_ignores_expired() {
        let active = [entry(
            INFUSION_CONSUMABLE_21D_250_BID,
            63,
            Some(2_000_000_000),
        )];
        let seats = combat_start_infusion_seats_for_imported_buffs(&active, 1_900_000_000);
        assert_eq!(seats.len(), 1);
        assert_eq!(seats[0].ability.timing, TimingWindow::CombatBegin);
        assert!(matches!(
            seats[0].ability.effect,
            AbilityEffect::InfusionCapacitors(v) if (v - 250.0).abs() < 1e-12
        ));
        assert!(seats[0].ability.condition.is_some());

        let expired = [entry(
            INFUSION_CONSUMABLE_21D_250_BID,
            63,
            Some(1_800_000_000),
        )];
        assert!(combat_start_infusion_seats_for_imported_buffs(&expired, 1_900_000_000).is_empty());
        assert!(combat_start_infusion_seats_for_imported_buffs(&[], 1_900_000_000).is_empty());
    }

    #[test]
    fn surge_crit_damage_requires_grade_6_plus() {
        let rows = [entry(3_040_471_433, 5, None)];
        assert!(
            ship_gated_setup_bonuses_for_imported_buffs(
                &rows,
                Some(5),
                Some("federation"),
                "uss_enterprise_d",
                Some("explorer"),
                0,
            )
            .is_empty(),
            "Grade 5 ship must not receive Surge Critical Hit Damage [251]"
        );
        assert!(
            ship_gated_setup_bonuses_for_imported_buffs(
                &rows,
                None,
                Some("federation"),
                "uss_enterprise_d",
                Some("explorer"),
                0,
            )
            .is_empty(),
            "Unknown ship grade must not receive Surge Critical Hit Damage [251]"
        );
        let g6 = ship_gated_setup_bonuses_for_imported_buffs(
            &rows,
            Some(6),
            Some("federation"),
            "uss_enterprise_d",
            Some("explorer"),
            0,
        );
        assert!(
            (g6.get("crit_damage_flat").copied().unwrap_or(0.0) - 2.5).abs() < 1e-12,
            "Grade 6 ship should receive additive crit_damage_flat=2.5, got {g6:?}"
        );
    }

    #[test]
    fn conditional_crit_damage_research_and_building_seats_preserve_gates_and_quarantine() {
        use crate::data::profile::SupportBuffResearchGateState;

        let res_catalog = crate::data::native_research_buffs::embedded_catalog();
        let bld_catalog = crate::data::native_building_buffs::embedded_catalog();

        let res_rows = [
            // Newly mapped group 66 conditional BaseCritDamageBonus seats:
            entry(508_997_897, 5, None), // G5+ FKR PvE Crit Damage (+2.50)
            entry(4_007_314_572, 5, None), // 5★ Interceptor Susceptibility (Exp vs Int, +1.00)
            entry(3_490_750_994, 5, None), // 5★ Battleship Susceptibility (Int vs BS, +1.00)
            entry(3_100_322_836, 5, None), // 5★ Explorer Susceptibility (BS vs Exp, +1.00)
            entry(1_724_044_936, 5, None), // 5★ Explorer Vulnerability (G5+ vs Hostile Exp, +0.25)
            entry(3_143_667_832, 5, None), // 5★ Interceptor Vulnerability (G5+ vs Hostile Int, +0.25)
            entry(104_716_943, 5, None),   // 5★ Battleship Vulnerability (G5+ vs Hostile BS, +0.25)
            entry(929_907_248, 10, None),  // Federation Vulnerability (+0.15)
            entry(3_524_208_914, 10, None), // Klingon Vulnerability (+0.15)
            entry(4_155_256_588, 10, None), // Romulan Vulnerability (+0.15)
            entry(4_030_146_637, 5, None), // Swarm Crusher (+0.50)
            entry(1_624_645_617, 5, None), // Merciless Outlaw (Stella vs Eclipse, +0.40)
            entry(129_783_284, 5, None),   // Armada Attack Patterns (+0.50)
            entry(956_670_099, 1, None),   // Prime Armada Vulnerability (+0.50)
            entry(2_950_781_076, 5, None), // Group Juggernaut (+0.11)
            entry(3_312_903_433, 5, None), // 5★ Armada Vulnerability (+0.50)
            entry(150_568_606, 5, None),   // Borg Firing Patterns (Solo Armada, +0.18)
            entry(3_690_597_588, 5, None), // Solo Juggernaut (Solo Armada, +0.22)
            entry(1_706_292_061, 1, None), // Cybernetic Enhancements (Cerritos, +1.00)
            entry(826_568_834, 5, None),   // Uncommon Critical Damage vs Players (+0.22)
            entry(30_993_599, 5, None),    // Cutting Beam (Int vs Player, +0.26)
            entry(870_324_489, 5, None),   // PvP Critical Damage (FKR vs Player !AtStation, +0.50)
            entry(11_799_831, 5, None), // 6★ FKR PvP Critical Damage (G6+ FKR PvP !AtStation, +0.50)
            entry(3_067_488_031, 5, None), // The Deepest Cut (PvP R1-4, +0.70)
            entry(2_567_918_758, 4, None), // Cardassian Weakpoints (Assaults, +0.40)
            entry(1_859_485_140, 1, None), // Operation Zenith (Waves, +0.10)
            entry(3_613_142_172, 2, None), // Krenim Time Weapon (Armadas+Invading cond 69003 + state, +1.20)
            // Quarantined rows that must remain excluded:
            entry(354_511_677, 5, None), // Emerald Chain (unresolved cond 170)
            entry(3_654_148_510, 5, None), // From Hell's Heart (trig=16 on-crit stacking)
            entry(3_011_884_829, 5, None), // You Can't Outrun It (above 50% HHP cond 50)
            entry(3_659_275_401, 5, None), // Vigorous Salvo (Defiant + Group Armada)
            entry(3_188_132_597, 1, None), // Polaron Beam (Faction 2943562711, unverified)
            entry(3_295_882_711, 6, None), // 5★ Station Vulnerability
            entry(3_561_346_155, 5, None), // Rival Station Onslaught
            entry(4_072_816_531, 6, None), // 4★ Pillager Critical
        ];

        // Evaluate for a Grade 5 Explorer (Federation ship) with Cerritos active.
        let cerritos = SupportBuffResearchGateState {
            cerritos_support: true,
            ..Default::default()
        };
        let seats =
            combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates(
                res_catalog,
                66,
                &res_rows,
                Some(5),
                Some("uss_enterprise_d"),
                &cerritos,
                0,
            );
        assert_eq!(
            seats.len(),
            26,
            "all 26 non-Stella-specific mapped rows compile; Stella-only & quarantined stay out, got {}",
            seats.len()
        );
        for quarantined in [
            "native_66_354511677",
            "native_66_3654148510",
            "native_66_3011884829",
            "native_66_3659275401",
            "native_66_3188132597",
            "native_66_3295882711",
            "native_66_3561346155",
            "native_66_4072816531",
            "native_66_1624645617",
        ] {
            assert!(
                seats.iter().all(|s| s.ability.name != quarantined),
                "{quarantined} must not compile on Enterprise-D"
            );
        }

        // Sum compiled BaseCritDamageBonus against Federation Hostile Interceptor on G5 Fed Explorer.
        let fed_hostile_int = CombatContext {
            attacker_ship_type: ShipType::Explorer,
            attacker_owner_faction: OpponentFactionTag::Federation,
            defender_ship_type: ShipType::Interceptor,
            defender_is_npc_hostile: true,
            defender_is_player_ship: false,
            defender_hull_faction_id: 2_064_723_306,
            defender_faction: OpponentFactionTag::Federation,
            engagement_enemy_types: Arc::new(EnemyTypes(vec![EnemyType::RedMovingSpace])),
            ..combat_context()
        };
        let sum_for = |list: &[CrewSeatContext], ctx: &CombatContext| -> f64 {
            list.iter()
                .filter(|s| s.ability.condition.as_ref().is_none_or(|c| c.evaluate(ctx)))
                .filter_map(|s| match s.ability.effect {
                    AbilityEffect::BaseCritDamageBonus(v) => Some(v),
                    _ => None,
                })
                .sum()
        };
        // G5 Fed Exp vs Fed Hostile Int:
        //   508997897 (2.50) + 4007314572 (1.00) + 3143667832 (0.25) + 929907248 (0.15)
        //   + 1706292061 Cerritos (1.00) = 4.90
        let fed_total = sum_for(&seats, &fed_hostile_int);
        assert!(
            (fed_total - 4.90).abs() < 1e-12,
            "expected 4.90 vs Fed Hostile Interceptor with Cerritos, got {fed_total}"
        );

        // Against Solo Armada (Klingon) -> Armada + Solo Armada + G5 FKR PvE + Fed/Exp gates:
        //   508997897 (2.50) + 3524208914 (0.15) + 129783284 (0.50) + 956670099 (0.50)
        //   + 2950781076 (0.11) + 3312903433 (0.50) + 150568606 (0.18) + 3690597588 (0.22)
        //   + 1706292061 (1.00) = 5.66
        let solo_armada = CombatContext {
            attacker_ship_type: ShipType::Explorer,
            attacker_owner_faction: OpponentFactionTag::Federation,
            defender_ship_type: ShipType::Armada,
            defender_is_npc_hostile: true,
            defender_hull_faction_id: 4_153_667_145,
            defender_faction: OpponentFactionTag::Klingon,
            engagement_enemy_types: Arc::new(EnemyTypes(vec![EnemyType::SoloArmadas])),
            ..combat_context()
        };
        let solo_total = sum_for(&seats, &solo_armada);
        assert!(
            (solo_total - 5.66).abs() < 1e-12,
            "expected 5.66 vs Solo Armada without status states, got {solo_total}"
        );
        let solo_armada_burning = CombatContext {
            defender_burning_active: true,
            ..solo_armada.clone()
        };
        let solo_burning_total = sum_for(&seats, &solo_armada_burning);
        assert!(
            (solo_burning_total - 6.86).abs() < 1e-12,
            "Krenim Time Weapon (3613142172, rank 2 +1.20) must activate on Armada with Burning, got {solo_burning_total}"
        );
        let krenim = seats
            .iter()
            .find(|s| s.ability.name == "native_66_3613142172")
            .expect("Krenim Time Weapon seat");
        assert_eq!(krenim.ability.timing, TimingWindow::RoundStart);
        let invading_hb = CombatContext {
            defender_ship_type: ShipType::Battleship,
            defender_hull_breach_active: true,
            engagement_enemy_types: Arc::new(EnemyTypes(vec![EnemyType::InvadingEntities])),
            ..combat_context()
        };
        assert!(
            krenim
                .ability
                .condition
                .as_ref()
                .is_some_and(|c| c.evaluate(&invading_hb)),
            "Krenim Time Weapon must activate against Invading Entities with Hull Breach"
        );
        let non_armada_burning = CombatContext {
            defender_burning_active: true,
            ..fed_hostile_int.clone()
        };
        assert!(
            !krenim
                .ability
                .condition
                .as_ref()
                .is_some_and(|c| c.evaluate(&non_armada_burning)),
            "Krenim Time Weapon must stay inert against non-Armada non-Invading hostiles"
        );

        // PvP round 1 vs round 5 against Romulan Player (non-FKR Interceptor = no Cutting Beam, G5 = no 6★ PvP):
        let pvp_r1 = CombatContext {
            attacker_ship_type: ShipType::Explorer,
            attacker_owner_faction: OpponentFactionTag::Federation,
            defender_ship_type: ShipType::Interceptor,
            defender_is_npc_hostile: false,
            defender_is_player_ship: true,
            defender_faction: OpponentFactionTag::Romulan,
            ..combat_context()
        };
        let pvp_r5 = CombatContext {
            round_index: 5,
            ..pvp_r1.clone()
        };
        // R1: 4007314572 (1.00) + 4155256588 (0.15) + 1706292061 (1.00) + 826568834 (0.22)
        //   + 870324489 (0.50) + 3067488031 (0.70) = 3.57
        assert!((sum_for(&seats, &pvp_r1) - 3.57).abs() < 1e-12);
        // R5: The Deepest Cut (0.70) expires -> 2.87
        assert!((sum_for(&seats, &pvp_r5) - 2.87).abs() < 1e-12);

        // Grade 4 shuts off all 5★ gates (508997897, Susceptibilities, Vulnerabilities, 5★ Armada).
        let g4_no_cerritos =
            combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates(
                res_catalog,
                66,
                &res_rows,
                Some(4),
                Some("uss_dauntless"),
                &SupportBuffResearchGateState::default(),
                0,
            );
        assert!(
            g4_no_cerritos
                .iter()
                .all(|s| s.ability.name != "native_66_1706292061"),
            "Cerritos research must stay off without cerritos_support"
        );
        assert!(
            (sum_for(&g4_no_cerritos, &fed_hostile_int) - 0.15).abs() < 1e-12,
            "G4 ship vs Fed hostile only keeps Federation Vulnerability (0.15)"
        );

        // Stella activates Merciless Outlaw (1624645617, +0.40) against Eclipse (1750120904).
        let stella_seats =
            combat_start_research_and_building_seats_from_catalog_for_group_with_support_gates(
                res_catalog,
                66,
                &res_rows,
                Some(3),
                Some("stella"),
                &SupportBuffResearchGateState::default(),
                0,
            );
        let eclipse_ctx = CombatContext {
            defender_is_npc_hostile: true,
            defender_hull_faction_id: 1_750_120_904,
            ..combat_context()
        };
        assert!((sum_for(&stella_seats, &eclipse_ctx) - 0.40).abs() < 1e-12);

        // Building (group 68) CombatStart Crit Damage seats & launch non-duplication check.
        let bld_rows = [
            entry(3_012_721_624, 37, None), // Signal Observatory (G5+ FKR non-Armada hostile, +0.44)
            entry(3_126_787_878, 1, None),  // Explorer crit dmg (+0.40, launch setup only)
            entry(339_347_094, 1, None),    // Interceptor crit dmg (+0.40, launch setup only)
            entry(991_568_928, 1, None),    // Battleship crit dmg (+0.40, launch setup only)
            entry(1_328_584_071, 62, None), // Court of Q PvP (+2.60)
            entry(3_171_687_260, 61, None), // Signal Observatory PvP FKR (+0.50)
        ];
        // Conditional PvE/PvP building rows must stay out of launch setup; class-only 3126787878
        // enters launch setup (+0.40) and must NOT duplicate as a CombatStart seat.
        let bld_setup = crate::data::native_building_buffs::bonuses_for_imported_buffs(
            &bld_rows,
            Some("explorer"),
            None,
            0,
        );
        assert!(
            (bld_setup.get("crit_damage_flat").copied().unwrap_or(0.0) - 0.40).abs() < 1e-12
                && bld_setup.len() == 1,
            "Only class-only Explorer building row (0.40) belongs in launch setup, got {bld_setup:?}"
        );
        let bld_seats = combat_start_research_and_building_seats_from_catalog_for_group(
            bld_catalog,
            68,
            &bld_rows,
            Some(5),
            Some("uss_enterprise_d"),
            0,
        );
        assert_eq!(bld_seats.len(), 3);
        assert!((sum_for(&bld_seats, &fed_hostile_int) - 0.44).abs() < 1e-12);
        assert!((sum_for(&bld_seats, &solo_armada) - 0.0).abs() < 1e-12);
        assert!((sum_for(&bld_seats, &pvp_r1) - 3.10).abs() < 1e-12);
    }

    #[test]
    fn armada_isolytic_crit_chance_defense_and_piercing_seats_preserve_gates() {
        let res_catalog = crate::data::native_research_buffs::embedded_catalog();
        let con_catalog = embedded_catalog();

        let res_rows = [
            // Group 66 Armada Isolytic Damage (mod=707, op=1, conds=[129])
            entry(499_314_272, 1, None),   // Malkothian Spirits (+0.015)
            entry(1_559_503_198, 1, None), // Isolytic Battering Ram (+0.01)
            entry(3_882_034_536, 1, None), // Isolytic Damage vs Armadas (+0.04)
            // Group 66 Armada Crit Chance (mod=9, op=1, conds=[129]/[129,176])
            entry(4_269_757_229, 5, None), // Armada Targeting (+0.05)
            entry(1_692_687_083, 1, None), // Armada Stakeout (+0.005)
            entry(307_315_449, 5, None),   // 5★ Armada Critical Chance (+0.025, Grade 5+)
            // Group 66 Armada Defenses (mod=73, op=3, conds=[129])
            entry(3_088_922_425, 10, None), // Obviate Armadas (+2.5)
            entry(3_511_580_583, 10, None), // Adaptive Armada Defense (+3.0)
            entry(3_931_277_189, 10, None), // Armada Defenses (+0.9)
            // Group 66 Armada Piercing (mod=7 / mod=74, op=3, conds=[129])
            entry(2_635_530_373, 10, None), // Armada Armor Piercing (+1.0)
            entry(3_058_907_679, 1, None),  // The Killing Game (+0.28)
        ];
        let con_rows = [
            // Group 116 Armada Isolytic Damage (mod=707, op=1, conds=[129])
            entry(495_930_496, 64, None),   // +0.15
            entry(1_465_286_559, 64, None), // +0.10
            entry(1_620_437_919, 64, None), // +0.25
            entry(2_676_803_483, 64, None), // +0.19
        ];

        let g4_res = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &res_rows,
            Some(4),
            Some("ss_revenant"),
            0,
        );
        let g5_res = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &res_rows,
            Some(5),
            Some("uss_enterprise_d"),
            0,
        );
        let con_seats = combat_start_offense_seats_from_catalog(con_catalog, &con_rows, 0);
        assert_eq!(g4_res.len(), 11);
        assert_eq!(g5_res.len(), 11);
        assert_eq!(con_seats.len(), 4);

        let armada_ctx = CombatContext {
            defender_is_npc_hostile: true,
            defender_is_player_ship: false,
            defender_ship_type: ShipType::Armada,
            ..combat_context()
        };
        let non_armada_ctx = CombatContext {
            defender_is_npc_hostile: true,
            defender_is_player_ship: false,
            defender_ship_type: ShipType::Battleship,
            ..combat_context()
        };
        let pvp_ctx = CombatContext {
            defender_is_npc_hostile: false,
            defender_is_player_ship: true,
            defender_ship_type: ShipType::Battleship,
            ..combat_context()
        };

        fn active_seats<'a>(
            list: &'a [CrewSeatContext],
            ctx: &CombatContext,
        ) -> Vec<&'a AbilityEffect> {
            list.iter()
                .filter(|s| s.ability.condition.as_ref().is_none_or(|c| c.evaluate(ctx)))
                .map(|s| &s.ability.effect)
                .collect()
        }

        // Non-Armada hostile and PvP must activate zero Armada seats.
        for inert_ctx in [&non_armada_ctx, &pvp_ctx] {
            assert!(active_seats(&g4_res, inert_ctx).is_empty());
            assert!(active_seats(&g5_res, inert_ctx).is_empty());
            assert!(active_seats(&con_seats, inert_ctx).is_empty());
        }

        // Against Armadas: check exact totals for G4 vs G5 and Group 116.
        let sum_iso = |list: &[CrewSeatContext]| -> f64 {
            active_seats(list, &armada_ctx)
                .into_iter()
                .filter_map(|e| match e {
                    AbilityEffect::IsolyticDamageBonus(v) => Some(*v),
                    _ => None,
                })
                .sum()
        };
        let sum_crit_ch = |list: &[CrewSeatContext]| -> f64 {
            active_seats(list, &armada_ctx)
                .into_iter()
                .filter_map(|e| match e {
                    AbilityEffect::CritChanceBonus(v) => Some(*v),
                    _ => None,
                })
                .sum()
        };
        let sum_def = |list: &[CrewSeatContext]| -> f64 {
            active_seats(list, &armada_ctx)
                .into_iter()
                .filter_map(|e| match e {
                    AbilityEffect::BaseMitigationStatsBonus(v) => Some(*v),
                    _ => None,
                })
                .sum()
        };
        let sum_ap = |list: &[CrewSeatContext]| -> f64 {
            active_seats(list, &armada_ctx)
                .into_iter()
                .filter_map(|e| match e {
                    AbilityEffect::BaseArmorPiercingBonus(v) => Some(*v),
                    _ => None,
                })
                .sum()
        };
        let sum_all_pierce = |list: &[CrewSeatContext]| -> f64 {
            active_seats(list, &armada_ctx)
                .into_iter()
                .filter_map(|e| match e {
                    AbilityEffect::BasePiercingStatsBonus(v) => Some(*v),
                    _ => None,
                })
                .sum()
        };

        assert!((sum_iso(&g4_res) - 0.065).abs() < 1e-12);
        assert!((sum_iso(&con_seats) - 0.69).abs() < 1e-12);
        assert!(
            (sum_crit_ch(&g4_res) - 0.055).abs() < 1e-12,
            "Grade 4 ship must exclude 5★ Armada Critical Chance"
        );
        assert!(
            (sum_crit_ch(&g5_res) - 0.080).abs() < 1e-12,
            "Grade 5 ship must include 5★ Armada Critical Chance (+0.025)"
        );
        assert!((sum_def(&g4_res) - 6.4).abs() < 1e-12);
        assert!((sum_ap(&g4_res) - 1.0).abs() < 1e-12);
        assert!((sum_all_pierce(&g4_res) - 0.28).abs() < 1e-12);
    }

    #[test]
    fn armada_weapon_damage_piercing_defenses_and_apex_barrier_compile_cleanly_without_duplication()
    {
        let res_catalog = crate::data::native_research_buffs::embedded_catalog();
        let bld_catalog = crate::data::native_building_buffs::embedded_catalog();
        let con_catalog = embedded_catalog();

        // Batch 1: Group 66 general/FKR/Explorer/faction Armada WD + Group 68 Tactical Deck
        // (1137049964) while Group 68 Armada Control Center (3401661757) stays excluded.
        let res_wd = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &[
                entry(109_818_128, 1, None),   // Prime Armada Damage [129] -> +1.0
                entry(3_468_480_474, 1, None), // Faction Armada Stratagem [129, 240]
                entry(712_360_807, 1, None),   // Boldy Go [0, 129] -> +2.0 Explorer vs Armada
                entry(867_871_825, 1, None),   // Fed Armada Defects [17, 129]
                entry(2_224_069_030, 1, None), // 5★ Fed Armada Defects [17, 129, 176]
                entry(4_175_938_326, 1, None), // Explorer Plasma Conduits [0, 17, 129] Cardassian
            ],
            Some(5),
            Some("uss_enterprise_d"),
            0,
        );
        assert_eq!(res_wd.len(), 6);
        assert!(res_wd
            .iter()
            .all(|s| matches!(s.ability.effect, AbilityEffect::BaseWeaponDamageBonus(_))));

        let bld_wd = combat_start_research_and_building_seats_from_catalog_for_group(
            bld_catalog,
            68,
            &[
                entry(1_137_049_964, 1, None), // Tactical Deck Cardassian Armada WD (+0.10)
                entry(3_401_661_757, 5, None), // Armada Control Center — must NOT emit seat
            ],
            Some(5),
            None,
            0,
        );
        assert_eq!(bld_wd.len(), 1);
        assert_eq!(bld_wd[0].ability.name, "native_68_1137049964");
        assert!(matches!(
            bld_wd[0].ability.effect,
            AbilityEffect::BaseWeaponDamageBonus(v) if (v - 0.10).abs() < 1e-12
        ));

        let con_wd = combat_start_offense_seats_from_catalog(
            con_catalog,
            &[
                entry(297_860_505, 64, None),   // +5.70
                entry(1_492_280_523, 64, None), // +7.50
            ],
            0,
        );
        assert_eq!(con_wd.len(), 2);
        let con_wd_sum: f64 = con_wd
            .iter()
            .filter_map(|s| match s.ability.effect {
                AbilityEffect::BaseWeaponDamageBonus(v) => Some(v),
                _ => None,
            })
            .sum();
        assert!((con_wd_sum - 13.20).abs() < 1e-12);

        // Batch 2: Single-axis Shield Piercing & Accuracy + Assault/Takeover/faction piercing & defenses.
        let pierce_and_def = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &[
                entry(3_035_764_814, 2, None), // Armada Shield Piercing (+0.2)
                entry(3_680_634_033, 3, None), // Armada Accuracy (+0.3)
                entry(673_716_117, 1, None),   // 5★ Explorer Targeting Array (+0.8)
                entry(1_334_510_254, 1, None), // 5★ Battleship Shield Piercing (+0.8)
                entry(1_284_017_479, 1, None), // Cardassian Armor Schematics (Assaults, +0.3)
                entry(3_282_480_754, 1, None), // Territory Piercing (Takeover, +0.3)
                entry(1_407_234_564, 1, None), // Anarchist Weaponry (Eclipse, +0.5)
                entry(2_610_190_811, 1, None), // Fed Vulnerabilities (PvP, +0.2)
                entry(2_788_053_878, 1, None), // Sisko's Tenacity (Fed vs Cardassian Armada, +0.3)
                entry(3_379_715_801, 1, None), // O'Brien's Ingenuity (Fed vs Cardassian Armada def, +0.3)
                entry(793_645_538, 1, None),   // Cardassian Station Mitigation (+0.5)
                entry(3_877_138_549, 1, None), // Explorer Counterpoint (+0.4)
            ],
            Some(5),
            None,
            0,
        );
        assert_eq!(pierce_and_def.len(), 12);
        assert!(pierce_and_def.iter().any(|s| {
            s.ability.name == "native_66_3035764814"
                && matches!(s.ability.effect, AbilityEffect::BaseShieldPiercingBonus(v) if (v - 0.2).abs() < 1e-12)
        }));
        assert!(pierce_and_def.iter().any(|s| {
            s.ability.name == "native_66_3680634033"
                && matches!(s.ability.effect, AbilityEffect::BaseAccuracyBonus(v) if (v - 0.3).abs() < 1e-12)
        }));
        assert!(pierce_and_def.iter().any(|s| {
            s.ability.name == "native_66_673716117"
                && matches!(s.ability.effect, AbilityEffect::BaseAccuracyBonus(v) if (v - 0.8).abs() < 1e-12)
        }));
        assert!(pierce_and_def.iter().any(|s| {
            s.ability.name == "native_66_1334510254"
                && matches!(s.ability.effect, AbilityEffect::BaseShieldPiercingBonus(v) if (v - 0.8).abs() < 1e-12)
        }));

        // Batch 3: Group 66 & Group 116 conditional Apex Barrier (Monaveen archive BIDs skipped!).
        let res_apex = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &[
                entry(11_214_279, 1, None),    // Premium Interceptor PvP Apex (+300)
                entry(29_725_734, 1, None),    // Mirror Hostiles Apex (+100)
                entry(543_059_165, 1, None),   // OGN TC PvE Apex (+1000)
                entry(3_663_216_413, 1, None), // Aggregation Apex (+2700)
                entry(793_369_997, 1, None),   // Dauntless Active Apex (+1000)
                entry(3_217_769_440, 1, None), // Vengeful Defense RoundStart (+100)
                entry(79_281_386, 1, None),    // Emperor Georgiou's Sword Burning (+250)
                entry(2_161_312_662, 1, None), // Classic Phaser Hull Breach (+250)
                entry(2_515_924_664, 1, None), // Sarek's Vulcan Necklace Morale (+250)
                entry(418_687_764, 1, None),   // Unknown cond 91002 — stays quarantined!
            ],
            Some(5),
            Some("uss_dauntless"),
            0,
        );
        assert_eq!(res_apex.len(), 9);
        assert!(res_apex.iter().all(|s| {
            matches!(s.ability.effect, AbilityEffect::ApexBarrierBonus(_))
                && s.ability.name != "native_66_418687764"
        }));
        assert!(is_compiled_conditional_apex_research_buff(
            res_catalog,
            11_214_279
        ));
        assert!(is_compiled_conditional_apex_research_buff(
            res_catalog,
            29_725_734
        ));
        assert!(!is_compiled_conditional_apex_research_buff(
            res_catalog,
            418_687_764
        ));

        let con_apex = combat_start_apex_seats_for_imported_buffs(
            &[
                entry(143_261_594, 1, None),   // Group 116 PvP space (+2500)
                entry(249_883_926, 1, None),   // Group 116 PvP space no-Tal (+1000)
                entry(1_157_216_071, 1, None), // Group 116 non-Armada hostile (+1500)
                entry(539_323_188, 1, None),   // Group 116 non-Armada hostile no-Tal (+600)
                entry(313_675_470, 1, None),   // Group 116 non-Armada space no-Tal (+20)
                entry(487_851_441, 1, None),   // Monaveen archive — must NOT duplicate here!
                entry(2_926_959_017, 1, None), // Unknown cond 59 — stays quarantined!
            ],
            Some("uss_enterprise_d"),
            false,
            0,
        );
        assert_eq!(con_apex.len(), 5);
        assert!(!con_apex
            .iter()
            .any(|s| s.ability.name == "native_116_487851441"));
        assert!(!con_apex
            .iter()
            .any(|s| s.ability.name == "native_116_2926959017"));

        // 2026-12-29 live validation batch: NSEA Protector Apex Barrier (707027611),
        // Krenim Squadron Apex Barrier (3611224086) & WD (1567481980), general
        // InvadingEntities WD (936539449), and Serene Squall Apex Barrier (2600848580)
        // marked compiled without duplicating transogen.rs.
        let nsea_seats = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &[entry(707_027_611, 1, None)],
            Some(4),
            Some("nsea_protector"),
            0,
        );
        assert_eq!(nsea_seats.len(), 1);
        assert!(matches!(
            nsea_seats[0].ability.effect,
            AbilityEffect::ApexBarrierBonus(v) if (v - 50.0).abs() < 1e-9
        ));
        assert!(
            combat_start_research_and_building_seats_from_catalog_for_group(
                res_catalog,
                66,
                &[entry(707_027_611, 1, None)],
                Some(4),
                Some("vi_dar_talios"),
                0,
            )
            .is_empty(),
            "707027611 must require nsea_protector"
        );

        let squall_seats = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &[entry(2_600_848_580, 3, None)],
            Some(3),
            Some("serene_squall"),
            0,
        );
        assert!(
            squall_seats.is_empty(),
            "2600848580 is compiled in optimizer::transogen and must not duplicate here"
        );

        let krenim_seats = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &[
                entry(3_611_224_086, 10, None), // Krenim Squadron Apex Barrier (+8000 at R10)
                entry(1_567_481_980, 1, None),  // Krenim Squadron WD
                entry(936_539_449, 1, None),    // General InvadingEntities WD
            ],
            Some(5),
            Some("uss_relativity"),
            0,
        );
        assert_eq!(krenim_seats.len(), 3);
        let krenim_apex = krenim_seats
            .iter()
            .find(|s| s.ability.name == "native_66_3611224086")
            .expect("Krenim Squadron Apex Barrier seat");
        assert!(matches!(
            krenim_apex.ability.effect,
            AbilityEffect::ApexBarrierBonus(v) if (v - 8000.0).abs() < 1e-9
        ));
        let mut krenim_ctx = combat_context();
        krenim_ctx.defender_hull_faction_id = 3_522_167_047;
        krenim_ctx.engagement_enemy_types = EnemyTypes::single(EnemyType::InvadingEntities).into();
        krenim_ctx.attacker_tal_assigned_captain_or_bridge = false;
        assert!(krenim_apex
            .ability
            .condition
            .as_ref()
            .unwrap()
            .evaluate(&krenim_ctx));
        krenim_ctx.attacker_tal_assigned_captain_or_bridge = true;
        assert!(!krenim_apex
            .ability
            .condition
            .as_ref()
            .unwrap()
            .evaluate(&krenim_ctx));
        krenim_ctx.attacker_tal_assigned_captain_or_bridge = false;
        krenim_ctx.engagement_enemy_types = EnemyTypes::single(EnemyType::GroupArmadas).into();
        assert!(!krenim_apex
            .ability
            .condition
            .as_ref()
            .unwrap()
            .evaluate(&krenim_ctx));

        for bid in [707_027_611, 2_600_848_580, 3_611_224_086] {
            assert!(
                is_compiled_conditional_apex_research_buff(res_catalog, bid),
                "expected {bid} to be marked compiled conditional apex research"
            );
        }
    }

    #[test]
    fn polaron_calibration_group66_fkr_pve_dti_plaque_and_g5_weapon_seats_compile() {
        let res_catalog = crate::data::native_research_buffs::embedded_catalog();
        let active = [
            entry(1_271_469_369, 2, None), // G5+ FKR PvE Damage [27, 176, 240] -> +14.0
            entry(1_732_846_278, 3, None), // DTI Plaque [69003] -> +15.0
            entry(2_833_953_031, 10, None), // 5★ Energy Blast [39, 176] -> +1.5 Energy
            entry(3_489_358_748, 10, None), // 5★ Kinetic Shockwave [40, 176] -> +1.5 Kinetic
            entry(4_113_185_067, 4, None), // G5+ FKR PvE Mitigation [27, 176, 240] -> +10.0
            entry(3_087_616_214, 4, None), // G5+ FKR PvE Isolytic Damage [27, 176, 240] -> +1.80
            entry(2_621_674_186, 15, None), // Tachyon Hostile Eruption [27, 240] -> +0.10
        ];
        let seats_g5 = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &active,
            Some(5),
            Some("uss_enterprise_d"),
            0,
        );
        assert_eq!(seats_g5.len(), 7);

        let mut fkr_squadron = combat_context();
        fkr_squadron.attacker_owner_faction = OpponentFactionTag::Federation;
        fkr_squadron.defender_is_npc_hostile = true;
        fkr_squadron.defender_ship_type = ShipType::Survey;
        fkr_squadron.engagement_enemy_types =
            EnemyTypes::single(EnemyType::InvadingEntities).into();

        // All 7 seats evaluate true for G5 Federation ship vs InvadingEntities Solo Squadron.
        for seat in &seats_g5 {
            assert!(
                seat.ability
                    .condition
                    .as_ref()
                    .is_none_or(|c| c.evaluate(&fkr_squadron)),
                "expected {} to activate for G5 FKR vs Solo Squadron",
                seat.ability.name
            );
        }

        // Verify exact effects & scopes.
        let find = |name: &str| {
            seats_g5
                .iter()
                .find(|s| s.ability.name == name)
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        assert_eq!(
            find("native_66_1271469369").ability.effect,
            AbilityEffect::BaseWeaponDamageBonus(14.0)
        );
        assert_eq!(
            find("native_66_1732846278").ability.effect,
            AbilityEffect::BaseWeaponDamageBonus(15.0)
        );
        assert_eq!(
            find("native_66_2833953031").ability.weapon_scope,
            WeaponTypeScope::EnergyOnly
        );
        assert_eq!(
            find("native_66_3489358748").ability.weapon_scope,
            WeaponTypeScope::KineticOnly
        );
        assert_eq!(
            find("native_66_4113185067").ability.effect,
            AbilityEffect::BaseMitigationStatsBonus(10.0)
        );
        assert_eq!(
            find("native_66_3087616214").ability.effect,
            AbilityEffect::IsolyticDamageBonus(1.8)
        );
        assert_eq!(
            find("native_66_2621674186").ability.effect,
            AbilityEffect::IsolyticDamageBonus(0.1)
        );

        // DTI Plaque [69003] must NOT fire against a regular non-Armada moving red hostile.
        let mut red_ctx = fkr_squadron.clone();
        red_ctx.engagement_enemy_types = EnemyTypes::single(EnemyType::RedMovingSpace).into();
        assert!(!find("native_66_1732846278")
            .ability
            .condition
            .as_ref()
            .unwrap()
            .evaluate(&red_ctx));

        // Grade 4 ship must fail the G5+ [176] seats while still activating Tachyon Hostile Eruption [27, 240].
        let seats_g4 = combat_start_research_and_building_seats_from_catalog_for_group(
            res_catalog,
            66,
            &active,
            Some(4),
            Some("uss_enterprise"),
            0,
        );
        let eval_g4 = |name: &str| {
            seats_g4
                .iter()
                .find(|s| s.ability.name == name)
                .unwrap()
                .ability
                .condition
                .as_ref()
                .unwrap()
                .evaluate(&fkr_squadron)
        };
        assert!(!eval_g4("native_66_1271469369"));
        assert!(!eval_g4("native_66_2833953031"));
        assert!(!eval_g4("native_66_3489358748"));
        assert!(!eval_g4("native_66_4113185067"));
        assert!(!eval_g4("native_66_3087616214"));
        assert!(eval_g4("native_66_2621674186"));
        assert!(eval_g4("native_66_1732846278"));

        // Non-FKR ship must fail the [240] seats.
        let mut non_fkr = fkr_squadron.clone();
        non_fkr.attacker_owner_faction = OpponentFactionTag::Borg;
        assert!(!find("native_66_1271469369")
            .ability
            .condition
            .as_ref()
            .unwrap()
            .evaluate(&non_fkr));
        assert!(!find("native_66_3087616214")
            .ability
            .condition
            .as_ref()
            .unwrap()
            .evaluate(&non_fkr));
        assert!(!find("native_66_2621674186")
            .ability
            .condition
            .as_ref()
            .unwrap()
            .evaluate(&non_fkr));
        assert!(!find("native_66_4113185067")
            .ability
            .condition
            .as_ref()
            .unwrap()
            .evaluate(&non_fkr));
    }

    #[test]
    fn ship_gated_setup_bonuses_includes_faction_isolytic_damage_research() {
        let active = [
            entry(613_511_856, 10, None),  // Baleful Tactics [124] Federation +0.30
            entry(4_206_468_573, 5, None), // Tan Qalanq's Edge [125] Romulan +0.13
            entry(369_533_179, 2, None),   // De-lak DOH! [126] Klingon +0.07
        ];
        let fed = ship_gated_setup_bonuses_for_imported_buffs(
            &active,
            Some(5),
            Some("federation"),
            "uss_enterprise_d",
            Some("explorer"),
            0,
        );
        assert!((fed["isolytic_damage"] - 0.30).abs() < 1e-12);

        let rom = ship_gated_setup_bonuses_for_imported_buffs(
            &active,
            Some(5),
            Some("romulan"),
            "augur",
            Some("battleship"),
            0,
        );
        assert!((rom["isolytic_damage"] - 0.13).abs() < 1e-12);

        let klg = ship_gated_setup_bonuses_for_imported_buffs(
            &active,
            Some(5),
            Some("klingon"),
            "d4",
            Some("interceptor"),
            0,
        );
        assert!((klg["isolytic_damage"] - 0.07).abs() < 1e-12);

        let borg = ship_gated_setup_bonuses_for_imported_buffs(
            &active,
            Some(5),
            Some("borg"),
            "borg_cube",
            Some("battleship"),
            0,
        );
        assert!(!borg.contains_key("isolytic_damage"));
    }
}
