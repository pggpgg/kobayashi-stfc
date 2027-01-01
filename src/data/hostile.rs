//! Hostile data: normalized combat stats for hostiles (from data.stfc.space or manual).
//! Used to build DefenderStats + hull + ShipType when resolving by name/id.
//!
//! **Display names:** `normalize_hostiles_stfc_space` resolves `hostile_name` via
//! [`crate::data::hostile_loca::resolve_hostile_display_name`] (the same `loca_id` → string map used
//! by the `/api/hostiles` `display_name` field); falls back to `Hostile {id}` for ids with no match.
//!
//! **Defender faction tag (`opponent_faction_tag`):** Maps `faction.id` (from `summary-hostile`) and
//! `faction.loca_id` (aligns with `translations-factions.json` `faction_name` rows) to
//! [`crate::combat::OpponentFactionTag`] for ship abilities that gate on defender faction.
//! High-volume ids/locas are listed in [`opponent_faction_from_upstream_id`] and
//! [`opponent_faction_from_faction_loca_id`]. Factions without a combat tag (e.g. Q-Continuum, Exiles,
//! Node, Orion, Eclipse, Maverick, Krenim, Apex Raiders, Transogen, Aggregation) intentionally resolve
//! to [`OpponentFactionTag::Unknown`] (faction-gated abilities do not fire).

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::combat::types::enemy_type_to_key;
use crate::combat::{
    pierce_damage_through_bonus, AttackerStats, DefenderStats, EnemyType, EnemyTypes,
    OpponentFactionTag, ShipType, WeaponStats, WeaponType,
};
use crate::data::upstream_hostile_ship_type::upstream_hostile_ship_type_profile;

/// Upstream Q-Continuum faction id (`loca_id: 72000`; Q's Trial encounters).
pub const Q_CONTINUUM_FACTION_ID: i64 = 4_145_760_809;
/// Upstream Cardassian Outpost faction id (`loca_id: 84001`; Cardassian Solo Outposts + Galor-Class Warship Retaliators).
pub const OUTPOST_CARDASSIAN_FACTION_ID: i64 = 880_952_928;
/// Upstream Borg Outpost faction id (`loca_id: 84003`; Borg Solo Outposts + Assimilated Galor-Class Retaliators).
pub const OUTPOST_BORG_FACTION_ID: i64 = 2_706_737_293;
/// Upstream Node Outpost faction id (`loca_id: 84002`; Node Solo Outposts + Controlled Galor-Class Retaliators).
pub const OUTPOST_NODE_FACTION_ID: i64 = 4_269_128_921;

/// True when upstream hostile metadata identifies an Outpost Retaliation Attacker
/// (`Galor-Class Warship`, `Controlled Galor-Class`, `Assimilated Galor-Class` and Elite variants —
/// `count: 0`, 100% system overlap with Solo Outposts, paired ability `loca_id`s 84504–84507).
///
/// The three L51 `Galor-Class Warship` rows of `loca_id` 84504..=84506 carry no faction upstream
/// (`faction.id` -1) but drop the "Outpost Retaliation Medal", so that exact pairing is accepted too.
pub fn is_verified_outpost_retaliator(
    is_outpost: bool,
    faction_id: Option<i64>,
    loca_id: Option<u64>,
) -> bool {
    !is_outpost
        && ((matches!(
            faction_id,
            Some(OUTPOST_CARDASSIAN_FACTION_ID | OUTPOST_BORG_FACTION_ID | OUTPOST_NODE_FACTION_ID)
        ) && matches!(loca_id, Some(84_504..=84_515 | 85_503..=85_511)))
            || (faction_id == Some(-1) && matches!(loca_id, Some(84_504..=84_506))))
}

/// True when upstream hostile metadata identifies a ship that only appears inside Wave Defense
/// encounters: an empty `systems` list together with a curated `loca_id`.
///
/// Both halves are required. The same `loca_id`s 63050, 64053, 65100 and 67100..=67103 also exist
/// on rows with systems (ordinary moving hostiles), and other families with empty `systems`
/// (for example Surgewalkers, 83900) are not wave ships.
pub fn is_verified_wave_defense_hostile(loca_id: Option<u64>, systems_is_empty: bool) -> bool {
    systems_is_empty
        && matches!(
            loca_id,
            Some(
                90_504..=90_512
                | 67_100..=67_103
                | 61_300..=61_309
                | 65_100
                | 63_050
                | 64_053
                | 77_200
                | 76_200
                | 76_201
                | 91_500,
            )
        )
}

/// True when upstream hostile metadata identifies a curated Solo Armada target
/// (`upstream_ship_type == 1`, `!is_outpost`, verified upstream `loca_id`).
///
/// Explicitly excludes Outposts (`is_outpost == true`), Group/Formation Armadas
/// (`Borg Cube` 8100..=8105, `Formation Armada` 54201/57201, `Arena Armada` 71952,
/// `Borg Polygon` 73053..=73055, etc.).
pub fn is_verified_solo_armada_target(
    upstream_ship_type: u32,
    is_outpost: bool,
    loca_id: Option<u64>,
) -> bool {
    !is_outpost
        && upstream_hostile_ship_type_profile(upstream_ship_type).is_armada_target
        && matches!(
            loca_id,
            // Dominion Solo Armadas: Jem'Hadar Flagship (47050), Vanguard Flagship (47051), Dreadnought Flagship (47052)
            Some(47_050..=47_052)
                // Borg Solo Armadas: Borg Sphere (50050), Borg Recon Sphere (50051).
                // Borg Expansion Cube (51050) is a Group Armada: Update 51 patch notes.
                | Some(50_050..=50_051)
                // Automated Shipyard (58052): "new Solo Armadas", Update 58 patch notes.
                | Some(58_052)
                // Starfleet Aegis Station, Klingon War Forge, Romulan Sedes Virtutis: G6 FKR Solo
                // Armadas (Update 70 patch notes; they drop "G6 Solo Armada Credits").
                | Some(66_101..=66_103 | 66_201..=66_203 | 66_301..=66_303)
                // Q-Continuum Borg Type 03 Solo Armadas: Borg Type 03.0 (73050), 03.1 (73051), 03.2 (73052)
                // Drop `Resource_SSRevenant_Single_Slot_SA_Credits` ("Borg Type 03 Solo Armada Credits").
                | Some(73_050..=73_052)
                // Conqueror Borg Solo Armadas (Common / Uncommon / Rare)
                | Some(88_050..=88_052)
                // Arena Solo Armada (71952 Arena Armada stays GroupArmadas)
                | Some(71_953)
        )
}

/// Upstream Krenim faction id (`loca_id: 74000`; Krenim Solo Squadrons & Temporal Dreadnoughts).
pub const KRENIM_FACTION_ID: i64 = 3_522_167_047;

/// True when upstream hostile metadata identifies a curated Invading Entity / Solo Squadron target:
/// - Krenim Solo Squadrons (`Static Krenim Warships` `74101`, `Charged Krenim Warships` `74102`)
/// - Federation / Klingon / Romulan Polaron Solo Squadrons (`97100..=97102`); the multi-player
///   Polaron Raid Squadrons (`97200..=97302`) stay Group Armadas.
///
/// Live-verified on L50 *Static Krenim Warships* (`2083082037`) and 6 fights on L53 *Federation
/// Polaron Solo Squadron* (`3231977959`): Solo Squadrons fire `cond 69001` (`InvadingEntities`),
/// `cond 69003` (`Armadas & Squadrons`), and `TargetNotArmada` buffs (`1238401736` +800 and
/// `3539049959` +300 Apex Barrier, `Defensive Tactics` -30% kinetic damage, `Premium Hostile
/// Combat Hull Repair` +8%), and are NOT affected by Armada-specific buffs (`Deanna Troi` captain,
/// `Zefram Cochrane` below decks, `Combat Hull Repair vs Solo Armadas`). Temporal Dreadnoughts
/// (`75201..=75203`) remain Group Armadas.
pub fn is_verified_invading_entity_target(
    upstream_ship_type: u32,
    is_outpost: bool,
    faction_id: Option<i64>,
    loca_id: Option<u64>,
) -> bool {
    !is_outpost
        && upstream_hostile_ship_type_profile(upstream_ship_type).is_armada_target
        && ((faction_id == Some(KRENIM_FACTION_ID) && matches!(loca_id, Some(74_101 | 74_102)))
            || matches!(loca_id, Some(97_100..=97_102)))
}

/// True when upstream hostile metadata identifies a curated Q-Continuum Group Armada target:
/// Borg Polygon 1.0 (`73053`), Borg Polygon 1.1 (`73054`), and Borg Polygon 1.2 (`73055`),
/// which drop `Resource_SSRevenant_Group_Armada_Credits` ("Borg Polygon Group Armada Credits").
pub fn is_verified_q_continuum_group_armada_target(
    upstream_ship_type: u32,
    is_outpost: bool,
    loca_id: Option<u64>,
) -> bool {
    !is_outpost
        && upstream_hostile_ship_type_profile(upstream_ship_type).is_armada_target
        && matches!(loca_id, Some(73_053..=73_055))
}

/// Pure auto-inference for an NPC hostile's intrinsic base [`EnemyType`] from upstream fields.
///
/// Precedence prevents dead branches where `upstream_ship_type == 1` overlaps with Outposts
/// (all 55 `is_outpost: true` rows), curated Solo/Group Armadas (including Q-Continuum Borg
/// Type 03 Solo Armadas and Borg Polygon Group Armadas), and remaining Q's Trials:
/// 1. `is_outpost == true` → [`EnemyType::OutpostArmadas`] (strictly before solo heuristics)
/// 2. Verified Outpost Retaliation Attackers → [`EnemyType::OutpostRetaliationAttackers`]
///    then verified Wave Defense ships (empty `systems` + curated `loca_id`) → [`EnemyType::Waves`]
/// 3. Verified Curated Solo Armadas → [`EnemyType::SoloArmadas`] (includes Borg Type 03.0–03.2)
/// 4. Verified Q-Continuum Group Armadas → [`EnemyType::GroupArmadas`] (Borg Polygon 1.0–1.2)
/// 5. Verified Invading Entities / Solo Squadrons → [`EnemyType::InvadingEntities`]
///    (Static / Charged Krenim Warships `74101..=74102`, Polaron Solo Squadrons `97100..=97102`)
/// 6. Remaining Q-Continuum faction (`4145760809`) → [`EnemyType::QTrial`]
/// 7. Remaining armada targets (`upstream_ship_type == 1`) → [`EnemyType::GroupArmadas`]
/// 8. `upstream_ship_type` in `{3, 6}` (Separatist mission bosses) → [`EnemyType::MissionBosses`]
/// 9. Default → [`EnemyType::RedMovingSpace`]
pub fn infer_hostile_engagement_enemy_type_from_fields(
    upstream_ship_type: u32,
    is_outpost: bool,
    faction_id: Option<i64>,
    loca_id: Option<u64>,
    systems_is_empty: bool,
) -> EnemyType {
    if is_outpost {
        return EnemyType::OutpostArmadas;
    }
    if is_verified_outpost_retaliator(is_outpost, faction_id, loca_id) {
        return EnemyType::OutpostRetaliationAttackers;
    }
    if is_verified_wave_defense_hostile(loca_id, systems_is_empty) {
        return EnemyType::Waves;
    }
    if is_verified_solo_armada_target(upstream_ship_type, is_outpost, loca_id) {
        return EnemyType::SoloArmadas;
    }
    if is_verified_q_continuum_group_armada_target(upstream_ship_type, is_outpost, loca_id) {
        return EnemyType::GroupArmadas;
    }
    if is_verified_invading_entity_target(upstream_ship_type, is_outpost, faction_id, loca_id) {
        return EnemyType::InvadingEntities;
    }
    if faction_id == Some(Q_CONTINUUM_FACTION_ID) {
        return EnemyType::QTrial;
    }
    if upstream_hostile_ship_type_profile(upstream_ship_type).is_armada_target {
        return EnemyType::GroupArmadas;
    }
    if matches!(upstream_ship_type, 3 | 6) {
        return EnemyType::MissionBosses;
    }
    EnemyType::RedMovingSpace
}

#[derive(Debug, Clone)]
pub struct Hostile {
    pub id: String,
}

/// Faction reference from upstream hostile detail (`faction` object).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostileFactionRef {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub loca_id: Option<u64>,
}

/// Resource drop range from upstream `resources[]` (min/max may be negative in game data).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostileResourceDrop {
    pub resource_id: u64,
    pub min: i64,
    pub max: i64,
}

/// Normalized hostile record (KOBAYASHI schema). Written by normalizer, loaded at runtime.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostileRecord {
    pub id: String,
    pub hostile_name: String,
    pub level: u32,
    pub ship_class: String,
    pub armor: f64,
    pub shield_deflection: f64,
    pub dodge: f64,
    pub hull_health: f64,
    pub shield_health: f64,
    /// Fraction of incoming damage to shield (rest to hull). Base 0.8 for most; some hostiles/ships (e.g. Sarcophagus) use 0.2.
    #[serde(default)]
    pub shield_mitigation: Option<f64>,
    /// Apex Barrier: true damage mitigation applied after other mitigation.
    #[serde(default)]
    pub apex_barrier: f64,
    /// Isolytic defense: flat reduction to isolytic damage taken.
    #[serde(default)]
    pub isolytic_defense: f64,
    /// Mitigation floor (e.g. 0.16). When absent, engine uses [`crate::combat::MITIGATION_FLOOR`].
    #[serde(default)]
    pub mitigation_floor: Option<f64>,
    /// Mitigation ceiling (e.g. 0.72). When absent, engine uses [`crate::combat::MITIGATION_CEILING`].
    #[serde(default)]
    pub mitigation_ceiling: Option<f64>,
    /// "Mystery" mitigation factor X: formula becomes 1 - (1-X)*(1-A)*(1-S)*(1-D). Used rarely by game for some hostiles.
    #[serde(default)]
    pub mystery_mitigation_factor: Option<f64>,

    // --- data.stfc.space / modern upstream (all optional for STFCcommunity JSON) ---
    /// Display-name localization key from upstream (`loca_id`).
    #[serde(default)]
    pub loca_id: Option<u64>,
    #[serde(default)]
    pub faction: Option<HostileFactionRef>,
    /// Upstream ship category enum (not hull class); distinct from `ship_class` string.
    #[serde(default)]
    pub upstream_ship_type: u32,
    /// Raw `hull_type` from upstream before mapping to `ship_class`.
    #[serde(default)]
    pub hull_type_raw: u32,
    #[serde(default)]
    pub rarity: u32,
    #[serde(default)]
    pub is_scout: bool,
    #[serde(default)]
    pub is_outpost: bool,
    #[serde(default)]
    pub strength: u64,
    #[serde(default)]
    pub systems: Vec<u64>,
    #[serde(default)]
    pub xp_amount: u32,
    #[serde(default)]
    pub warp: u32,
    #[serde(default)]
    pub warp_with_superhighway: u32,

    /// Upstream composite `stats.health`.
    #[serde(default)]
    pub stat_health: f64,
    /// Upstream composite `stats.defense`.
    #[serde(default)]
    pub stat_defense: f64,
    /// Upstream `stats.attack`.
    #[serde(default)]
    pub stat_attack: f64,
    /// Upstream `stats.dpr`.
    #[serde(default)]
    pub dpr: f64,
    /// Upstream `stats.strength` (aggregated); may mirror top-level `strength` loosely as f64.
    #[serde(default)]
    pub stat_strength: f64,

    #[serde(default)]
    pub accuracy: f64,
    #[serde(default)]
    pub armor_piercing: f64,
    #[serde(default)]
    pub shield_piercing: f64,
    #[serde(default)]
    pub crit_chance: f64,
    #[serde(default)]
    pub crit_damage: f64,
    /// Native Attack critical damage is an additive bonus (1.5 => final 2.5).
    /// Absent on legacy/manual records, whose values remain final multipliers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crit_damage_is_bonus: Option<bool>,

    /// Native `HullSpec.grade` (from `data/hostiles/native_armada_hull_grades.json` for armadas).
    /// `None` when absent or unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hull_grade: Option<u32>,

    /// Simulator-only tags for ability gating (e.g. `conqueror_borg` for Update 89 Borg hostiles).
    #[serde(default)]
    pub hostile_tags: Vec<String>,
    /// Optional engagement tags (e.g. `group_armadas`) copied into [`crate::combat::SimulationConfig::engagement_enemy_types`].
    #[serde(default)]
    pub engagement_enemy_types: Option<EnemyTypes>,

    /// Full upstream `components` array (warp, weapons, shield, etc.).
    #[serde(default)]
    pub components: Vec<Value>,
    /// Full upstream `ability` array.
    #[serde(default, rename = "ability")]
    pub ability: Vec<Value>,
    #[serde(default)]
    pub resources: Vec<HostileResourceDrop>,
}

/// Index of all hostiles for name/level resolution. Includes data_version.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostileIndex {
    #[serde(default)]
    pub data_version: Option<String>,
    #[serde(default)]
    pub source_note: Option<String>,
    pub hostiles: Vec<HostileIndexEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostileIndexEntry {
    pub id: String,
    pub hostile_name: String,
    pub level: u32,
    pub ship_class: String,
    #[serde(default)]
    pub rarity: Option<u32>,
    #[serde(default)]
    pub upstream_ship_type: Option<u32>,
    #[serde(default)]
    pub loca_id: Option<u64>,
    /// Auto-inferred base combat engagement mode (`snake_case` [`EnemyType`], e.g. `"solo_armadas"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inferred_enemy_type: Option<String>,
    /// True for Solo Outpost targets (`is_outpost: true` in upstream data).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_outpost: bool,
    /// Auto-inferred opponent faction slug (`snake_case` [`OpponentFactionTag`]) when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faction_tag: Option<String>,
    /// Curated hostile sub-family tags (e.g. `conqueror_borg`, `gorn_hunter`, `breen_warship`, `texas_class`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hostile_tags: Vec<String>,
}

impl HostileIndexEntry {
    /// Build an index entry from a normalized [`HostileRecord`], including inferred mode,
    /// outpost flag, faction slug, and effective hostile sub-family tags.
    pub fn from_record(rec: &HostileRecord) -> Self {
        Self {
            id: rec.id.clone(),
            hostile_name: rec.hostile_name.clone(),
            level: rec.level,
            ship_class: rec.ship_class.clone(),
            rarity: Some(rec.rarity),
            upstream_ship_type: Some(rec.upstream_ship_type),
            loca_id: rec.loca_id,
            inferred_enemy_type: Some(
                enemy_type_to_key(rec.inferred_base_enemy_type()).to_string(),
            ),
            is_outpost: rec.is_outpost,
            faction_tag: rec
                .opponent_faction_tag()
                .as_data_slug()
                .map(str::to_string),
            hostile_tags: rec.effective_hostile_tags(),
        }
    }
}

impl HostileRecord {
    pub fn combat_crit_multiplier(&self) -> f64 {
        crate::data::ship::critical_damage_to_multiplier(
            self.crit_damage,
            self.crit_damage_is_bonus.unwrap_or(false),
        )
    }

    /// Intrinsic base [`EnemyType`] for this hostile: prefers explicit `engagement_enemy_types[0]`
    /// when populated, else delegates to [`infer_hostile_engagement_enemy_type_from_fields`].
    pub fn inferred_base_enemy_type(&self) -> EnemyType {
        if let Some(et) = self
            .engagement_enemy_types
            .as_ref()
            .and_then(|tags| tags.0.first().copied())
        {
            return et;
        }
        infer_hostile_engagement_enemy_type_from_fields(
            self.upstream_ship_type,
            self.is_outpost,
            self.faction.as_ref().map(|f| f.id),
            self.loca_id,
            self.systems.is_empty(),
        )
    }

    /// Effective hostile sub-family tag slugs (persisted `hostile_tags` plus ship- and faction-derived
    /// native tags such as `texas_class` and `xindi_aquatic`), deduplicated in stable order.
    pub fn effective_hostile_tags(&self) -> Vec<String> {
        let mut tags = self.hostile_tags.clone();
        if self.is_transogen_chaser() && !tags.iter().any(|t| t == "transogen_chaser") {
            tags.push("transogen_chaser".into());
        }
        if let Some(tag) = crate::combat::hostile_tags::polaron_squadron_tag(self.loca_id) {
            if !tags.iter().any(|t| t == tag) {
                tags.push(tag.to_string());
            }
        }
        if let Some(fid) = self.faction.as_ref().map(|f| f.id) {
            let mask = crate::combat::hostile_tags::mask_from_native_faction(fid);
            if mask & crate::combat::hostile_tags::HOSTILE_TAG_MASK_TEXAS_CLASS != 0
                && !tags.iter().any(|t| t == "texas_class")
            {
                tags.push("texas_class".to_string());
            }
            if mask & crate::combat::hostile_tags::HOSTILE_TAG_MASK_XINDI_AQUATIC != 0
                && !tags.iter().any(|t| t == "xindi_aquatic")
            {
                tags.push("xindi_aquatic".to_string());
            }
            if mask & crate::combat::hostile_tags::HOSTILE_TAG_MASK_AUGMENT_EXILE != 0
                && !tags.iter().any(|t| t == "augment_exile")
            {
                tags.push("augment_exile".to_string());
            }
            if mask & crate::combat::hostile_tags::HOSTILE_TAG_MASK_ACADEMY != 0
                && !tags.iter().any(|t| t == "academy_hostile")
            {
                tags.push("academy_hostile".to_string());
            }
            if mask & crate::combat::hostile_tags::HOSTILE_TAG_MASK_Q_CONTINUUM != 0
                && !tags.iter().any(|t| t == "q_continuum")
            {
                tags.push("q_continuum".to_string());
            }
        }
        tags
    }

    /// The three revenge families use the Transogen faction. Older Suliban
    /// targets (including Bounty Hunters) belong to other factions.
    pub fn is_transogen_chaser(&self) -> bool {
        self.faction.as_ref().is_some_and(|f| f.id == 3_292_196_998)
            && self.upstream_ship_type == 2
            && !self.is_outpost
            && matches!(self.loca_id, Some(80_101..=80_103))
    }

    /// Bitmask for [`crate::combat::SimulationConfig::defender_hostile_tag_mask`] / [`crate::combat::CombatContext::defender_hostile_tag_mask`].
    pub fn hostile_tag_mask(&self) -> u32 {
        crate::combat::hostile_tags::mask_from_slugs(&self.hostile_tags)
            | crate::combat::hostile_tags::polaron_squadron_tag(self.loca_id)
                .and_then(crate::combat::hostile_tags::hostile_tag_mask_for_slug)
                .unwrap_or(0)
            | self.faction.as_ref().map_or(0, |faction| {
                crate::combat::hostile_tags::mask_from_native_faction(faction.id)
            })
    }

    /// Tags for [`crate::combat::SimulationConfig::engagement_enemy_types`] when set; else [`EnemyTypes::default`].
    pub fn engagement_enemy_types_for_combat(&self) -> EnemyTypes {
        match self.engagement_enemy_types.clone() {
            // Wave Defense is additive: a wave ship is still a moving hostile.
            Some(tags) if tags.0 == [EnemyType::Waves] => {
                EnemyTypes::new(vec![EnemyType::RedMovingSpace, EnemyType::Waves])
            }
            tags => tags.unwrap_or_default(),
        }
    }

    pub fn to_defender_stats(&self) -> DefenderStats {
        DefenderStats {
            armor: self.armor,
            shield_deflection: self.shield_deflection,
            dodge: self.dodge,
        }
    }

    /// Piercing + accuracy for mitigation / pierce-through formulas when this hostile is the attacker
    /// (e.g. counter-fire vs the player ship).
    pub fn to_attacker_stats(&self) -> AttackerStats {
        AttackerStats {
            armor_piercing: self.armor_piercing,
            shield_piercing: self.shield_piercing,
            accuracy: self.accuracy,
        }
    }

    /// Honor upstream `warm_up` / `cool_down` weapon schedules for all hostiles
    /// whose weapon components carry positive schedule bounds (issue #419).
    fn uses_native_weapon_schedule(&self) -> bool {
        true
    }

    /// Per-weapon stats from normalized `components` entries whose `data.tag` is `"Weapon"`.
    /// Sorted by component `order` (ascending; missing → last). Pierce fields are left unset (use
    /// [`Self::weapons_for_counter_attack`] when building the hostile attacker in combat).
    pub fn weapons_from_components(&self) -> Vec<WeaponStats> {
        sorted_weapon_component_data(&self.components)
            .into_iter()
            .filter_map(|data| {
                weapon_stats_from_component_data(
                    data,
                    self.crit_damage_is_bonus.unwrap_or(false),
                    self.uses_native_weapon_schedule(),
                )
            })
            .collect()
    }

    /// Same weapon rows as [`Self::weapons_from_components`], with no additional
    /// damage-through pierce granted from raw piercing/accuracy statistics.
    /// Those statistics enter the counter-fire mitigation curve separately.
    pub fn weapons_for_counter_attack(
        &self,
        player_ship_type: ShipType,
        player_defender: DefenderStats,
    ) -> Vec<WeaponStats> {
        let base = self.to_attacker_stats();
        sorted_weapon_component_data(&self.components)
            .into_iter()
            .filter_map(|data| {
                weapon_stats_from_component_data(
                    data,
                    self.crit_damage_is_bonus.unwrap_or(false),
                    self.uses_native_weapon_schedule(),
                )
                .map(|mut w| {
                    let atk = hostile_weapon_row_attacker_stats(data, &base);
                    w.pierce = Some(pierce_damage_through_bonus(
                        player_defender,
                        atk,
                        player_ship_type,
                    ));
                    w
                })
            })
            .collect()
    }

    /// Raw piercing stats in exactly the same order as counter-fire weapon rows.
    /// Retained so conditional changes to the player's base defenses can recompute mitigation.
    pub fn counter_weapon_attacker_stats(&self) -> Vec<AttackerStats> {
        let base = self.to_attacker_stats();
        sorted_weapon_component_data(&self.components)
            .into_iter()
            .filter_map(|data| {
                weapon_stats_from_component_data(
                    data,
                    self.crit_damage_is_bonus.unwrap_or(false),
                    self.uses_native_weapon_schedule(),
                )
                .map(|_| hostile_weapon_row_attacker_stats(data, &base))
            })
            .collect()
    }

    /// Scalar attack when [`Self::weapons_from_components`] is empty: prefer `stat_attack`, then `dpr`.
    pub fn scalar_attack_fallback(&self) -> f64 {
        let a = self.stat_attack;
        if a > 0.0 {
            a
        } else if self.dpr > 0.0 {
            self.dpr
        } else {
            0.0
        }
    }

    /// Retained setup accessor for hostile counter-fire's extra damage-through bonus.
    /// Raw piercing changes mitigation; it does not also grant a separate bonus.
    pub fn counter_pierce_damage_through_bonus(
        &self,
        player_ship_type: ShipType,
        player_defender: DefenderStats,
    ) -> f64 {
        crate::combat::pierce_damage_through_bonus(
            player_defender,
            self.to_attacker_stats(),
            player_ship_type,
        )
    }

    /// Faction tag for defender-context ship abilities ("weapon damage vs Klingon", etc.).
    ///
    /// Prefers mapped upstream `faction.id` values; when `id` is unknown (`-1`), uses `faction.loca_id`
    /// where that id matches `translations-factions.json` `faction_name` rows (e.g. 2 = Klingon).
    /// Unmapped combinations → [`OpponentFactionTag::Unknown`].
    pub fn opponent_faction_tag(&self) -> OpponentFactionTag {
        let Some(f) = self.faction.as_ref() else {
            return OpponentFactionTag::Unknown;
        };
        opponent_faction_from_upstream_id(f.id)
            .or_else(|| f.loca_id.and_then(opponent_faction_from_faction_loca_id))
            .unwrap_or(OpponentFactionTag::Unknown)
    }

    /// Hull-derived class from normalized `ship_class` (upstream `hull_type` mapping).
    pub fn ship_type(&self) -> ShipType {
        ship_class_to_type(&self.ship_class)
    }

    /// Effective defender [`ShipType`] for combat: mitigation, player pierce-through, ship-ability
    /// accuracy gates, and LCARS `defender_ship_type_is` when the hostile is the defender.
    ///
    /// When [`Self::upstream_ship_type`] matches an armada target in
    /// [`crate::data::upstream_hostile_ship_type`] (and is NOT a verified Invading Entity /
    /// Squadron target, which per STFC rules are not affected by Armada-specific buffs), returns
    /// [`ShipType::Armada`] so armada-tuned buffs apply even if `ship_class` was inferred as
    /// another hull line.
    pub fn ship_type_for_combat(&self) -> ShipType {
        if self.is_group_armada_target() && !self.is_verified_invading_entity() {
            ShipType::Armada
        } else {
            self.ship_type()
        }
    }

    /// True when this hostile is a curated Invading Entity / Solo Squadron target
    /// (Static / Charged Krenim Warships `74101..=74102` and Polaron Solo Squadrons
    /// `97100..=97102`), which uses hull class `Survey` rather than `ShipType::Armada`.
    pub fn is_verified_invading_entity(&self) -> bool {
        is_verified_invading_entity_target(
            self.upstream_ship_type,
            self.is_outpost,
            self.faction.as_ref().map(|f| f.id),
            self.loca_id,
        )
    }

    /// Upstream `ship_type` **1** (ARMADA TARGET / group armada hostile), excluding verified
    /// Invading Entities / Solo Squadrons (e.g. Static / Charged Krenim Warships `74101..=74102`),
    /// which are unaffected by Armada-specific buffs. Used for building bonuses such as Armada
    /// Control Center weapon damage vs armada hostiles (solo or fleet).
    pub fn is_group_armada_target(&self) -> bool {
        upstream_hostile_ship_type_profile(self.upstream_ship_type).is_armada_target
            && !self.is_verified_invading_entity()
    }

    /// Aggregation faction hostile (faction `loca_id` 82001 or curated `aggregation_hostile` tag).
    pub fn is_aggregation_hostile(&self) -> bool {
        self.faction
            .as_ref()
            .and_then(|f| f.loca_id)
            .is_some_and(|loca| loca == 82001)
            || self.hostile_tags.iter().any(|t| t == "aggregation_hostile")
    }
}

fn opponent_faction_from_upstream_id(id: i64) -> Option<OpponentFactionTag> {
    match id {
        2064723306 => Some(OpponentFactionTag::Federation),
        4153667145 => Some(OpponentFactionTag::Klingon),
        669838839 => Some(OpponentFactionTag::Romulan),
        // Note: `356485724` is Conqueror Borg (`loca_id: 88002`) — intentionally kept separate from
        // `OpponentFactionTag::Borg` (`2943562711`) so regular anti-Borg abilities do not misfire;
        // Conqueror Borg gating uses `HOSTILE_TAG_MASK_CONQUEROR_BORG` / `hostile_tags`.
        2706737293 | 2943562711 => Some(OpponentFactionTag::Borg),
        3536012672 => Some(OpponentFactionTag::Cardassian),
        2504833658 | 1645257079 => Some(OpponentFactionTag::MirrorUniverse),
        1742105784 => Some(OpponentFactionTag::Actian),
        1530685377 => Some(OpponentFactionTag::Dominion),
        133823197 => Some(OpponentFactionTag::GornHuntingPack),
        4138978039 => Some(OpponentFactionTag::ExBorg),
        157476182 => Some(OpponentFactionTag::Assimilated),
        2352723133 | 2745774076 | 505966333 => Some(OpponentFactionTag::Xindi),
        2489857622 => Some(OpponentFactionTag::Swarm),
        1125688202 => Some(OpponentFactionTag::Breen),
        331567901 => Some(OpponentFactionTag::VenariRal), // Venari Ral (loca 90001; U.S.S. Athena counter).
        // Additional `summary-hostile` faction.id values (correlate with `faction.loca_id` / translations-factions).
        2796195869 => Some(OpponentFactionTag::Federation), // Texas-class
        2385047502 => Some(OpponentFactionTag::Borg), // Borg (paired loca 26 in bundled hostiles)
        880952928 => Some(OpponentFactionTag::Cardassian), // UI "Card" (loca 84001)
        2334280262 | 4281411789 => Some(OpponentFactionTag::Borg), // V'Ger Clone
        _ => None,
    }
}

fn opponent_faction_from_faction_loca_id(loca: u64) -> Option<OpponentFactionTag> {
    match loca {
        1 => Some(OpponentFactionTag::Federation),
        2 => Some(OpponentFactionTag::Klingon),
        3 => Some(OpponentFactionTag::Romulan),
        11 => Some(OpponentFactionTag::Augment),
        12 => Some(OpponentFactionTag::Swarm),
        13 => Some(OpponentFactionTag::Borg),
        14 => Some(OpponentFactionTag::Assimilated),
        17 => Some(OpponentFactionTag::Actian),
        19 => Some(OpponentFactionTag::Cardassian),
        21 => Some(OpponentFactionTag::Dominion),
        24 => Some(OpponentFactionTag::ExBorg),
        30..=32 => Some(OpponentFactionTag::Xindi),
        33 => Some(OpponentFactionTag::GornHuntingPack),
        34 | 36 => Some(OpponentFactionTag::MirrorUniverse),
        84003 => Some(OpponentFactionTag::Borg),
        80004 => Some(OpponentFactionTag::Breen),
        // Extra `translations-factions.json` `faction_name` loca ids (bundled hostiles).
        26 => Some(OpponentFactionTag::Borg), // alternate Borg loca (see faction.id 2385047502)
        27 => Some(OpponentFactionTag::Federation), // Texas-class
        84001 => Some(OpponentFactionTag::Cardassian), // "Card" (short label)
        86001 => Some(OpponentFactionTag::Borg), // V'Ger Clone
        90001 => Some(OpponentFactionTag::VenariRal), // Venari Ral [VENRA]
        _ => None,
    }
}

/// data.stfc.space weapon component order (ascending); missing or negative → last.
const HOSTILE_WEAPON_ORDER_LAST: i64 = 999;

/// `data` refs for weapon components, ordered like player ship normalization (primary first).
fn sorted_weapon_component_data<'a>(components: &'a [Value]) -> Vec<&'a Value> {
    let mut pairs: Vec<(i64, &'a Value)> = Vec::new();
    for comp in components {
        let data = comp.as_object().and_then(|o| o.get("data")).unwrap_or(comp);
        let Some(obj) = data.as_object() else {
            continue;
        };
        let Some(tag) = obj.get("tag").and_then(|t| t.as_str()) else {
            continue;
        };
        if !tag.eq_ignore_ascii_case("weapon") {
            continue;
        }
        let order = comp
            .as_object()
            .and_then(|o| o.get("order"))
            .and_then(|v| v.as_i64())
            .filter(|&o| o >= 0)
            .unwrap_or(HOSTILE_WEAPON_ORDER_LAST);
        pairs.push((order, data));
    }
    pairs.sort_by_key(|(o, _)| *o);
    pairs.into_iter().map(|(_, d)| d).collect()
}

/// AttackerStats for one hostile weapon row: `penetration`/`modulation`/`accuracy` when present, else top-level hostile stats.
fn hostile_weapon_row_attacker_stats(data: &Value, fallback: &AttackerStats) -> AttackerStats {
    let obj = match data.as_object() {
        Some(o) => o,
        None => return *fallback,
    };
    let ap = obj
        .get("penetration")
        .and_then(json_f64)
        .or_else(|| obj.get("armor_piercing").and_then(json_f64))
        .unwrap_or(fallback.armor_piercing);
    let sp = obj
        .get("modulation")
        .and_then(json_f64)
        .or_else(|| obj.get("shield_piercing").and_then(json_f64))
        .unwrap_or(fallback.shield_piercing);
    let acc = obj
        .get("accuracy")
        .and_then(json_f64)
        .unwrap_or(fallback.accuracy);
    AttackerStats {
        armor_piercing: ap,
        shield_piercing: sp,
        accuracy: acc,
    }
}

/// Parse one `components[].data` value into weapon stats when `tag == "Weapon"` and damage is present.
fn weapon_stats_from_component_data(
    data: &Value,
    crit_damage_is_bonus: bool,
    use_schedule: bool,
) -> Option<WeaponStats> {
    let obj = data.as_object()?;
    let tag = obj.get("tag")?.as_str()?;
    if !tag.eq_ignore_ascii_case("weapon") {
        return None;
    }
    let min = obj
        .get("minimum_damage")
        .or_else(|| obj.get("min_damage"))
        .and_then(json_f64);
    let max = obj
        .get("maximum_damage")
        .or_else(|| obj.get("max_damage"))
        .and_then(json_f64);
    let attack = match (min, max) {
        (Some(a), Some(b)) => (a + b) / 2.0,
        (None, Some(b)) => b,
        (Some(a), None) => a,
        (None, None) => obj
            .get("damage")
            .or_else(|| obj.get("dps"))
            .and_then(json_f64)?,
    };
    if !attack.is_finite() || attack <= 0.0 {
        return None;
    }
    let shots = obj.get("shots").and_then(|v| {
        v.as_u64()
            .map(|u| u as u32)
            .or_else(|| v.as_i64().map(|i| i.max(0) as u32))
    });
    // Raw piercing belongs in AttackerStats and the mitigation curve; do not store ap+sp on
    // WeaponStats.pierce (wrong units for the damage-through term).
    let crit_chance = obj
        .get("crit_chance")
        .or_else(|| obj.get("critical_chance"))
        .and_then(json_f64);
    let crit_multiplier = obj
        .get("crit_damage")
        .or_else(|| obj.get("critical_damage"))
        .or_else(|| obj.get("crit_multiplier"))
        .or_else(|| obj.get("crit_modifier"))
        .and_then(json_f64)
        .filter(|v| v.is_finite() && (*v > 0.0 || (crit_damage_is_bonus && *v == 0.0)))
        .map(|value| crate::data::ship::critical_damage_to_multiplier(value, crit_damage_is_bonus));
    let proc_chance = obj.get("proc_chance").and_then(json_f64);
    let proc_multiplier = obj
        .get("proc_multiplier")
        .and_then(json_f64)
        .filter(|v| v.is_finite() && *v > 0.0);
    // Upstream weapon_type: 1 = Energy, 2 = Kinetic, 6 = Polaron. Anything else stays Unknown (lenient match).
    let weapon_type = match obj.get("weapon_type").and_then(json_f64).map(|v| v as i64) {
        Some(1) => WeaponType::Energy,
        Some(2) => WeaponType::Kinetic,
        Some(6) => WeaponType::Polaron,
        _ => WeaponType::Unknown,
    };

    Some(WeaponStats {
        attack,
        component_base_attack: None,
        firing_schedule: use_schedule
            .then(|| crate::data::ship::weapon_schedule_from_upstream(data))
            .flatten(),
        shots,
        pierce: None,
        crit_chance,
        crit_multiplier,
        proc_chance,
        proc_multiplier,
        weapon_type,
    })
}

fn json_f64(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_i64().map(|i| i as f64))
        .or_else(|| v.as_u64().map(|u| u as f64))
}

pub fn ship_class_to_type(ship_class: &str) -> ShipType {
    match ship_class.to_lowercase().as_str() {
        "battleship" => ShipType::Battleship,
        "explorer" => ShipType::Explorer,
        "interceptor" => ShipType::Interceptor,
        "survey" => ShipType::Survey,
        "armada" => ShipType::Armada,
        _ => ShipType::Battleship,
    }
}

/// Maps data.stfc.space **`hull_type` on player ships** to Kobayashi `ship_class` (combat triangle +
/// survey). Verified against live client hull-line labels (not the old 0=battleship / 3=explorer swap).
///
/// See also [`hostile_hull_type_raw_to_ship_class`] for hostile NPC detail JSON — split so NPC encoding
/// can diverge without touching player normalization.
pub fn player_hull_type_raw_to_ship_class(hull_type: u32) -> Option<&'static str> {
    match hull_type {
        0 => Some("interceptor"),
        1 => Some("survey"),
        2 => Some("explorer"),
        3 => Some("battleship"),
        4 => Some("survey"),
        5 => Some("survey"),
        _ => None,
    }
}

/// Maps data.stfc.space hostile detail **`hull_type`** to Kobayashi `ship_class`.
///
/// Today this delegates to [`player_hull_type_raw_to_ship_class`]. Override the body here if datamine
/// shows NPC `hull_type` enums do not match player ships.
pub fn hostile_hull_type_raw_to_ship_class(hull_type: u32) -> Option<&'static str> {
    player_hull_type_raw_to_ship_class(hull_type)
}

pub const DEFAULT_HOSTILES_INDEX_PATH: &str = "data/hostiles/index.json";
pub const DEFAULT_ARMADA_HULL_GRADES_PATH: &str = "data/hostiles/native_armada_hull_grades.json";

#[derive(Deserialize)]
struct NativeArmadaHullGradesFile {
    schema_version: u32,
    hulls: Vec<NativeArmadaHullGradeEntry>,
}

#[derive(Deserialize)]
struct NativeArmadaHullGradeEntry {
    id: u64,
    grade: u32,
}

fn load_armada_hull_grades_map() -> HashMap<String, u32> {
    let resolved = crate::runtime_paths::resolve(DEFAULT_ARMADA_HULL_GRADES_PATH);
    let raw = fs::read_to_string(&resolved)
        .or_else(|_| fs::read_to_string(Path::new(DEFAULT_ARMADA_HULL_GRADES_PATH)));
    let Ok(raw) = raw else {
        return HashMap::new();
    };
    let Ok(parsed) = serde_json::from_str::<NativeArmadaHullGradesFile>(&raw) else {
        return HashMap::new();
    };
    if parsed.schema_version != 1 {
        return HashMap::new();
    }
    parsed
        .hulls
        .into_iter()
        .filter(|entry| entry.grade > 0)
        .map(|entry| (entry.id.to_string(), entry.grade))
        .collect()
}

fn armada_hull_grade_for_id(id: &str) -> Option<u32> {
    static GRADES: OnceLock<HashMap<String, u32>> = OnceLock::new();
    GRADES
        .get_or_init(load_armada_hull_grades_map)
        .get(id)
        .copied()
}

/// Load hostile index from data/hostiles/index.json. Returns None if file missing.
pub fn load_hostile_index(path: &str) -> Option<HostileIndex> {
    let data = fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

/// Load a single hostile record by id from data/hostiles/<id>.json.
pub fn load_hostile_record(data_dir: &Path, id: &str) -> Option<HostileRecord> {
    let path = data_dir.join(format!("{}.json", id));
    let data = fs::read_to_string(path).ok()?;
    let mut record: HostileRecord = serde_json::from_str(&data).ok()?;
    if record.crit_damage_is_bonus.is_none()
        && crate::data::native_critical_damage::hostile_has_native_critical_bonus(&record.id)
    {
        record.crit_damage_is_bonus = Some(true);
    }
    if record.hull_grade.is_none() {
        record.hull_grade = armada_hull_grade_for_id(&record.id);
    }
    Some(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::{OpponentFactionTag, ShipType};

    #[test]
    fn opponent_faction_tag_maps_upstream_faction_id_and_loca_fallback() {
        let j = r#"{
            "id":"k1","hostile_name":"K","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "faction":{"id":4153667145,"loca_id":2}
        }"#;
        let r: HostileRecord = serde_json::from_str(j).unwrap();
        assert_eq!(r.opponent_faction_tag(), OpponentFactionTag::Klingon);

        let j2 = r#"{
            "id":"f1","hostile_name":"F","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "faction":{"id":-1,"loca_id":1}
        }"#;
        let r2: HostileRecord = serde_json::from_str(j2).unwrap();
        assert_eq!(r2.opponent_faction_tag(), OpponentFactionTag::Federation);
    }

    #[test]
    fn opponent_faction_tag_maps_summary_hostile_faction_ids() {
        // Texas-class, Borg alt, Card, V'Ger clone (see `opponent_faction_from_upstream_id`).
        for (id, expected) in [
            (2796195869i64, OpponentFactionTag::Federation),
            (2385047502i64, OpponentFactionTag::Borg),
            (880952928i64, OpponentFactionTag::Cardassian),
            (2334280262i64, OpponentFactionTag::Borg),
        ] {
            let j = format!(
                r#"{{
                "id":"x","hostile_name":"X","level":1,"ship_class":"battleship",
                "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
                "faction":{{"id":{id},"loca_id":null}}
            }}"#
            );
            let r: HostileRecord = serde_json::from_str(&j).unwrap();
            assert_eq!(r.opponent_faction_tag(), expected, "faction.id {id}");
        }
    }

    #[test]
    fn opponent_faction_tag_maverick_is_unknown() {
        let j = r#"{
            "id":"m","hostile_name":"M","level":1,"ship_class":"survey",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "faction":{"id":356485724,"loca_id":88002}
        }"#;
        let r: HostileRecord = serde_json::from_str(j).unwrap();
        assert_eq!(r.opponent_faction_tag(), OpponentFactionTag::Unknown);
    }

    #[test]
    fn opponent_faction_tag_unknown_for_q_continuum_and_node() {
        let q = r#"{
            "id":"q","hostile_name":"Q","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "faction":{"id":4145760809,"loca_id":72000}
        }"#;
        let r: HostileRecord = serde_json::from_str(q).unwrap();
        assert_eq!(r.opponent_faction_tag(), OpponentFactionTag::Unknown);

        let node = r#"{
            "id":"n","hostile_name":"N","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "faction":{"id":4269128921,"loca_id":84002}
        }"#;
        let r2: HostileRecord = serde_json::from_str(node).unwrap();
        assert_eq!(r2.opponent_faction_tag(), OpponentFactionTag::Unknown);
    }

    #[test]
    fn opponent_faction_tag_loca_only_cardassian_and_borg_extras() {
        let j = r#"{
            "id":"c","hostile_name":"C","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "faction":{"id":-1,"loca_id":84001}
        }"#;
        let r: HostileRecord = serde_json::from_str(j).unwrap();
        assert_eq!(r.opponent_faction_tag(), OpponentFactionTag::Cardassian);

        let j2 = r#"{
            "id":"v","hostile_name":"V","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "faction":{"id":-1,"loca_id":86001}
        }"#;
        let r2: HostileRecord = serde_json::from_str(j2).unwrap();
        assert_eq!(r2.opponent_faction_tag(), OpponentFactionTag::Borg);

        // Canonical Borg loca_id 13 fallback when faction.id is unknown (-1).
        let j3 = r#"{
            "id":"b13","hostile_name":"Borg Drone","level":25,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "faction":{"id":-1,"loca_id":13}
        }"#;
        let r3: HostileRecord = serde_json::from_str(j3).unwrap();
        assert_eq!(r3.opponent_faction_tag(), OpponentFactionTag::Borg);
    }

    #[test]
    fn opponent_faction_tag_xindi_ids_and_borg_isolation() {
        // All three Xindi numeric faction ids resolve strictly to Xindi.
        for id in [2_352_723_133i64, 2_745_774_076, 505_966_333] {
            let r: HostileRecord = serde_json::from_value(serde_json::json!({
                "id": format!("xindi_{id}"), "hostile_name": "Xindi", "level": 50,
                "ship_class": "interceptor", "armor": 1, "shield_deflection": 1, "dodge": 1,
                "hull_health": 100, "shield_health": 50,
                "faction": { "id": id, "loca_id": null }
            }))
            .unwrap();
            assert_eq!(r.opponent_faction_tag(), OpponentFactionTag::Xindi);
        }
        // Conqueror Borg (356485724) and Ex-Borg (4138978039) must NEVER collide with Borg (2943562711).
        let cb: HostileRecord = serde_json::from_value(serde_json::json!({
            "id": "cb", "hostile_name": "Conqueror Borg Solo Armada", "level": 60,
            "ship_class": "survey", "armor": 1, "shield_deflection": 1, "dodge": 1,
            "hull_health": 100, "shield_health": 50,
            "faction": { "id": 356_485_724, "loca_id": 88002 }
        }))
        .unwrap();
        assert_eq!(cb.opponent_faction_tag(), OpponentFactionTag::Unknown);

        let exb: HostileRecord = serde_json::from_value(serde_json::json!({
            "id": "exb", "hostile_name": "Freebooter Interceptor", "level": 50,
            "ship_class": "interceptor", "armor": 1, "shield_deflection": 1, "dodge": 1,
            "hull_health": 100, "shield_health": 50,
            "faction": { "id": 4_138_978_039i64, "loca_id": 24 }
        }))
        .unwrap();
        assert_eq!(exb.opponent_faction_tag(), OpponentFactionTag::ExBorg);
    }

    #[test]
    fn infer_hostile_engagement_enemy_type_precedence_and_curated_families() {
        // 1. Non-armada Q-Continuum targets beat upstream_ship_type == 1.
        for loca in [72_001, 72_050, 72_051, 72_052] {
            assert_eq!(
                infer_hostile_engagement_enemy_type_from_fields(
                    1,
                    false,
                    Some(Q_CONTINUUM_FACTION_ID),
                    Some(loca),
                    false
                ),
                EnemyType::QTrial,
                "q_trial loca={loca}"
            );
        }
        // 2. Outpost beats upstream_ship_type == 1 and any solo heuristic.
        assert_eq!(
            infer_hostile_engagement_enemy_type_from_fields(
                1,
                true,
                Some(OUTPOST_CARDASSIAN_FACTION_ID),
                Some(84_501),
                false
            ),
            EnemyType::OutpostArmadas
        );
        // 3. Verified Outpost Retaliators across all three outpost factions.
        for (fid, loca) in [
            (OUTPOST_CARDASSIAN_FACTION_ID, 84_507),
            (OUTPOST_CARDASSIAN_FACTION_ID, 85_503),
            (OUTPOST_NODE_FACTION_ID, 84_510),
            (OUTPOST_NODE_FACTION_ID, 85_508),
            (OUTPOST_BORG_FACTION_ID, 84_513),
            (OUTPOST_BORG_FACTION_ID, 85_511),
        ] {
            assert_eq!(
                infer_hostile_engagement_enemy_type_from_fields(
                    7,
                    false,
                    Some(fid),
                    Some(loca),
                    false
                ),
                EnemyType::OutpostRetaliationAttackers,
                "fid={fid} loca={loca}"
            );
        }
        // 4. Verified Curated Solo Armadas.
        for (fid, loca) in [
            (1_530_685_377, 47_050),          // Jem'Hadar Flagship
            (1_530_685_377, 47_051),          // Vanguard Flagship
            (1_530_685_377, 47_052),          // Dreadnought Flagship
            (2_943_562_711, 50_050),          // Borg Sphere
            (2_943_562_711, 50_051),          // Borg Recon Sphere
            (2_796_195_869, 58_052),          // Automated Shipyard
            (2_064_723_306, 66_201),          // Starfleet Aegis Station
            (4_153_667_145, 66_302),          // Klingon War Forge
            (669_838_839, 66_103),            // Romulan Sedes Virtutis
            (Q_CONTINUUM_FACTION_ID, 73_050), // Borg Type 03.0 Solo Armada
            (Q_CONTINUUM_FACTION_ID, 73_051), // Borg Type 03.1 Solo Armada
            (Q_CONTINUUM_FACTION_ID, 73_052), // Borg Type 03.2 Solo Armada
            (356_485_724, 88_050),            // Conqueror Borg Solo Armada
            (356_485_724, 88_052),            // Rare Conqueror Borg Solo Armada
            (-1, 71_953),                     // Arena Solo Armada
        ] {
            assert_eq!(
                infer_hostile_engagement_enemy_type_from_fields(
                    1,
                    false,
                    Some(fid),
                    Some(loca),
                    false
                ),
                EnemyType::SoloArmadas,
                "solo fid={fid} loca={loca}"
            );
        }
        // 5. Group & Formation Armadas stay GroupArmadas (including Borg Cubes and Arena Armada).
        for (fid, loca) in [
            (2_943_562_711, 8_100), // BORG CUBE
            // Previously pinned as Solo. The official Update 51 patch notes combine Vi'dar Talios
            // "into a Group Armada capable of defeating the Expansion Cubes".
            (2_943_562_711, 51_050),          // Borg Expansion Cube
            (Q_CONTINUUM_FACTION_ID, 73_053), // Borg Polygon 1.0 Group Armada
            (Q_CONTINUUM_FACTION_ID, 73_054), // Borg Polygon 1.1 Group Armada
            (Q_CONTINUUM_FACTION_ID, 73_055), // Borg Polygon 1.2 Group Armada
            (-1, 54_201),                     // Formation Armada
            (-1, 57_201),                     // Rare Formation Armada
            (-1, 71_952),                     // Arena Armada
            (2_064_723_306, 18_000),          // Federation Lt. Commander
            (2_064_723_306, 97_200),          // Federation Apex Polaron Raid Squadron
            (669_838_839, 97_302),            // Romulan Epic Polaron Raid Squadron
        ] {
            assert_eq!(
                infer_hostile_engagement_enemy_type_from_fields(
                    1,
                    false,
                    Some(fid),
                    Some(loca),
                    false
                ),
                EnemyType::GroupArmadas,
                "group fid={fid} loca={loca}"
            );
        }
        // 5b. Verified Invading Entities / Solo Squadrons (Static & Charged Krenim Warships
        // 74101/74102 and Polaron Solo Squadrons 97100..=97102) infer InvadingEntities, while
        // Krenim Temporal Dreadnoughts (75201..=75203) and Polaron Raid Squadrons (97200..=97302)
        // remain GroupArmadas.
        for (fid, loca) in [
            (KRENIM_FACTION_ID, 74_101),
            (KRENIM_FACTION_ID, 74_102),
            (2_064_723_306, 97_100), // Federation Polaron Solo Squadron
            (4_153_667_145, 97_101), // Klingon Polaron Solo Squadron
            (669_838_839, 97_102),   // Romulan Polaron Solo Squadron
        ] {
            assert_eq!(
                infer_hostile_engagement_enemy_type_from_fields(
                    1,
                    false,
                    Some(fid),
                    Some(loca),
                    false
                ),
                EnemyType::InvadingEntities,
                "invading entity fid={fid} loca={loca}"
            );
        }
        for loca in [75_201, 75_202, 75_203] {
            assert_eq!(
                infer_hostile_engagement_enemy_type_from_fields(
                    1,
                    false,
                    Some(KRENIM_FACTION_ID),
                    Some(loca),
                    false
                ),
                EnemyType::GroupArmadas,
                "krenim temporal dreadnought loca={loca}"
            );
        }
        // 6. Mission bosses (ust 3 & 6) vs regular moving reds.
        assert_eq!(
            infer_hostile_engagement_enemy_type_from_fields(
                3,
                false,
                Some(-1),
                Some(12_321),
                false
            ),
            EnemyType::MissionBosses
        );
        assert_eq!(
            infer_hostile_engagement_enemy_type_from_fields(
                6,
                false,
                Some(-1),
                Some(12_322),
                false
            ),
            EnemyType::MissionBosses
        );
        assert_eq!(
            infer_hostile_engagement_enemy_type_from_fields(
                2,
                false,
                Some(2_064_723_306),
                Some(10_003),
                false
            ),
            EnemyType::RedMovingSpace
        );
    }

    #[test]
    fn wave_defense_inference_needs_curated_loca_and_empty_systems() {
        let infer = |faction, loca, systems_is_empty| {
            infer_hostile_engagement_enemy_type_from_fields(
                5,
                false,
                Some(faction),
                Some(loca),
                systems_is_empty,
            )
        };
        for loca in [
            90_504, 90_512, 67_100, 61_309, 65_100, 63_050, 64_053, 91_500,
        ] {
            assert_eq!(infer(-1, loca, true), EnemyType::Waves, "loca={loca}");
            assert_eq!(
                infer(-1, loca, false),
                EnemyType::RedMovingSpace,
                "moving hostile loca={loca}"
            );
        }
        // Surgewalkers have no systems but are not wave ships.
        assert_eq!(infer(-1, 83_900, true), EnemyType::RedMovingSpace);
    }

    #[test]
    fn factionless_outpost_retaliators_are_limited_to_the_medal_rows() {
        let infer = |faction, loca| {
            infer_hostile_engagement_enemy_type_from_fields(
                7,
                false,
                Some(faction),
                Some(loca),
                false,
            )
        };
        for loca in [84_504, 84_505, 84_506] {
            assert_eq!(infer(-1, loca), EnemyType::OutpostRetaliationAttackers);
        }
        for (faction, loca) in [(-1, 84_507), (-1, 84_600), (12_345, 84_504)] {
            assert_eq!(infer(faction, loca), EnemyType::RedMovingSpace);
        }
    }

    #[test]
    fn hostile_record_deserializes_legacy_minimal_json() {
        let j = r#"{"id":"actian_apex_33_interceptor","hostile_name":"Actian Apex","level":33,"ship_class":"interceptor","armor":1.0,"shield_deflection":2.0,"dodge":3.0,"hull_health":100.0,"shield_health":50.0}"#;
        let r: HostileRecord = serde_json::from_str(j).expect("legacy hostile JSON");
        assert_eq!(r.id, "actian_apex_33_interceptor");
        assert!(r.components.is_empty() && r.ability.is_empty());
        assert_eq!(r.upstream_ship_type, 0);
    }

    #[test]
    fn hostile_record_deserializes_extended_fields() {
        let j = r#"{"id":"2918121098","hostile_name":"Hostile 2918121098","level":81,"ship_class":"battleship","armor":1.0,"shield_deflection":2.0,"dodge":3.0,"hull_health":10.0,"shield_health":5.0,"upstream_ship_type":2,"hull_type_raw":3,"components":[{"k":1}],"ability":[]}"#;
        let r: HostileRecord = serde_json::from_str(j).expect("extended hostile JSON");
        assert_eq!(r.components.len(), 1);
    }

    #[test]
    fn ship_type_for_combat_upstream_armada_overrides_hull_class() {
        let j = r#"{"id":"2021752945","hostile_name":"Armada target","level":76,"ship_class":"survey","armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,"upstream_ship_type":1,"hull_type_raw":5,"components":[],"ability":[]}"#;
        let r: HostileRecord = serde_json::from_str(j).unwrap();
        assert_eq!(r.ship_type(), ShipType::Survey);
        assert_eq!(r.ship_type_for_combat(), ShipType::Armada);
    }

    #[test]
    fn ship_type_for_combat_excludes_verified_krenim_invading_entities_from_armada() {
        let static_krenim = r#"{"id":"2083082037","loca_id":74101,"faction":{"id":3522167047,"loca_id":74000},"hostile_name":"Static Krenim Warships","level":50,"ship_class":"survey","armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,"upstream_ship_type":1,"hull_type_raw":5,"components":[],"ability":[]}"#;
        let r: HostileRecord = serde_json::from_str(static_krenim).unwrap();
        assert_eq!(r.ship_type(), ShipType::Survey);
        assert_eq!(r.ship_type_for_combat(), ShipType::Survey);
        assert!(!r.is_group_armada_target());

        // Krenim Temporal Dreadnoughts (75201) remain Group Armadas.
        let dread = r#"{"id":"123456","loca_id":75201,"faction":{"id":3522167047,"loca_id":74000},"hostile_name":"Temporal Dreadnought","level":50,"ship_class":"survey","armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,"upstream_ship_type":1,"hull_type_raw":5,"components":[],"ability":[]}"#;
        let rd: HostileRecord = serde_json::from_str(dread).unwrap();
        assert_eq!(rd.ship_type_for_combat(), ShipType::Armada);
        assert!(rd.is_group_armada_target());
    }

    #[test]
    fn player_hull_type_raw_matches_client_triangle() {
        assert_eq!(player_hull_type_raw_to_ship_class(0), Some("interceptor"));
        assert_eq!(player_hull_type_raw_to_ship_class(1), Some("survey"));
        assert_eq!(player_hull_type_raw_to_ship_class(2), Some("explorer"));
        assert_eq!(player_hull_type_raw_to_ship_class(3), Some("battleship"));
        assert_eq!(player_hull_type_raw_to_ship_class(99), None);
    }

    #[test]
    fn hostile_hull_type_delegates_until_npc_specific_map_exists() {
        assert_eq!(
            hostile_hull_type_raw_to_ship_class(3),
            player_hull_type_raw_to_ship_class(3)
        );
    }

    #[test]
    fn weapons_from_components_parses_weapon_tag_and_shots() {
        let j = r#"{
            "id":"h1","hostile_name":"X","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "components":[
                {"data":{"tag":"Weapon","minimum_damage":100,"maximum_damage":200,"shots":3}}
            ]
        }"#;
        let r: HostileRecord = serde_json::from_str(j).unwrap();
        let w = r.weapons_from_components();
        assert_eq!(w.len(), 1);
        assert!((w[0].attack - 150.0).abs() < 1e-9);
        assert_eq!(w[0].shots, Some(3));
    }

    #[test]
    fn hostile_weapons_keep_sorted_raw_piercing_without_extra_damage_bonus() {
        let j = r#"{
            "id":"mw","hostile_name":"M","level":1,"ship_class":"battleship",
            "armor":100.0,"shield_deflection":100.0,"dodge":50.0,"hull_health":100.0,"shield_health":50.0,
            "armor_piercing":10.0,"shield_piercing":10.0,"accuracy":10.0,
            "components":[
                {"order":2,"data":{"tag":"Weapon","minimum_damage":50,"maximum_damage":50,
                  "penetration":200,"modulation":200,"accuracy":200}},
                {"order":1,"data":{"tag":"Weapon","minimum_damage":10,"maximum_damage":10,
                  "penetration":1,"modulation":1,"accuracy":1}}
            ]
        }"#;
        let r: HostileRecord = serde_json::from_str(j).unwrap();
        let w = r.weapons_from_components();
        assert_eq!(w.len(), 2);
        assert!((w[0].attack - 10.0).abs() < 1e-9);
        assert!((w[1].attack - 50.0).abs() < 1e-9);
        let wc = r.weapons_for_counter_attack(ShipType::Battleship, DefenderStats::default());
        assert_eq!(wc.len(), 2);
        let raw = r.counter_weapon_attacker_stats();
        assert_eq!(raw.len(), wc.len());
        for (stats, expected) in raw.iter().zip([1.0, 200.0]) {
            assert_eq!(stats.armor_piercing, expected);
            assert_eq!(stats.shield_piercing, expected);
            assert_eq!(stats.accuracy, expected);
        }
        let p0 = wc[0].pierce.expect("pierce filled for counter-attack");
        let p1 = wc[1].pierce.expect("pierce filled for counter-attack");
        assert_eq!(p0, 0.0);
        assert_eq!(p1, 0.0);
    }

    #[test]
    fn counter_weapon_raw_stats_skip_invalid_damage_and_fall_back_per_field() {
        let record: HostileRecord = serde_json::from_value(serde_json::json!({
            "id": "raw-fallback", "hostile_name": "Fallback", "level": 1,
            "ship_class": "explorer", "armor": 1, "shield_deflection": 1,
            "dodge": 1, "hull_health": 100, "shield_health": 50,
            "armor_piercing": 10, "shield_piercing": 20, "accuracy": 30,
            "components": [
                {"order": 0, "data": {"tag": "Weapon", "penetration": 999}},
                {"order": 1, "data": {"tag": "Weapon", "minimum_damage": 10,
                    "maximum_damage": 20, "penetration": 40}},
                {"order": 2, "data": {"tag": "Weapon", "minimum_damage": 30,
                    "maximum_damage": 40, "modulation": 50, "accuracy": 60}}
            ]
        }))
        .unwrap();
        let raw = record.counter_weapon_attacker_stats();
        assert_eq!(raw.len(), record.weapons_from_components().len());
        assert_eq!(raw.len(), 2);
        assert_eq!(raw[0].armor_piercing, 40.0);
        assert_eq!(raw[0].shield_piercing, 20.0);
        assert_eq!(raw[0].accuracy, 30.0);
        assert_eq!(raw[1].armor_piercing, 10.0);
        assert_eq!(raw[1].shield_piercing, 50.0);
        assert_eq!(raw[1].accuracy, 60.0);
    }

    #[test]
    fn counter_piercing_does_not_grant_an_extra_damage_bonus() {
        let j = r#"{
            "id":"h2","hostile_name":"Y","level":1,"ship_class":"explorer",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "armor_piercing":500.0,"shield_piercing":400.0,"accuracy":300.0
        }"#;
        let r: HostileRecord = serde_json::from_str(j).unwrap();
        let p = r.counter_pierce_damage_through_bonus(ShipType::Explorer, DefenderStats::default());
        assert_eq!(p, 0.0);
    }

    #[test]
    fn counter_pierce_invariant_to_hostile_accuracy_when_player_defender_is_zero() {
        // Neither weak nor strong raw piercing grants a second damage bonus.
        let weak = r#"{
            "id":"hw","hostile_name":"W","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "armor_piercing":10.0,"shield_piercing":10.0,"accuracy":10.0
        }"#;
        let strong = r#"{
            "id":"hs","hostile_name":"S","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "armor_piercing":50000.0,"shield_piercing":50000.0,"accuracy":50000.0
        }"#;
        let rw: HostileRecord = serde_json::from_str(weak).unwrap();
        let rs: HostileRecord = serde_json::from_str(strong).unwrap();
        let pw =
            rw.counter_pierce_damage_through_bonus(ShipType::Battleship, DefenderStats::default());
        let ps =
            rs.counter_pierce_damage_through_bonus(ShipType::Battleship, DefenderStats::default());
        assert!(
            (pw - ps).abs() < 1e-12,
            "zero player defender → constant counter pierce"
        );
    }

    #[test]
    fn hostile_piercing_reduces_mitigation_without_a_second_damage_bonus() {
        let player_def = DefenderStats {
            armor: 5000.0,
            shield_deflection: 5000.0,
            dodge: 5000.0,
        };
        let weak = r#"{
            "id":"hw","hostile_name":"W","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "armor_piercing":1000.0,"shield_piercing":1000.0,"accuracy":1000.0
        }"#;
        let strong = r#"{
            "id":"hs","hostile_name":"S","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "armor_piercing":50000.0,"shield_piercing":50000.0,"accuracy":50000.0
        }"#;
        let rw: HostileRecord = serde_json::from_str(weak).unwrap();
        let rs: HostileRecord = serde_json::from_str(strong).unwrap();
        let pw = rw.counter_pierce_damage_through_bonus(ShipType::Battleship, player_def);
        let ps = rs.counter_pierce_damage_through_bonus(ShipType::Battleship, player_def);
        assert_eq!((pw, ps), (0.0, 0.0));
        assert!(
            crate::combat::mitigation(player_def, rs.to_attacker_stats(), ShipType::Battleship)
                < crate::combat::mitigation(
                    player_def,
                    rw.to_attacker_stats(),
                    ShipType::Battleship
                )
        );
    }

    #[test]
    fn player_defense_increases_mitigation_without_changing_extra_pierce() {
        let weak_def = DefenderStats {
            armor: 100.0,
            shield_deflection: 100.0,
            dodge: 100.0,
        };
        let strong_def = DefenderStats {
            armor: 100000.0,
            shield_deflection: 100000.0,
            dodge: 100000.0,
        };
        let j = r#"{
            "id":"h","hostile_name":"H","level":1,"ship_class":"battleship",
            "armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":100.0,"shield_health":50.0,
            "armor_piercing":10000.0,"shield_piercing":10000.0,"accuracy":10000.0
        }"#;
        let r: HostileRecord = serde_json::from_str(j).unwrap();
        let p_weak = r.counter_pierce_damage_through_bonus(ShipType::Battleship, weak_def);
        let p_strong = r.counter_pierce_damage_through_bonus(ShipType::Battleship, strong_def);
        assert_eq!((p_weak, p_strong), (0.0, 0.0));
        assert!(
            crate::combat::mitigation(strong_def, r.to_attacker_stats(), ShipType::Battleship)
                > crate::combat::mitigation(weak_def, r.to_attacker_stats(), ShipType::Battleship)
        );
    }

    #[test]
    fn is_aggregation_hostile_from_faction_loca_or_tag() {
        let mut r: HostileRecord = serde_json::from_str(
            r#"{"id":"1","hostile_name":"H","level":1,"ship_class":"survey","armor":1.0,"shield_deflection":1.0,"dodge":1.0,"hull_health":1.0,"shield_health":1.0,"faction":{"id":0,"loca_id":82001}}"#,
        )
        .unwrap();
        assert!(r.is_aggregation_hostile());
        r.faction = None;
        r.hostile_tags = vec!["aggregation_hostile".into()];
        assert!(r.is_aggregation_hostile());
        r.hostile_tags.clear();
        assert!(!r.is_aggregation_hostile());
    }

    #[test]
    fn load_hostile_record_populates_armada_hull_grade() {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("data/hostiles");
        let g6_solo =
            load_hostile_record(&dir, "2274678463").expect("Conqueror Borg Solo Armada L65");
        assert_eq!(g6_solo.hull_grade, Some(6));
        let non_armada = load_hostile_record(&dir, "1127817100").expect("non-armada hostile");
        assert_eq!(non_armada.hull_grade, None);
    }
}
