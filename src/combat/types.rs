//! Shared combat types and constants.

use serde::{Deserialize, Serialize};
use serde_json::Map;
use serde_json::Value;

/// Combat mitigation parity implementation migrated from
/// `tools/combat_engine/mitigation.py`.
///
pub const EPSILON: f64 = 1e-9;

/// Bankers rounding (round half to even). Used for shots per weapon: n_w(r) = round_half_even(n_w0 * (1 + B_shots)).
#[inline]
pub fn round_half_even(x: f64) -> u32 {
    let fl = x.floor();
    let frac = x - fl;
    let fl_u = fl as u32;
    if frac < 0.5 {
        fl_u
    } else if frac > 0.5 {
        fl_u + 1
    } else {
        // tie: round to nearest even
        if fl_u.is_multiple_of(2) {
            fl_u
        } else {
            fl_u + 1
        }
    }
}

/// Effective shots for one weapon in a combat round: `round_half_even(n_w0 * (1 + B_shots))`.
///
/// `shots_bonus_sum` is the summed fractional bonus from active [`AbilityEffect::ShotsBonus`] entries
/// (e.g. `0.1` => +10%). Pass `0.0` when modeling a combatant with no shots bonus (e.g. hostile
/// counter-fire today, where only the player crew contributes `B_shots` in the combat engine).
#[inline]
pub fn effective_shots_for_weapon(base_shots: u32, shots_bonus_sum: f64) -> u32 {
    round_half_even(base_shots as f64 * (1.0 + shots_bonus_sum))
}

/// Effective shots for one weapon including additive flat shots (`op=1 Add` on `ShotsPerAttack`,
/// e.g. S.S. Revenant Mark II refit `+10` flat shots).
///
/// Percentage bonuses (`op=3 MultiplyAdd`, e.g. Dajash Tolra `+100%` base shots) scale `base_shots`
/// only; flat shots add after percentage scaling (`round_half_even(n_w0 * (1 + B_shots) + flat)`).
/// Live-verified on S.S. Revenant (`4/2/2/4` base) vs Borg Type 03.0/03.1/03.2: `14/12/12/14`
/// without Dajash Tolra and `18/14/14/18` with Dajash Tolra.
#[inline]
pub fn effective_shots_for_weapon_with_flat(
    base_shots: u32,
    shots_bonus_sum: f64,
    flat_shots_bonus: f64,
) -> u32 {
    if flat_shots_bonus == 0.0 || !flat_shots_bonus.is_finite() {
        return effective_shots_for_weapon(base_shots, shots_bonus_sum);
    }
    round_half_even((base_shots as f64 * (1.0 + shots_bonus_sum) + flat_shots_bonus).max(0.0))
}

pub const MAX_COMBAT_ROUNDS: u32 = 100;
/// Morale status: while active, all piercing stats (armor piercing, shield piercing, accuracy)
/// are increased by this fraction for each weapon attack, applied after all other bonuses.
pub const MORALE_PIERCING_BONUS: f64 = 0.10;
/// When target has Hull Breach, critical damage is multiplied by this factor (per game rules).
pub const HULL_BREACH_CRIT_BONUS: f64 = 1.5;
pub const BURNING_HULL_DAMAGE_PER_ROUND: f64 = 0.01;
pub const ASSIMILATED_EFFECTIVENESS_MULTIPLIER: f64 = 0.75;

pub const SURVEY_COEFFICIENTS: (f64, f64, f64) = (0.3, 0.3, 0.3);
pub const BATTLESHIP_COEFFICIENTS: (f64, f64, f64) = (0.55, 0.2, 0.2);
pub const EXPLORER_COEFFICIENTS: (f64, f64, f64) = (0.2, 0.55, 0.2);
pub const INTERCEPTOR_COEFFICIENTS: (f64, f64, f64) = (0.2, 0.2, 0.55);

/// One **enemy type** label: who or what you are fighting in Star Trek Fleet Command.
///
/// Kobayashi currently simulates one style of fight (player ship vs a single defender with
/// shared round/weapon rules). This enum classifies the **opponent category** (hostile, armada,
/// PvP target, etc.); mechanics, data sources, and UI can branch on it as support lands.
///
/// For PvP variants, read “enemy” as the **opposing player entity** (ship or station).
///
/// An engagement may carry **several** labels at once (e.g. moving hostile plus wave defense). Use
/// [`EnemyTypes`] for the full list; this enum is a single tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EnemyType {
    /// Opposing player ship (space PvP).
    PvpSpace,
    /// Opposing player station.
    PvpStation,
    /// Standard system hostiles (“reds”) — the case the simulator has targeted most so far.
    RedMovingSpace,
    /// Wave defense (often combined with other [`EnemyType`] values in [`EnemyTypes`]).
    Waves,
    /// Mission bosses (“yellows”).
    MissionBosses,
    /// Q's Trial / "QTrial" event encounters.
    QTrial,
    GroupArmadas,
    SoloArmadas,
    InvadingEntities,
    Assaults,
    OutpostArmadas,
    OutpostRetaliationAttackers,
}

/// Every enemy-type tag that applies to one engagement (hostile row, scenario, import, etc.).
///
/// Serialized as a JSON **array** of snake_case strings, e.g. `["red_moving_space","waves"]`.
/// Order is preserved; callers may use “first = broadest category” as a convention — not enforced
/// here. Duplicate entries are allowed; use [`EnemyTypes::dedup`] if you need uniqueness.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct EnemyTypes(pub Vec<EnemyType>);

impl Default for EnemyTypes {
    fn default() -> Self {
        Self(vec![EnemyType::RedMovingSpace])
    }
}

impl EnemyTypes {
    pub fn new(tags: Vec<EnemyType>) -> Self {
        Self(tags)
    }

    pub fn single(tag: EnemyType) -> Self {
        Self(vec![tag])
    }

    pub fn contains(&self, tag: EnemyType) -> bool {
        self.0.contains(&tag)
    }

    /// Same tags, adjacent duplicates collapsed, original order kept.
    pub fn dedup(&mut self) {
        self.0.dedup();
    }

    /// Copy of `self` with [`EnemyTypes::dedup`] applied.
    pub fn deduplicated(mut self) -> Self {
        self.dedup();
        self
    }
}

impl std::ops::Deref for EnemyTypes {
    type Target = [EnemyType];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<EnemyType> for EnemyTypes {
    fn from(tag: EnemyType) -> Self {
        Self::single(tag)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShipType {
    Survey,
    Armada,
    Battleship,
    Explorer,
    Interceptor,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct DefenderStats {
    pub armor: f64,
    pub shield_deflection: f64,
    pub dodge: f64,
}

/// Per-side sum of crewed-officer Attack / Defense / Health stats. Each crewed officer contributes
/// at weight 1.0 regardless of slot (see `docs/OFFICER_STAT_FORMULA.md` §1). The values fed in are
/// already post-multiplied by the profile's `officer_attack` / `officer_defense` / `officer_health`
/// bonuses (the ~+1.25% Cerritos crewing delta from §2e) and by any officer-stat ability buffs.
///
/// Defined in Phase 1 of the officer-A/D/H runtime work. Consumed in Phase 2 (breakpoint lookup +
/// ship-stat wiring) and Phase 3 (`officerstatall` / `officerstathealth` ability modifiers).
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct CrewOfficerStatTotals {
    pub attack: f64,
    pub defense: f64,
    pub health: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct AttackerStats {
    pub armor_piercing: f64,
    pub shield_piercing: f64,
    pub accuracy: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EventSource {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub officer_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ship_ability_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostile_ability_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_bonus_source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatEvent {
    pub event_type: String,
    pub round_index: u32,
    pub phase: String,
    pub source: EventSource,
    #[serde(default)]
    pub values: Map<String, Value>,
    /// Sub-round (weapon) index when tracing multi-weapon resolution. Omitted when None.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub weapon_index: Option<u32>,
}

/// Major hostile / opponent faction for gating ship abilities ("against Klingon", etc.).
/// Derived from data.stfc.space hostile `faction` + `translations-factions` `faction_name` loca ids.
/// Unmapped or missing faction → [`OpponentFactionTag::Unknown`] (faction-gated abilities do not fire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OpponentFactionTag {
    #[default]
    Unknown,
    Federation,
    Klingon,
    Romulan,
    Borg,
    Cardassian,
    Augment,
    Dominion,
    MirrorUniverse,
    Assimilated,
    ExBorg,
    Swarm,
    Actian,
    GornHuntingPack,
    Xindi,
    Breen,
    VenariRal,
}

impl OpponentFactionTag {
    /// Parse hostile / ship-catalog / LCARS faction slug (`klingon`, `mirror_universe`, `gorn`, …).
    /// Unknown slugs return `None` (callers skip faction gating rather than matching every defender).
    pub fn from_data_slug(s: &str) -> Option<Self> {
        let k = s.trim().to_lowercase().replace('-', "_");
        match k.as_str() {
            "unknown" => Some(Self::Unknown),
            "federation" => Some(Self::Federation),
            "klingon" => Some(Self::Klingon),
            "romulan" => Some(Self::Romulan),
            "borg" => Some(Self::Borg),
            "cardassian" => Some(Self::Cardassian),
            "augment" => Some(Self::Augment),
            "dominion" => Some(Self::Dominion),
            "mirror_universe" => Some(Self::MirrorUniverse),
            "assimilated" => Some(Self::Assimilated),
            "ex_borg" | "exborg" => Some(Self::ExBorg),
            "swarm" => Some(Self::Swarm),
            "actian" => Some(Self::Actian),
            "gorn_hunting_pack" | "gorn" => Some(Self::GornHuntingPack),
            "xindi" => Some(Self::Xindi),
            "breen" => Some(Self::Breen),
            "venari_ral" | "venra" => Some(Self::VenariRal),
            _ => None,
        }
    }

    /// Canonical `snake_case` slug matching [`Self::from_data_slug`], or `None` for `Unknown`.
    pub const fn as_data_slug(self) -> Option<&'static str> {
        match self {
            Self::Unknown => None,
            Self::Federation => Some("federation"),
            Self::Klingon => Some("klingon"),
            Self::Romulan => Some("romulan"),
            Self::Borg => Some("borg"),
            Self::Cardassian => Some("cardassian"),
            Self::Augment => Some("augment"),
            Self::Dominion => Some("dominion"),
            Self::MirrorUniverse => Some("mirror_universe"),
            Self::Assimilated => Some("assimilated"),
            Self::ExBorg => Some("ex_borg"),
            Self::Swarm => Some("swarm"),
            Self::Actian => Some("actian"),
            Self::GornHuntingPack => Some("gorn_hunting_pack"),
            Self::Xindi => Some("xindi"),
            Self::Breen => Some("breen"),
            Self::VenariRal => Some("venari_ral"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceMode {
    Off,
    Events,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimulationConfig {
    pub rounds: u32,
    pub seed: u64,
    pub trace_mode: TraceMode,
    /// Hull damage already applied to the attacker before round 1 (chain grinding: carry-over HHP).
    /// Clamped to `[0, attacker.hull_health]` in the engine. Default 0.
    #[serde(default)]
    pub initial_attacker_hull_damage: f64,
    /// **Experimental:** When `Some(p)`, `p` is the profile `weapon_damage` additive bonus (same units
    /// as [`crate::data::profile::get_bonus`] — fraction added by `apply_profile_to_attacker`, e.g. `0.65` = +65%).
    /// Outgoing shot damage uses `weapon_attack * (p + pre_attack_multiplier) / (1 + p)` instead of
    /// `weapon_attack * pre_attack_multiplier`, i.e. profile bonus and dynamic `pre_attack_modifier_sum`
    /// share one pool `(1 + p + sum)` on the pre-profile weapon base. See `docs/GALAXY_CLASS_DAMAGE_STACKING_FINDINGS.md`.
    #[serde(default)]
    pub weapon_damage_profile_additive_pool: Option<f64>,
    /// Profile `weapon_damage` additive bonus `p` (fraction, e.g. `0.65` = +65%), same units as
    /// [`crate::data::profile::apply_profile_to_attacker`]. Used to dilute
    /// [`crate::combat::abilities::AbilityEffect::GalaxyAdditiveWeaponDamageGrowth`] and
    /// [`crate::combat::abilities::AbilityEffect::BaseWeaponDamageBonus`] as `×(1+g/(1+p))`.
    #[serde(default)]
    pub profile_weapon_damage_fraction: f64,
    /// Symmetric PvP defender `weapon_damage` additive pool fraction `p_def` (0.0 for hostiles
    /// and bare synthetic defenders). Used to dilute defender-side
    /// [`crate::combat::abilities::AbilityEffect::BaseWeaponDamageBonus`] on counter-fire.
    #[serde(default)]
    pub defender_profile_weapon_damage_fraction: f64,
    /// Upstream defender hostile `faction.id` for canonical `EnemyHullFaction` / [`crate::combat::abilities::AbilityCondition::DefenderHullFactionIdIs`]. `0` when unknown or not loaded.
    #[serde(default)]
    pub defender_hull_faction_id: i64,
    /// Native `HullSpec.grade` for the defending hostile; `0` when unknown or not loaded.
    #[serde(default)]
    pub defender_hull_grade: u32,
    /// Bitmask from [`crate::data::hostile::HostileRecord::hostile_tag_mask`] / [`crate::combat::hostile_tags`]; `0` when unset or non-hostile defender.
    #[serde(default)]
    pub defender_hostile_tag_mask: u32,
    /// Player hull owner faction for [`crate::combat::abilities::AbilityCondition::AttackerOwnerFactionIs`] and dual-gated research seats.
    #[serde(default)]
    pub attacker_owner_faction: OpponentFactionTag,
    /// STFC engagement category tags (solo vs group armada, wave defense, etc.) for officer [`crate::combat::abilities::AbilityCondition::EngagementIncludes`].
    /// Default is only [`EnemyType::RedMovingSpace`]; set from [`crate::data::hostile::HostileRecord::engagement_enemy_types`] when curated.
    #[serde(default)]
    pub engagement_enemy_types: EnemyTypes,
    /// Optional hostile level for canonical `TargetMaxLevel` (`AbilityCondition::DefenderLevelAtMost`).
    #[serde(default)]
    pub defender_level: Option<u32>,
    /// Canonical officer ids assigned to the attacker (captain, bridge, below) for
    /// **Evolutionary Assimilation** vs Conqueror Borg: when any id matches the curated forbidden
    /// roster and beam suppression is inactive, combat ends in instant hull loss. Empty: do not
    /// apply this mechanic.
    #[serde(default)]
    pub attacker_roster_officer_ids: Vec<String>,
    /// Additive shield mitigation fraction for damage **to the player ship** on hostile counter-fire
    /// (incoming), for combat rounds `1..=incoming_shield_mitigation_bonus_rounds` inclusive.
    /// Does not affect outbound shots or catalog/profile flat `shield_mitigation` alone.
    #[serde(default)]
    pub incoming_shield_mitigation_bonus: f64,
    /// When zero, [`Self::incoming_shield_mitigation_bonus`] is ignored. Otherwise rounds are 1-based
    /// (round 1 = first combat round).
    #[serde(default)]
    pub incoming_shield_mitigation_bonus_rounds: u32,
    /// Optional positive override for decay applied to player max hull at round start after regen.
    /// Zero selects the active defender crew's hyperthermic decay effects.
    #[serde(default)]
    pub attacker_hyperthermic_decay_fraction: f64,
    /// When `true` and [`Self::trace_mode`] is [`TraceMode::Events`], emit `state_snapshot` trace rows
    /// ([`crate::combat::snapshot::CombatStateSnapshot`]). Ignored when tracing is off.
    #[serde(default)]
    pub emit_state_snapshots: bool,
    /// Verified STFC `CombatBattleType` id derived from the resolved scenario context
    /// (`2` red/wave hostile, `3` mission boss / Q's Trial, `4` PvP capture/mining node,
    /// `7` group armada / invading entity, `8` solo armada, `17` outpost armada,
    /// `18` outpost retaliator, `1` open-space/station PvP). `None` fails closed with diagnostic.
    #[serde(default)]
    pub combat_battle_type_id: Option<u32>,
    /// Tactical overworld context (open space, station, capture node, mining node, takeover).
    #[serde(default)]
    pub combat_game_context: CombatGameContext,
    /// True when the attacker combatant is in the defending role (`SelfDefending` true,
    /// `SelfAttacking` false). In PvP, the defending side's perspective inverts this flag.
    #[serde(default)]
    pub attacker_is_defending: bool,
    /// True when the attacker combatant is docked at / defending its station (`SelfAtStation`).
    /// In PvP station raids (`EnemyType::PvpStation`), the defending side automatically receives `true`.
    #[serde(default)]
    pub attacker_at_station: bool,
}

impl Default for SimulationConfig {
    fn default() -> Self {
        Self {
            rounds: 3,
            seed: 7,
            trace_mode: TraceMode::Off,
            initial_attacker_hull_damage: 0.0,
            weapon_damage_profile_additive_pool: None,
            profile_weapon_damage_fraction: 0.0,
            defender_profile_weapon_damage_fraction: 0.0,
            defender_hull_faction_id: 0,
            defender_hull_grade: 0,
            defender_hostile_tag_mask: 0,
            attacker_owner_faction: OpponentFactionTag::Unknown,
            engagement_enemy_types: EnemyTypes::default(),
            defender_level: None,
            attacker_roster_officer_ids: Vec::new(),
            incoming_shield_mitigation_bonus: 0.0,
            incoming_shield_mitigation_bonus_rounds: 0,
            attacker_hyperthermic_decay_fraction: 0.0,
            emit_state_snapshots: false,
            combat_battle_type_id: None,
            combat_game_context: CombatGameContext::OpenSpace,
            attacker_is_defending: false,
            attacker_at_station: false,
        }
    }
}

/// Tactical overworld / battleground context for canonical `CombatGameContext`
/// (`game_context=...`) and station defense (`SelfAtStation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CombatGameContext {
    /// Standard open-space fight (default for PvE and open-space PvP).
    #[default]
    OpenSpace,
    /// Docked at / defending a player starbase (`SelfAtStation`).
    Station,
    /// Territory Capture Node PvP (`game_context=capture_node`, `battle_types=[4]`).
    CaptureNode,
    /// Resource Mining Node PvP (`game_context=mining_node`, `battle_types=[4]`).
    MiningNode,
    /// Territory Takeover PvP (`game_context=takeover`).
    Takeover,
}

impl CombatGameContext {
    pub fn from_data_slug(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "open_space" | "space" | "default" => Some(Self::OpenSpace),
            "station" => Some(Self::Station),
            "capture_node" => Some(Self::CaptureNode),
            "mining_node" => Some(Self::MiningNode),
            "takeover" => Some(Self::Takeover),
            _ => None,
        }
    }

    pub const fn as_data_slug(self) -> &'static str {
        match self {
            Self::OpenSpace => "open_space",
            Self::Station => "station",
            Self::CaptureNode => "capture_node",
            Self::MiningNode => "mining_node",
            Self::Takeover => "takeover",
        }
    }
}

/// Canonical `snake_case` key for [`EnemyType`] (matching serde serialization and
/// `data/officers/eligibility_matrix.json` keys).
pub const fn enemy_type_to_key(et: EnemyType) -> &'static str {
    match et {
        EnemyType::PvpSpace => "pvp_space",
        EnemyType::PvpStation => "pvp_station",
        EnemyType::RedMovingSpace => "red_moving_space",
        EnemyType::Waves => "waves",
        EnemyType::MissionBosses => "mission_bosses",
        EnemyType::QTrial => "q_trial",
        EnemyType::GroupArmadas => "group_armadas",
        EnemyType::SoloArmadas => "solo_armadas",
        EnemyType::InvadingEntities => "invading_entities",
        EnemyType::Assaults => "assaults",
        EnemyType::OutpostArmadas => "outpost_armadas",
        EnemyType::OutpostRetaliationAttackers => "outpost_retaliation_attackers",
    }
}

/// High-level opponent category derived from target selection and explicit engagement mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpponentKind {
    /// NPC hostile target (system red, armada, outpost, boss, wave, etc.).
    #[default]
    NpcHostile,
    /// Opposing player ship in open space (PvP).
    PlayerShip,
    /// Opposing player starbase / defense platform (station PvP).
    PlayerStation,
}

impl OpponentKind {
    pub const fn is_npc_hostile(self) -> bool {
        matches!(self, Self::NpcHostile)
    }

    /// True for any player-owned defender (`PlayerShip` or `PlayerStation`; canonical `EnemyPlayer`).
    pub const fn is_player(self) -> bool {
        matches!(self, Self::PlayerShip | Self::PlayerStation)
    }

    pub const fn is_player_station(self) -> bool {
        matches!(self, Self::PlayerStation)
    }

    /// Canonical `snake_case` wire slug matching serde serialization.
    pub const fn as_data_slug(self) -> &'static str {
        match self {
            Self::NpcHostile => "npc_hostile",
            Self::PlayerShip => "player_ship",
            Self::PlayerStation => "player_station",
        }
    }
}

/// Parse `snake_case` slug from LCARS `engagement_includes` / JSON (same strings as [`EnemyType`] serde).
pub fn enemy_type_from_engagement_slug(s: &str) -> Option<EnemyType> {
    let slug = s.trim().to_ascii_lowercase().replace('-', "_");
    serde_json::from_value(serde_json::Value::String(slug)).ok()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimulationResult {
    /// Legacy hull-plus-shield counter, including hull overkill; some optimizer
    /// callers depend on that behavior. Not a target HP-pool/kill-summary gauge.
    pub total_damage: f64,
    pub attacker_won: bool,
    /// True when the fight ended because both ships survived to the configured round cap
    /// (`SimulationConfig::rounds`, clamped to [`MAX_COMBAT_ROUNDS`]). A timeout yields no
    /// kill/loot in game, so this always coincides with `attacker_won == false` — the name is
    /// historical; read it as "ended by round limit", not "winner decided by round limit".
    pub winner_by_round_limit: bool,
    pub rounds_simulated: u32,
    pub attacker_hull_remaining: f64,
    pub defender_hull_remaining: f64,
    /// Defender shield HP remaining at end of combat (0 when shields were depleted).
    #[serde(default)]
    pub defender_shield_remaining: f64,
    /// Attacker shield HP remaining at end of combat (replay/debug; chain mode resets SHP each link).
    #[serde(default)]
    pub attacker_shield_remaining: f64,
    pub events: Vec<CombatEvent>,
    /// When true, attacker combat-begin effects included [`AbilityEffect::ConquerorBorgBeamSuppression`] vs a tagged Conqueror Borg defender. Instant-kill beam resolution reads this when implemented.
    #[serde(default)]
    pub conqueror_borg_beam_suppression: bool,
    /// Legacy isolytic leg × final apex factor, summed before shield routing and
    /// HP caps. Includes discarded shield allocation and hull overkill. Outbound
    /// `damage_application` traces separately expose actual weapon HP removal.
    #[serde(default)]
    pub total_isolytic_damage: f64,
}

/// Weapon damage type (energy, kinetic, or polaron). Sourced from upstream `weapon_type`
/// (1 = Energy, 2 = Kinetic, 6 = Polaron); `Unknown` when the data source carries no type
/// (legacy fixtures, scalar-attack fallback). Weapon-type-scoped effects match `Unknown`
/// leniently, preserving pre-typed behavior; `Polaron` weapons bypass standard mitigation,
/// Apex Barrier, Critical Mitigation, and shields and do not match Kinetic/Energy scopes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeaponType {
    #[default]
    Unknown,
    Energy,
    Kinetic,
    Polaron,
}

impl WeaponType {
    pub fn is_unknown(&self) -> bool {
        *self == WeaponType::Unknown
    }
}

/// A weapon first fires on its warm-up round and repeats at its cooldown interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponFiringSchedule {
    pub first_round: u32,
    pub interval_rounds: u32,
}

impl WeaponFiringSchedule {
    pub fn fires_in_round(self, round: u32) -> bool {
        self.first_round > 0
            && self.interval_rounds > 0
            && round >= self.first_round
            && (round - self.first_round).is_multiple_of(self.interval_rounds)
    }
}

/// Per-weapon stats for sub-round resolution. Optional fields override [`Combatant`] ship-level
/// pierce/crit/proc for that weapon index only; unset → use combatant defaults.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct WeaponStats {
    pub attack: f64,
    /// Unbuffed native component damage, before profile and officer scaling.
    /// Absent for sources that do not expose component base damage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_base_attack: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firing_schedule: Option<WeaponFiringSchedule>,
    /// Base shots per weapon per round (n_w,0). When absent, 1. Effective shots = [`effective_shots_for_weapon`] with the round's `B_shots` sum.
    #[serde(default)]
    pub shots: Option<u32>,
    /// Damage-through pierce bonus for this weapon (same units as [`Combatant::pierce`]).
    #[serde(default)]
    pub pierce: Option<f64>,
    #[serde(default)]
    pub crit_chance: Option<f64>,
    /// Per-weapon crit damage tier when set; else [`Combatant::crit_multiplier`].
    #[serde(default)]
    pub crit_multiplier: Option<f64>,
    #[serde(default)]
    pub proc_chance: Option<f64>,
    #[serde(default)]
    pub proc_multiplier: Option<f64>,
    /// Damage type of this weapon; `Unknown` for data sources without weapon typing.
    #[serde(default, skip_serializing_if = "WeaponType::is_unknown")]
    pub weapon_type: WeaponType,
}

/// Parameters for dynamic mitigation computation at combat time.
/// When present on a [`Combatant`], the engine computes mitigation per-shot from these stats
/// instead of the pre-computed `mitigation` scalar; while attacker Morale is active the piercing
/// stats are boosted last via [`crate::combat::mitigation::apply_morale_piercing`].
/// On the player combatant, this supplies unbuffed raw defense/opponent piercing
/// for inbound counter-fire, including round-start base-mitigation-stat bonuses.
/// Missing/all-zero raw defense keeps the legacy weighted-fraction calculation.
#[derive(Debug, Clone, PartialEq)]
pub struct HostileMitigationParams {
    /// Native stat getters round final defense points before mitigation.
    /// Synthetic raw-stat contexts can retain fractional arithmetic with false.
    pub round_native_defense_stats: bool,
    pub defender_stats: DefenderStats,
    /// Defender raw stats used for the precomputed per-weapon pierce baseline.
    /// Hostile mitigation abilities can scale `defender_stats` separately; None
    /// uses that same context for callers constructing combatants directly.
    pub weapon_pierce_defender_stats: Option<DefenderStats>,
    pub base_attacker_stats: AttackerStats,
    /// Optional profile piercing bonus fractions (`armor_piercing`, `shield_piercing`, `accuracy`)
    /// already folded into `base_attacker_stats`, used to dilute `BasePiercingStatsBonus` into
    /// the shared native `MultVal` percentage pool. `None` treats `base_attacker_stats` as raw.
    pub profile_piercing_fractions: Option<AttackerStats>,
    /// Opponent piercing/accuracy in weapon order. Empty/missing rows use aggregate stats.
    pub base_attacker_weapon_stats: Vec<AttackerStats>,
    pub ship_type: ShipType,
    pub mystery_mitigation_factor: f64,
    pub floor: f64,
    pub ceiling: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Combatant {
    pub id: String,
    pub attack: f64,
    /// Aggregated mitigation scalar. After `apply_profile_to_attacker` ran, this is the
    /// clamped sum `armor + shield_deflection + dodge + damage_reduction`. Retained for
    /// backward compatibility with consumers that read a single scalar; the per-shot
    /// inbound counter-fire path in `engine.rs` applies the individual bonus
    /// fractions to raw stats when available, or weights them as a legacy fallback.
    pub mitigation: f64,
    /// Static armor bonus fraction when raw defense context is available. Populated
    /// from profile/crew fractions plus officer Defense converted from raw amounts.
    /// Legacy inputs without raw context retain weighted-component semantics.
    #[serde(default)]
    pub armor: f64,
    /// Static shield-deflection bonus, with the same units and fallback as `armor`.
    #[serde(default)]
    pub shield_deflection: f64,
    /// Static dodge bonus, with the same units and fallback as `armor`.
    #[serde(default)]
    pub dodge: f64,
    /// Flat damage reduction (post-mitigation, not subject to ship-type coefficients).
    #[serde(default)]
    pub damage_reduction: f64,
    pub pierce: f64,
    pub crit_chance: f64,
    pub crit_multiplier: f64,
    /// Defensive clamp: per-shot crit resolution enforces `effective_crit_multiplier ≥
    /// crit_damage_floor` AFTER any attacker-outbound crit-damage reduction is applied
    /// and BEFORE hull-breach amplification; defender counter-fire uses the same ordering
    /// after player-applied hostile crit-damage reduction. Populated by
    /// [`apply_profile_to_attacker`] from the `crit_damage_floor` profile key (sum across
    /// owned "Critical Damage Floor" research nodes — additive per the upstream catalog)
    /// and by modeled hostile defender-crew abilities at scenario build. When zero
    /// (default), the clamp is a no-op.
    #[serde(default)]
    pub crit_damage_floor: f64,
    pub proc_chance: f64,
    pub proc_multiplier: f64,
    pub end_of_round_damage: f64,
    pub hull_health: f64,
    #[serde(default)]
    pub shield_health: f64,
    #[serde(default = "default_shield_mitigation")]
    pub shield_mitigation: f64,
    #[serde(default)]
    pub apex_barrier: f64,
    #[serde(default)]
    pub apex_shred: f64,
    #[serde(default)]
    pub isolytic_damage: f64,
    #[serde(default)]
    pub isolytic_defense: f64,
    #[serde(default)]
    pub weapons: Vec<WeaponStats>,
    /// When set, enables per-shot dynamic mitigation using `mitigation_for_hostile`.
    /// Morale piercing bonus and MitigationAdditive effects are applied at combat time.
    #[serde(skip)]
    pub hostile_mitigation_params: Option<HostileMitigationParams>,
}

impl Default for Combatant {
    fn default() -> Self {
        Self {
            id: String::new(),
            attack: 0.0,
            mitigation: 0.0,
            armor: 0.0,
            shield_deflection: 0.0,
            dodge: 0.0,
            damage_reduction: 0.0,
            pierce: 0.0,
            crit_chance: 0.0,
            crit_multiplier: 0.0,
            crit_damage_floor: 0.0,
            proc_chance: 0.0,
            proc_multiplier: 0.0,
            end_of_round_damage: 0.0,
            hull_health: 0.0,
            shield_health: 0.0,
            shield_mitigation: default_shield_mitigation(),
            apex_barrier: 0.0,
            apex_shred: 0.0,
            isolytic_damage: 0.0,
            isolytic_defense: 0.0,
            weapons: Vec::new(),
            hostile_mitigation_params: None,
        }
    }
}

fn default_shield_mitigation() -> f64 {
    0.8
}

impl Combatant {
    /// Number of weapons (sub-rounds per round). Empty weapons list is treated as one weapon using scalar `attack`.
    pub fn weapon_count(&self) -> usize {
        self.weapons.len().max(1)
    }

    /// Older and scalar weapons without a schedule fire on every combat round.
    pub fn weapon_fires_in_round(&self, weapon_index: usize, round: u32) -> bool {
        round > 0
            && self.weapon_attack(weapon_index).is_some()
            && self
                .weapons
                .get(weapon_index)
                .and_then(|weapon| weapon.firing_schedule)
                .is_none_or(|schedule| schedule.fires_in_round(round))
    }

    /// Explicit warm-up / cooldown schedule for `weapon_index`, when present.
    pub fn weapon_firing_schedule(&self, weapon_index: usize) -> Option<WeaponFiringSchedule> {
        self.weapons
            .get(weapon_index)
            .and_then(|weapon| weapon.firing_schedule)
    }

    /// Base shots per weapon per round (n_w,0). Default 1 when not set.
    pub fn weapon_base_shots(&self, weapon_index: usize) -> u32 {
        if self.weapons.is_empty() {
            if weapon_index == 0 {
                1
            } else {
                0
            }
        } else if let Some(w) = self.weapons.get(weapon_index) {
            w.shots.unwrap_or(1)
        } else {
            0
        }
    }

    /// Attack value for weapon at index. Returns None if index >= weapon_count (caller should not fire).
    pub fn weapon_attack(&self, weapon_index: usize) -> Option<f64> {
        if self.weapons.is_empty() {
            if weapon_index == 0 {
                Some(self.attack)
            } else {
                None
            }
        } else {
            self.weapons.get(weapon_index).map(|w| w.attack)
        }
    }

    /// Component damage before profile and officer multipliers, if available.
    pub fn weapon_component_base_attack(&self, weapon_index: usize) -> Option<f64> {
        self.weapons.get(weapon_index)?.component_base_attack
    }

    fn weapon_row(&self, weapon_index: usize) -> Option<&WeaponStats> {
        self.weapons.get(weapon_index)
    }

    pub fn weapon_pierce(&self, weapon_index: usize) -> f64 {
        self.weapon_row(weapon_index)
            .and_then(|w| w.pierce)
            .unwrap_or(self.pierce)
    }

    /// Damage type of the weapon at `weapon_index`; `Unknown` for the scalar-attack fallback
    /// weapon and for indices past the end of the weapons list.
    pub fn weapon_type(&self, weapon_index: usize) -> WeaponType {
        self.weapon_row(weapon_index)
            .map(|w| w.weapon_type)
            .unwrap_or(WeaponType::Unknown)
    }

    pub fn weapon_crit_chance(&self, weapon_index: usize) -> f64 {
        self.weapon_row(weapon_index)
            .and_then(|w| w.crit_chance)
            .unwrap_or(self.crit_chance)
    }

    pub fn weapon_crit_multiplier(&self, weapon_index: usize) -> f64 {
        self.weapon_row(weapon_index)
            .and_then(|w| w.crit_multiplier)
            .unwrap_or(self.crit_multiplier)
    }

    pub fn weapon_proc_chance(&self, weapon_index: usize) -> f64 {
        self.weapon_row(weapon_index)
            .and_then(|w| w.proc_chance)
            .unwrap_or(self.proc_chance)
    }

    pub fn weapon_proc_multiplier(&self, weapon_index: usize) -> f64 {
        self.weapon_row(weapon_index)
            .and_then(|w| w.proc_multiplier)
            .unwrap_or(self.proc_multiplier)
    }
}

#[derive(Debug, Default)]
pub struct TraceCollector {
    enabled: bool,
    events: Vec<CombatEvent>,
}

impl TraceCollector {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            events: Vec::new(),
        }
    }

    pub fn record(&mut self, event: CombatEvent) {
        if self.enabled {
            self.events.push(event);
        }
    }

    /// Records an event only when tracing is enabled. The closure is not called when disabled,
    /// avoiding allocation and construction of CombatEvent when TraceMode::Off.
    pub fn record_if(&mut self, f: impl FnOnce() -> CombatEvent) {
        if self.enabled {
            self.events.push(f());
        }
    }

    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn events(self) -> Vec<CombatEvent> {
        self.events
    }
}

impl ShipType {
    /// Parse slug from ship catalogs, hull ability conditions, or LCARS (`battleship`, `explorer`, …).
    pub fn from_data_slug(s: &str) -> Option<Self> {
        let k = s.trim().to_lowercase().replace('-', "_");
        match k.as_str() {
            "battleship" => Some(Self::Battleship),
            "explorer" => Some(Self::Explorer),
            "interceptor" => Some(Self::Interceptor),
            "survey" => Some(Self::Survey),
            "armada" => Some(Self::Armada),
            _ => None,
        }
    }

    pub const fn as_data_slug(self) -> &'static str {
        match self {
            Self::Battleship => "battleship",
            Self::Explorer => "explorer",
            Self::Interceptor => "interceptor",
            Self::Survey => "survey",
            Self::Armada => "armada",
        }
    }

    pub const fn coefficients(self) -> (f64, f64, f64) {
        match self {
            Self::Survey => SURVEY_COEFFICIENTS,
            Self::Armada => SURVEY_COEFFICIENTS,
            Self::Battleship => BATTLESHIP_COEFFICIENTS,
            Self::Explorer => EXPLORER_COEFFICIENTS,
            Self::Interceptor => INTERCEPTOR_COEFFICIENTS,
        }
    }
}

#[cfg(test)]
mod enemy_types_tests {
    use super::*;

    #[test]
    fn enemy_types_json_is_flat_array() {
        let t = EnemyTypes(vec![EnemyType::RedMovingSpace, EnemyType::Waves]);
        let j = serde_json::to_string(&t).unwrap();
        assert_eq!(j, r#"["red_moving_space","waves"]"#);
        let back: EnemyTypes = serde_json::from_str(&j).unwrap();
        assert_eq!(t, back);
    }

    #[test]
    fn default_enemy_types_is_red_moving_only() {
        let d = EnemyTypes::default();
        assert_eq!(d.len(), 1);
        assert!(d.contains(EnemyType::RedMovingSpace));
    }

    #[test]
    fn contains_and_from_single() {
        let t: EnemyTypes = EnemyType::SoloArmadas.into();
        assert!(t.contains(EnemyType::SoloArmadas));
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn dedup_adjacent_only() {
        let mut t = EnemyTypes(vec![
            EnemyType::Waves,
            EnemyType::Waves,
            EnemyType::RedMovingSpace,
            EnemyType::Waves,
        ]);
        t.dedup();
        assert_eq!(
            t.0,
            vec![
                EnemyType::Waves,
                EnemyType::RedMovingSpace,
                EnemyType::Waves,
            ]
        );
    }
}

#[cfg(test)]
mod weapon_type_tests {
    use super::*;

    #[test]
    fn weapon_stats_without_weapon_type_deserializes_as_unknown() {
        let w: WeaponStats = serde_json::from_str(r#"{ "attack": 1000.0, "shots": 2 }"#).unwrap();
        assert_eq!(w.weapon_type, WeaponType::Unknown);
    }

    #[test]
    fn weapon_stats_weapon_type_round_trips_and_skips_unknown() {
        let w: WeaponStats =
            serde_json::from_str(r#"{ "attack": 1.0, "weapon_type": "kinetic" }"#).unwrap();
        assert_eq!(w.weapon_type, WeaponType::Kinetic);
        let j = serde_json::to_string(&w).unwrap();
        assert!(j.contains(r#""weapon_type":"kinetic""#));
        let untyped = WeaponStats {
            attack: 1.0,
            ..Default::default()
        };
        let j = serde_json::to_string(&untyped).unwrap();
        assert!(
            !j.contains("weapon_type"),
            "Unknown must be skipped so legacy serialized output stays stable: {j}"
        );
    }

    #[test]
    fn combatant_weapon_type_falls_back_to_unknown() {
        let mut c = Combatant {
            attack: 100.0,
            ..Default::default()
        };
        assert_eq!(c.weapon_type(0), WeaponType::Unknown); // scalar-attack fallback weapon
        c.weapons.push(WeaponStats {
            attack: 1.0,
            weapon_type: WeaponType::Energy,
            ..Default::default()
        });
        assert_eq!(c.weapon_type(0), WeaponType::Energy);
        assert_eq!(c.weapon_type(5), WeaponType::Unknown); // past the end
    }
}
