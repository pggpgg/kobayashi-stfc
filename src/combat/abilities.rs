use std::borrow::Cow;

use crate::combat::condition::round_in_inclusive_first_n;
use crate::combat::types::{
    CombatGameContext, EnemyType, EnemyTypes, OpponentFactionTag, ShipType,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbilityClass {
    CaptainManeuver,
    BridgeAbility,
    BelowDeck,
    /// Ship hull ability (e.g. when hit, increase armor/shield piercing). Evaluated per round like officer abilities.
    ShipAbility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingWindow {
    CombatBegin,
    RoundStart,
    AttackPhase,
    /// After each weapon sub-round (outbound shots for that weapon and defender counter); stacks carry into later weapons this round only.
    AfterSubround,
    DefensePhase,
    RoundEnd,
    /// When the **defender's** (enemy's) shields reach 0 — e.g. `on_enemy_shield_break`, or legacy
    /// `on_shield_break` with LCARS `target: enemy` (Yan'Agh-style).
    ShieldBreak,
    /// When **this crew's ship** (the attacker in PvE) loses shields — counter-fire and similar.
    /// LCARS: `on_own_shield_break` / `on_shield_break` with `target: self` (Mudd, Vemet, …).
    SelfShieldBreak,
    /// When this ship destroys a target (on_kill).
    Kill,
    /// When the defender **enters** the hull-breached state from a [`AbilityEffect::HullBreach`] proc
    /// (`on_hull_breach` timing in LCARS). Not tied to a hull HP fraction threshold.
    HullBreach,
    /// When this ship takes damage (on_receive_damage).
    ReceiveDamage,
    /// Once after fight resolves (on_combat_end).
    CombatEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrewSeat {
    Captain,
    Bridge,
    BelowDeck,
    /// Virtual seat for ship hull abilities (from data.stfc.space ability array). Not officer-driven.
    Ship,
}

/// Max `(state_id, weight)` pairs on [`AbilityEffect::RandomDefenderState`] (Hierarch uses 3).
pub const RANDOM_DEFENDER_STATE_OUTCOMES_CAP: usize = 8;

/// Which incoming weapon-volley event triggers [`AbilityEffect::ReactiveDamageTaken`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DamageTakenTrigger {
    /// Canonical `HitTaken`: any hull or shield damage taken from an incoming weapon volley.
    AnyDamage,
    /// Canonical `HullDamageTaken`: gross hull damage > 0 from an incoming weapon volley.
    HullDamage,
    /// Canonical `ShieldDamageTaken`: gross shield damage > 0 from an incoming weapon volley.
    ShieldDamage,
    /// Canonical `CriticalShotTaken`: at least one critical hit landed in an incoming weapon volley.
    CriticalHit,
}

/// Which crew-wide effective officer stat axis scales an `op 5` (`MultiplyBaseAdd`) ability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrewStatAxis {
    Attack,
    Defense,
    Health,
}

/// Which combat channel receives the resolved `coefficient * effective_crew_stat` amount
/// for an `op 5` (`MultiplyBaseAdd`) officer ability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrewStatScaledTarget {
    /// PRE_ALL: added to base Armor, Shield Deflection, and Dodge before `(1 + def_pool)`.
    AllDefensesPreAll,
    /// PRE_ALL: added to base Armor before `(1 + armor_pool)`.
    BaseArmorPreAll,
    /// PRE_ALL: added to base Shield Deflection before `(1 + shield_deflection_pool)`.
    BaseShieldDeflectionPreAll,
    /// PRE_ALL: added to base Dodge before `(1 + dodge_pool)`.
    BaseDodgePreAll,
    /// PRE_ALL: added to base Armor Piercing, Shield Piercing, and Accuracy before `(1 + piercing_pool)`.
    AllPiercingPreAll,
    /// PRE_ALL: added to base Armor Piercing before `(1 + ap_pool)`.
    BaseArmorPiercingPreAll,
    /// PRE_ALL: added to base Shield Piercing before `(1 + sp_pool)`.
    BaseShieldPiercingPreAll,
    /// PRE_ALL: added to base Accuracy before `(1 + acc_pool)`.
    BaseAccuracyPreAll,
    /// Direct flat shield repair at RoundStart: `coefficient * effective_crew_stat`.
    ShieldRepairFlat,
    /// POST_ALL pre-crit per-shot weapon damage addition: `base * (1 + wd_pool) + amount`, then `* crit_mult`.
    WeaponDamageFlatPreCrit,
    /// Verified `op 6` (`MultiplyBaseSub`) flat enemy shield HP drain: `coefficient * effective_crew_stat`
    /// (e.g. Ent-E Troi, Vemet, Six Of Eleven captain, Michael Burnham).
    DefenderShieldDrainFlat,
    /// Verified `op 6` (`MultiplyBaseSub`) flat enemy defense reduction: subtracts
    /// `coefficient * effective_crew_stat` from defender Armor, Shield Deflection, and Dodge
    /// (e.g. Toli RoundStart cumulative Defense debuff vs Armadas & Invading Entities).
    DefenderAllDefensesFlatSub,
    /// Reactive `HitTaken` bridge officer Defense bonus (e.g. Bones OA `1520108895`): scenario
    /// setup resolves `coefficient * raw_bridge_defense` into a permanent per-attack
    /// [`ReactiveDamageTakenKind::BridgeOfficerDefenseFlat`] stack.
    BridgeOfficerDefense,
}

/// Effect granted once per qualifying incoming weapon volley by [`AbilityEffect::ReactiveDamageTaken`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReactiveDamageTakenKind {
    CritChanceBonus(f64),
    BaseCritDamageBonus(f64),
    AttackerShieldMitigationBonus(f64),
    BaseWeaponDamageBonus(f64),
    OpponentWeaponDamageReduction(f64),
    HostileCritChanceReduction(f64),
    /// Flat rating added to Apex Barrier (`barrier + sum`, before multiplier; e.g. Annorax `HitTaken`).
    ApexBarrierFlatBonus(f64),
    /// Multiplicative bonus applied to existing Apex Barrier (`barrier * (1 + sum)`).
    ApexBarrierMultiplierBonus(f64),
    /// Flat shield HP drained from the opponent upon taking qualifying damage (e.g. Michael Burnham).
    DrainOpponentShieldFlat(f64),
    /// PRE_ALL base defense points added to Armor, Shield Deflection, and Dodge before `(1 + def_pool)`
    /// (e.g. The Doctor `HullDamageTaken`, `num_rounds=2`).
    PreAllAllDefensesAdd(f64),
    /// PRE_ALL base piercing points added to AP, SP, and Accuracy before `(1 + piercing_pool)`
    /// (e.g. B'Elanna Torres `HitTaken`, `num_rounds=1`).
    PreAllAllPiercingAdd(f64),
    /// Flat crew Defense points added permanently to the bridge Defense pool once per qualifying
    /// incoming weapon attack (e.g. Bones OA `1520108895`, `+X% * raw_bridge_defense`), feeding
    /// dynamic crew-Defense-scaled abilities in combat (e.g. Six Of Eleven shield drain).
    BridgeOfficerDefenseFlat(f64),
    /// Fraction added to the ship's own raw Dodge `MultVal` pool on counter-fire. Granted when own
    /// shields deplete (Kerla captain), never by damage-taken triggers.
    BaseDodgeBonus(f64),
    ApplyDefenderBurning,
    ApplyDefenderHullBreach,
    ApplyAttackerMorale,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AbilityEffect {
    AttackMultiplier(f64),
    /// Fraction added to the native base weapon-damage percentage pool, which
    /// also contains compiled profile bonuses. Distinct from the separate
    /// pre-attack multiplier used by unverified legacy officer effects.
    BaseWeaponDamageBonus(f64),
    /// Fraction of the unbuffed weapon component's damage, added to the shot.
    /// Kept separate from legacy, already profile-scaled attack pools.
    ComponentBaseWeaponDamageBonus(f64),
    /// Flat number of shots deflected from each opposing weapon volley.
    IncomingShotDeflection(u32),
    /// Additive max-hull fraction from conditional research/LCARS (`0.12` ⇒ ×1.12 max hull when the seat's conditions pass).
    HullHpMultiplier(f64),
    /// Additive max-shield fraction from conditional research/LCARS (`0.08` ⇒ ×1.08 max shield when conditions pass).
    ShieldHpMultiplier(f64),
    PierceBonus(f64),
    /// Chance-gated multiplier that applies to this combatant's shot calculation when evaluated.
    /// Used for hostile-side (defender) upstream abilities on return fire.
    ProcAttackMultiplier {
        chance: f64,
        multiplier: f64,
    },
    /// Chance-gated pierce bonus that applies when evaluated.
    /// Used for hostile-side (defender) upstream abilities on return fire.
    ProcPierceBonus {
        chance: f64,
        bonus: f64,
    },
    Morale(f64),
    /// Morale that stays on the ship for `duration_rounds` rounds counting the proc round
    /// (Kirk officer, Marcus captain, Arkady captain). [`AbilityEffect::Morale`] covers one round.
    TimedMorale {
        chance: f64,
        duration_rounds: u32,
    },
    Assimilated {
        chance: f64,
        duration_rounds: u32,
    },
    HullBreach {
        chance: f64,
        duration_rounds: u32,
        requires_critical: bool,
    },
    Burning {
        chance: f64,
        duration_rounds: u32,
    },
    /// Shield HP restored as a **flat** value. [`TimingWindow::CombatBegin`] / [`TimingWindow::RoundStart`]
    /// entries are applied at the **start** of each combat round; other timings that feed the round
    /// accumulator (e.g. [`TimingWindow::RoundEnd`], [`TimingWindow::ReceiveDamage`]) apply at **round end**.
    ShieldRegen(f64),
    /// Shield HP restored as `fraction × max shield HP` at the same timings as [`AbilityEffect::ShieldRegen`].
    ShieldRegenMaxFraction(f64),
    /// Chance-gated shield HP restored as `fraction × max shield HP` on shield depletion
    /// (e.g. Eurydice bridge `ShieldsDepleted`: 35%..75% chance to restore 5% max SHP).
    /// Separate from [`Self::ShieldRegenMaxFraction`] so guaranteed regens consume zero RNG draws.
    ChanceShieldRegenMaxFraction {
        chance: f64,
        fraction: f64,
    },
    /// Hull HP restored as a **flat** value (reduces cumulative hull damage taken on that ship).
    /// Same timing split as [`AbilityEffect::ShieldRegen`].
    HullRegen(f64),
    /// Hull HP restored as `fraction × max hull HP` at the same timings as [`AbilityEffect::HullRegen`].
    HullRegenMaxFraction(f64),
    /// At [`TimingWindow::RoundStart`], heal `fraction ×` hull damage the attacker **took** in the
    /// immediately preceding combat round (gross incoming hull from counter-fire, hostile round-end
    /// hull effects, burning ticks, etc.; excludes prior heals). Round 1 has no prior round, so no
    /// heal. `fraction` is typically 0..1; multiple effects **sum** before multiplying (capped at 1).
    HullRegenPrevRoundFraction(f64),
    /// At [`TimingWindow::RoundStart`], restore shield HP `fraction ×` shield damage the attacker **took**
    /// in the immediately preceding combat round (gross shield loss on counter-fire, etc.). Round 1: none.
    /// Multiple effects **sum** (capped at 1) before multiplying gross shield damage.
    ShieldRegenPrevRoundFraction(f64),
    /// Officer-granted Apex Shred; value is decimal (0.15 = +15%).
    ApexShredBonus(f64),
    /// Officer-granted Apex Barrier; value is flat integer (e.g. 1000).
    ApexBarrierBonus(f64),
    /// Officer-granted isolytic damage bonus (decimal, e.g. 0.1 = +10%).
    IsolyticDamageBonus(f64),
    /// Officer-granted isolytic defense; flat reduction to isolytic damage taken.
    IsolyticDefenseBonus(f64),
    /// Subtracted from the enemy's isolytic damage fraction on counter-fire, floored at zero
    /// (SNW Pelia officer vs non-Armada hostiles). Distinct from [`Self::IsolyticDefenseBonus`],
    /// which divides the isolytic damage instead.
    HostileIsolyticDamageReduction(f64),
    /// Officer-granted isolytic cascade damage bonus (decimal). Multiplied by (1 + isolytic_damage_bonus) in isolytic_damage().
    IsolyticCascadeDamageBonus(f64),
    /// Officer-granted shield mitigation; additive to base (clamped 0..1).
    ///
    /// In the current engine this accumulator is consumed on the **outbound** damage path
    /// (added to the *defender's* effective `shield_mitigation`). Effects whose canonical
    /// `target` is `EnemyShip` belong here (debuff/buff the opponent — the sign of the value
    /// encodes the direction). For attacker-self semantics (officer buffs their **own**
    /// mitigation on counter-fire) see [`AbilityEffect::AttackerShieldMitigationBonus`].
    ShieldMitigationBonus(f64),
    /// **Multiplicative** shield-mitigation bypass on the defender. Engine applies as
    /// `defender_mitigation × (1 - bypass)` (e.g. Harrison "Sabotage" at canonical
    /// `op: MultiplySub` with value 0.7 → defender mitigates 30% of normal). Multiple sources
    /// stack additively; the total is clamped to `[0, 1]` so bypass cannot exceed 100%.
    ShieldMitigationBypassFraction(f64),
    /// Officer-granted shield mitigation that buffs the **attacker's own** mitigation on
    /// counter-fire / inbound damage (canonical `target: SelfShip`).
    ///
    /// The engine adds the composed value to `attacker.shield_mitigation` in
    /// [`crate::combat::engine`]'s `effective_incoming_shield_mitigation` helper. Multiple
    /// sources sum additively; the result is clamped to `[0, 1]` at the apply site.
    AttackerShieldMitigationBonus(f64),
    /// Chance-gated combat-begin additive shield mitigation on the **attacker's own** counter-fire
    /// defense (e.g. Harcourt Fenton Mudd `2186472721`: `+0.18` for the first 2 rounds vs `<= L70`
    /// hostiles). Rolled once at `CombatBegin`; `duration_rounds == 0` means permanent, otherwise
    /// active for rounds `1..=duration_rounds`. Zero RNG draw when absent.
    ChanceAttackerShieldMitigationBonus {
        bonus: f64,
        chance: f64,
        duration_rounds: u32,
    },
    /// Officer-granted accuracy bonus; additive fraction (e.g. 0.05 = +5% accuracy). Applied to attacker accuracy for mitigation calculations.
    AccuracyBonus(f64),
    /// Additive fraction merged into the **player** ship’s mitigation when the hostile returns fire
    /// (counter-attack path). Used as an LCARS proxy for `armor` / “all defenses” rows that are not
    /// folded into [`Combatant::mitigation`] at scenario build. Values are **mitigation fractions**
    /// in `0..1`; the resolver normalizes sheet-style magnitudes (`> 1`) as percent points (`÷ 100`).
    MitigationAdditive(f64),
    /// Additive fraction on all three raw base defensive stats, not mitigation probability.
    /// Supported at combat begin (including launch passives) and round start.
    BaseMitigationStatsBonus(f64),
    /// Chance-gated combat-begin additive fraction on all three raw base defensive stats
    /// (e.g. Tiza `780595425` vs Eclipse). Rolled once at `CombatBegin`; zero RNG draw when absent.
    ChanceBaseMitigationStatsBonus {
        bonus: f64,
        chance: f64,
    },
    /// Cumulative round-start additive fraction on all three raw base defensive stats
    /// (e.g. Gossa below-decks vs Assimilated players).
    CumulativeBaseMitigationStatsBonus(f64),
    /// Native `ModAllDefenses` / `MultiplySub` on enemy ship: reduces enemy raw Armor, Shield
    /// Deflection and Dodge before mitigation (e.g. Badgey officer).
    HostileBaseDefenseStatsReduction(f64),
    /// Cumulative round-start `ModAllDefenses` / `MultiplySub` on enemy ship (e.g. Qa'Ug captain
    /// maneuver `4197012360` while `SelfHasHullBreach` holds): each eligible round adds `v` to the
    /// enemy's cumulative defense-reduction pool.
    CumulativeHostileBaseDefenseStatsReduction(f64),
    /// Chance-gated combat-begin `ModAllDefenses` / `MultiplySub` on enemy ship
    /// (e.g. Ahvix `3792739416` vs Eclipse). Rolled once at `CombatBegin`; zero RNG draw when absent.
    ChanceHostileBaseDefenseStatsReduction {
        reduction: f64,
        chance: f64,
    },
    /// Native `ModAllDefenses` / `MultiplyBaseSub` (`op 6`) on enemy ship: subtracts flat
    /// `amount` (`coefficient * effective_crew_stat`) from enemy raw Armor, Shield Deflection,
    /// and Dodge before mitigation (e.g. Toli cumulative RoundStart vs Armadas).
    HostileAllDefensesFlatSub {
        amount: f64,
        cumulative: bool,
    },
    /// Native `ModAllDefenses` / `MultiplyBaseSub` (`op 6`) on enemy ship triggered once per
    /// qualifying outbound weapon attack (`EnemyTakesHit`, e.g. Changeling Kira `2108234991`):
    /// cumulatively subtracts flat `amount` (`coefficient * effective_crew_stat`) from enemy raw
    /// Armor, Shield Deflection, and Dodge starting on the next sub-round attack.
    OnHitHostileAllDefensesFlatSub(f64),
    /// Native `ModAllPiercing` / `MultiplyAdd` on self ship: adds to the shared native `MultVal`
    /// percentage pool for raw Armor Piercing, Shield Piercing and Accuracy.
    BasePiercingStatsBonus(f64),
    /// Native `ArmorPiercing` / `MultiplyAdd` on self ship: adds only to raw Armor Piercing in the
    /// shared native `MultVal` pool (e.g. M'Ral launch; verified 2026-11-26 Fight E).
    BaseArmorPiercingBonus(f64),
    /// Native `ShieldPiercing` / `MultiplyAdd` (`mod=8, op=3`) on self ship: adds only to raw
    /// Shield Piercing in the shared native `MultVal` pool (e.g. Armada Shield Piercing, 5★
    /// Battleship Shield Piercing).
    BaseShieldPiercingBonus(f64),
    /// Native `Accuracy` / `MultiplyAdd` (`mod=6, op=3`) on self ship: adds only to raw Accuracy
    /// in the shared native `MultVal` pool (e.g. Armada Accuracy, 5★ Explorer Targeting Array).
    BaseAccuracyBonus(f64),
    /// Native `Accuracy` / `MultiplyAdd` at round start without a declared duration: each eligible
    /// round adds `v` to raw Accuracy in the shared native `MultVal` pool for the rest of the fight
    /// (Spock captain, Qa'Ug officer while `SelfHasHullBreach`).
    CumulativeBaseAccuracyBonus(f64),
    /// Native `ShipDodge` / `MultiplyAdd` on self ship: adds only to raw Dodge in the shared native
    /// `MultVal` pool (Woteln officer on launch, Kerla captain once own shields deplete).
    BaseDodgeBonus(f64),
    /// Native `ShipDodge` / `MultiplySub` on the enemy at round end: each eligible round end
    /// subtracts another `v` from the enemy raw Dodge pool, effective from the next round
    /// (Mara officer against breached non-armada targets).
    CumulativeHostileBaseDodgeReduction(f64),
    /// Cumulative `ArmorPiercing` / `MultiplyAdd` fraction granted once per qualifying outbound
    /// weapon volley (`EnemyTakesHit`, e.g. Azetbur).
    OnHitBaseArmorPiercingBonus(f64),
    /// Cumulative round-start additive fraction on raw Armor Piercing, Shield Piercing and
    /// Accuracy (e.g. Borg Queen below-decks vs Assimilated players).
    CumulativeBasePiercingStatsBonus(f64),
    /// Additive fraction on raw base Armor, sampled at round start.
    BaseArmorBonus(f64),
    /// Raw points added to armor, shield deflection and dodge, after base scaling.
    /// Requires raw-stat context; it is never converted into mitigation probability.
    BaseMitigationStatsAdd(f64),
    /// Native ModAllPiercing/MultiplySub on the enemy: subtract from the same
    /// raw AP/SP/accuracy percentage pool as native piercing increases. The
    /// source coefficient is not capped; resolved raw points clamp at zero.
    HostileBasePiercingStatsReduction(f64),
    /// Native single-axis `ArmorPiercing` / `MultiplySub` on the enemy (e.g. Paul Stamets):
    /// subtracts only from the opponent's raw Armor Piercing percentage pool.
    HostileBaseArmorPiercingReduction(f64),
    /// Raw armor-piercing points, applied before mitigation is calculated.
    BaseArmorPiercingAdd(f64),
    /// Deferred setup coefficient; scenario construction resolves it to raw points.
    BaseArmorPiercingPerCrewHealth(f64),
    /// Deferred setup coefficient; scenario construction resolves it to raw points.
    BaseMitigationStatsPerCrewHealth(f64),
    /// Unified deferred `op 5` (`MultiplyBaseAdd`) crew-stat-scaled effect. Scenario setup
    /// resolves `amount = coefficient * effective_crew_stat(axis)` into the concrete runtime
    /// effect ([`Self::PreAllDefenseAdd`], [`Self::PreAllPiercingAdd`],
    /// [`Self::OnHitPreAllPiercingAdd`], [`Self::ReactiveDamageTaken`], [`Self::ShieldRegen`], or
    /// [`Self::FlatWeaponDamagePreCrit`]) once crew stats are known; unresolved seats stay inert
    /// with diagnostics.
    CrewStatScaledDeferred {
        target: CrewStatScaledTarget,
        axis: CrewStatAxis,
        coefficient: f64,
        chance: f64,
        cumulative: bool,
        duration_rounds: u32,
        reactive_trigger: Option<DamageTakenTrigger>,
        on_hit: bool,
    },
    /// Companion dynamic delta for a crew-Defense-scaled ability when the crew also contains a
    /// reactive in-combat bridge-Defense generator (e.g. Bones OA `1520108895`). At each trigger
    /// site, adds `coefficient * reactive_bridge_defense_bonus` on top of the static setup base.
    ReactiveDefenseDelta {
        target: CrewStatScaledTarget,
        coefficient: f64,
        cumulative: bool,
        on_hit: bool,
    },
    /// PRE_ALL base defensive stat points added to raw ship Armor, Shield Deflection, and/or Dodge
    /// **before** `(1 + launch_def_pool + combat_start_def_pool)` (verified `op 5` `AllDefenses`,
    /// `ShipArmor`, `Shields` (Gowron SD), and `ShipDodge` — e.g. Tom Paris, SNW, Ba'el, Martok).
    PreAllDefenseAdd {
        armor: f64,
        shield_deflection: f64,
        dodge: f64,
        cumulative: bool,
    },
    /// PRE_ALL base piercing points added to raw ship Armor Piercing, Shield Piercing, and/or
    /// Accuracy **before** `(1 + profile_piercing_pool + combat_start_piercing_pool)` (verified
    /// `op 5` `AllPiercing`, `ArmorPiercing`, `ShieldPiercing`, `Accuracy` — e.g. Charvanek,
    /// Marcus, Kang, Jadzia Dax, Cap. Tilly).
    PreAllPiercingAdd {
        armor_piercing: f64,
        shield_piercing: f64,
        accuracy: f64,
        cumulative: bool,
    },
    /// Cumulative PRE_ALL piercing points granted once per qualifying outbound weapon volley
    /// (`EnemyTakesHit`, e.g. Six of Eleven vs Armadas).
    OnHitPreAllPiercingAdd {
        armor_piercing: f64,
        shield_piercing: f64,
        accuracy: f64,
    },
    /// POST_ALL pre-crit flat weapon damage added per weapon shot before crit multiplication,
    /// mitigation, and isolytic damage (verified `op 5` `AllDamage` — e.g. Mirek, Yuki, Wesley
    /// Crusher, Tomalak, Krell, Ro Mudd, Tyler, TOS Kirk).
    FlatWeaponDamagePreCrit {
        amount: f64,
        chance: f64,
        cumulative: bool,
    },
    /// Officer-granted dodge bonus; additive fraction (e.g. 0.10 = +10% dodge).
    /// Dodge is ship-type-weighted in the mitigation formula: interceptors benefit proportionally
    /// more from dodge than battleships. Applied to the player's effective mitigation on counter-fire.
    DodgeBonus(f64),
    /// Additive critical hit chance for this shot stack (absolute probability, e.g. 0.05 = +5%).
    /// Applied at crit roll after [`Combatant::crit_chance`], then clamped to [0, 1].
    CritChanceBonus(f64),
    /// Native `ModAllDamage` / `MultiplySub` on opponent ships: subtracts `reduction` from the
    /// opposing ship's weapon-damage percentage pool on weapons matching `ability.weapon_scope`.
    /// When `cumulative` is true (e.g. Garak round-start without `num_rounds`), stacks each
    /// eligible round.
    OpponentWeaponDamageReduction {
        reduction: f64,
        cumulative: bool,
    },
    /// Additive reduction to the opposing ship's critical-hit chance. Resolved
    /// on incoming fire only while the combat-begin conditions hold.
    HostileCritChanceReduction(f64),
    /// Timed or cumulative opponent critical-hit chance reduction resolved at `RoundStart`
    /// (e.g. TOS Uhura 1R, Nog 2R, Pon 3R, Changeling Kira cumulative) or `AttackPhase`
    /// (`EnemyTakesHit` post-weapon volley, e.g. Sela).
    TimedHostileCritChanceReduction {
        reduction: f64,
        duration_rounds: u32,
        cumulative: bool,
    },
    /// Officer effect whose target, units or timing are not yet represented.
    /// Keep the original coefficient/chance for diagnostics;
    /// it has no combat effect and consumes no RNG roll.
    UnsupportedOfficerEffect {
        coefficient: f64,
        chance: f64,
    },
    /// Multiplicative factor on [`Combatant::crit_multiplier`] for this shot stack when a crit lands.
    /// Values chain as a product (e.g. 1.1 then 1.2 → ×1.32). Ignored when non-finite or ≤ 0.
    CritDamageMultiplier(f64),
    /// Native ADD to the weapon critical factor before timed multiplicative effects.
    /// The same source units are used by setup `crit_damage_flat` bonuses.
    BaseCritDamageBonus(f64),
    /// A successful weapon volley grants an additive bonus after firing. Each grant
    /// expires independently after duration_rounds, counting the granting round.
    /// It never benefits the weapon that caused the grant.
    OnHitTimedBonus {
        crit_chance: f64,
        cascade_damage: f64,
        duration_rounds: u32,
    },
    /// One additive crit modifier per damaging incoming weapon volley, after the sub-round.
    DamageTakenCritStack {
        amount: f64,
        duration_rounds: u32,
        reduce_opponent: bool,
    },
    /// Triggered once per qualifying incoming weapon volley at `after_damage_taken`
    /// (multi-shot weapons trigger once per attack). `duration_rounds == 0` means permanent
    /// cumulative for the remainder of the fight; `duration_rounds >= 1` expires after
    /// `round_index + duration_rounds - 1` (inclusive).
    ReactiveDamageTaken {
        trigger: DamageTakenTrigger,
        kind: ReactiveDamageTakenKind,
        chance: f64,
        duration_rounds: u32,
    },
    /// On-hit crit-damage stack (Seska "each time you score a hit (Once per weapon)"): each
    /// attacker weapon's hit (re)arms one stack of `+bonus` (additive on `BaseCritDamageBonus`)
    /// lasting `duration_rounds`; at most one active stack per weapon, refreshed when that weapon
    /// hits again. Duration is intrinsic — the compile path must NOT clip it with a `RoundRange`
    /// gate. Active stacks add together as `bonus * active_stacks`.
    OnHitCritDamageStack {
        bonus: f64,
        duration_rounds: u32,
    },
    /// Hull HP restored when this ship gets a kill (on_kill). Reduces total_attacker_hull_damage.
    OnKillHullRegen(f64),
    /// Attack multiplier that decays each round. initial - round * decay_per_round, floored.
    /// Full multiplicative factor that shrinks each round. Round-index convention: the engine
    /// evaluates `initial − round_index × decay_per_round` with `round_index` starting at 1, so
    /// round 1 already includes one decay step (mirrors [`Self::AccumulatingAttackMultiplier`],
    /// where the catalog documents "round n → n × value" — round 1's round-start tick counts).
    /// `initial` and `floor` are full factors (`value − 1` enters the additive modifier sum);
    /// `decay_per_round` is a bonus-scale step. NOTE: the LCARS `decay:` compile path feeds the
    /// raw YAML value in as `initial` without operator folding — no shipped officer uses it yet;
    /// fold the operator before first use if `add`-style decay rows appear.
    DecayingAttackMultiplier {
        initial: f64,
        decay_per_round: f64,
        floor: f64,
    },
    /// Attack multiplier that accumulates each round: `initial + round_index × growth_per_round`
    /// (capped at `ceiling`), `round_index` starting at 1 — round 1 includes one growth step
    /// ("round n → n × value", the round-start tick of round 1 counts). `initial`/`ceiling` are
    /// full factors; `growth_per_round` is a bonus-scale step.
    AccumulatingAttackMultiplier {
        initial: f64,
        growth_per_round: f64,
        ceiling: f64,
    },
    /// Galaxy-class hull growth (e.g. U.S.S. Enterprise-D) adds one stack on each eligible
    /// round and retains earned stacks for the fight. The cumulative fraction `g` (same units as
    /// profile `weapon_damage` bonus `p`) applied as `×(1 + g/(1+p))` on outgoing weapon damage so it
    /// stacks **additively** with research weapon_damage (`∝ 1+p+g`) instead of as another factor in
    /// `pre_attack_multiplier` (`∝ (1+p)(1+g)` when alone).
    GalaxyAdditiveWeaponDamageGrowth {
        growth_per_round: f64,
        ceiling: f64,
    },
    /// Increase shots per weapon for a duration. Formula: n_w(r) = RoundHalfEven(n_w0 * (1 + B_shots)); this effect adds to B_shots when it triggers.
    /// chance: 1.0 = deterministic (e.g. "at start of each round, +X% shots for Y rounds").
    ShotsBonus {
        chance: f64,
        bonus_pct: f64,
        duration_rounds: u32,
    },
    /// Deterministic additive flat shots per weapon (`op 1 Add` on `ShotsPerAttack`, e.g. S.S.
    /// Revenant Mark II refit `+10` flat shots vs Q-Continuum Armadas). Added after percentage
    /// `ShotsBonus` scaling: `RoundHalfEven(n_w0 * (1 + B_shots) + flat)`.
    FlatShotsBonus(f64),
    /// Flat shots per weapon granted by a roll when the trigger fires, for `duration_rounds` rounds
    /// counting the grant round (Seven Of Eleven captain, Emperor Georgiou officer). Grants stack.
    /// Guaranteed grants consume no RNG draw.
    TimedFlatShotsBonus {
        chance: f64,
        shots: f64,
        duration_rounds: u32,
    },
    /// Crit damage debuff on the **attacker's** outbound crit multiplier.
    ///
    /// When [`Self::additive_percentage_points`] is true (Xindi Doomed Species / Be Like Water),
    /// `reduction` is subtracted in **percentage-point** units from the composed crit multiplier
    /// bonus (`weapon_crit × officer_crit + additive bonuses − reduction`, floored at ×1.0), then
    /// [`Combatant::crit_damage_floor`] is applied. Upstream value `25` → −2500% UI → `25.0` points.
    /// When false (e.g. U.S.S. Crozier vs hostile counter-fire), `reduction` is a multiplicative
    /// fraction on the counter path.
    ///
    /// [`Self::stacks`]: when true, round-start seats stack up to `duration_rounds` overlapping
    /// copies; when false, only one copy applies at a time (Be Like Water).
    HostileCritDamageReduction {
        reduction: f64,
        duration_rounds: u32,
        additive_percentage_points: bool,
        stacks: bool,
    },
    /// Xindi-style round-end lethal weapons (particle beam / super weapon / No Mercy). When active
    /// on the hostile defender crew, deals unmitigated hull damage equal to the attacker's remaining
    /// hull at round end. `round_interval`: fire every N combat rounds (1 = each round, 8 = every
    /// 8th). `shots` is descriptive upstream metadata; lethal outcome is modeled as instant hull
    /// loss regardless of shot count (uncertainty: per-shot damage formula unknown).
    HostileLethalEndOfRound {
        round_interval: u32,
        shots: u32,
        /// When true (No Mercy), lethal does not fire while the hostile is assimilated (100% prevent).
        prevent_when_defender_assimilated: bool,
        /// When true (Q-Continuum Borg Defense Protocol α Cutting Beam), lethal and weapon slot 2
        /// are suppressed when the attacker has [`AbilityEffect::BorgCuttingBeamSuppression`]
        /// (S.S. Revenant `Collective's Bane`).
        prevent_when_cutting_beam_suppressed: bool,
    },
    /// Xindi group armada Kemocite Weaponry: at round end, +`growth_per_stack` weapon damage
    /// (additive on counter-fire `pre_attack_multiplier`) when the hostile is not burning.
    /// Stacks without ceiling. Applied out of band — see [`hostile_kemocite_try_add_stack`] and
    /// [`hostile_kemocite_attack_multiplier_bonus`].
    HostileKemociteWeaponry {
        growth_per_stack: f64,
    },
    /// Xindi Denticle Blade (`141924765`): at combat begin, roll `proc_chance` once per fight.
    /// When successful, counter-fire for weapon slot `weapon_index_one_based` (1-based sub-round
    /// index; default 5) runs each round; when failed, that slot is skipped entirely.
    HostileDenticleBladeHeavyArtillery {
        proc_chance: f64,
        weapon_index_one_based: u32,
    },
    /// Player ship hull ability (Quv'Sompek, B'Rel): reduces hostile counter-fire pierce effectiveness
    /// for the first `duration_rounds` combat rounds. `reduction` is a fraction (0.15 = 15% off pierce,
    /// armor pierce, and accuracy — approximated as a uniform pierce multiplier on the counter path).
    HostileCounterStatDebuff {
        reduction: f64,
        duration_rounds: u32,
    },
    /// Hostile hull ability (Ravager's Lance, Pen of Kahless): multiplies each
    /// raw counter-weapon Shield Piercing, Armor Piercing and Accuracy by
    /// `(1 + bonus)` before mitigation. Missing raw contexts retain the legacy
    /// damage-through approximation. Round gating comes from the seat's
    /// [`AbilityCondition::RoundRange`] via the standard per-round defender effect filtering.
    HostileCounterPierceMultiplier {
        bonus: f64,
    },
    /// Player ship hull ability (Sanctus): at round start, drain `fraction` of defender max shield HP
    /// for rounds `1..=duration_rounds` (when fighting hostiles).
    DefenderShieldDrainPerRound {
        fraction: f64,
        duration_rounds: u32,
    },
    /// Flat shield HP drained from opponent at RoundStart (verified `op 6` `ShieldHPRepair`
    /// `MultiplyBaseSub` — e.g. Ent-E Troi, Vemet).
    DefenderShieldDrainFlat(f64),
    /// Flat shield HP drained from opponent once per qualifying outbound weapon volley
    /// (`EnemyTakesHit`, e.g. Six Of Eleven captain).
    OnHitDefenderShieldDrainFlat(f64),
    /// Round-start enemy `HullHPRepair` `MultiplySub` (e.g. Tal `3206018140` while defender
    /// Burning, Severus `1133890335` while self Burning): cumulatively reduces opponent's
    /// effective max hull HP and current hull HP by `fraction * base_max_hull` each round;
    /// subsequent round-end Burning ticks scale off the reduced effective max hull HP.
    DefenderHullMaxDrainPerRound(f64),
    /// Aggregation / psionic-style hostile ability: at round start, melt `fraction` of the **player
    /// ship's max hull** (0.50 = 50% of max HHP). Seat conditions control which rounds it applies.
    HostileHyperthermicDecay {
        fraction: f64,
    },
    /// Aggregation defense tier: multiply hostile armor / shield deflection / dodge before inbound
    /// mitigation (`additive_factor` 32.0 = +3200% to all mitigation stats). Applied at scenario
    /// build on [`crate::combat::types::HostileMitigationParams::defender_stats`].
    HostileDefenderMitigationMultiplier {
        additive_factor: f64,
    },
    /// Flat bonus to hostile [`crate::combat::types::Combatant::crit_damage_floor`] on counter-fire
    /// (Aggregation offense bundles). Applied at scenario build.
    HostileCritDamageFloorBonus(f64),
    /// Programmable Matter: multiply the player's outbound post-apex damage pool by
    /// `1 - fraction` ("reduces the final damage done by player weapons by X%"). Static
    /// defender-crew seat, resolved once per fight via
    /// [`hostile_final_damage_reduction_from_defender_crew`]; counter-fire is unaffected.
    HostileFinalDamageReduction {
        fraction: f64,
    },
    /// Player ship hull ability (U.S.S. Intrepid): additive armor / deflection / dodge proxy — same
    /// fraction applied to counter-fire mitigation and dodge bonus sums at combat begin.
    HostileEngagementDefensiveBonus(f64),
    /// Reduces the **opponent's** shield-mitigation fraction cumulatively each round (Slipstream-style).
    /// Engine applies `min(per_round * round_index, cap)` as a negative add to the other side's
    /// shield pool. Attacker-owned effects target the defender; defender-owned effects target
    /// the attacker, composed with own shield bonuses before the final domain clamp.
    CumulativeOpponentShieldMitigationDebuff {
        per_round: f64,
        cap: f64,
    },
    /// Player ship hull ability (Hegh'ta "Open the Wound"): while the opponent has **Hull Breach**,
    /// every weapon hit adds `per_hit` (absolute probability) to this ship's critical-hit **chance**,
    /// cumulative for the rest of the fight. Engine applies it as `per_hit × (breached hits so far)`
    /// at each shot's crit roll (uncapped; the crit-chance roll itself clamps to `[0, 1]`).
    /// Resolved out of band via [`sum_breach_cumulative_crit_chance_per_hit`]; a no-op in the
    /// per-timing accumulator so it is not double-counted.
    BreachCumulativeCritChancePerHit(f64),
    /// Player ship hull ability (Rotarran "Bird of Prey"): while the opponent has **Hull Breach**,
    /// every **critical** hit adds `per_crit` to this ship's critical-hit **damage**, cumulative for
    /// the rest of the fight. Engine applies it as **additive percentage points** on the crit
    /// multiplier — `crit_mult = weapon_crit × officer_crit + per_crit × (breached crits so far)`
    /// (uncapped), matching how STFC crit-damage stat bonuses add rather than compound. Resolved
    /// out of band via [`sum_breach_cumulative_crit_damage_per_crit`]; a no-op in the per-timing
    /// accumulator.
    BreachCumulativeCritDamagePerCrit(f64),
    /// Hostile **Isolytic Vulnerability** (loca 65101 family): defender takes **only** the isolytic
    /// component of player outbound weapon damage (standard weapon damage does not deplete shields/hull).
    /// Detected at combat setup; resolved out of band in the weapon loop (not in [`EffectAccumulator`]).
    HostileIsolyticVulnerability,
    /// Faction-gated lethal strike (Tal Shiar / Mo'Kai / S31 Elite, Q Almost Omnipotent / Strike Down):
    /// if the attacking hull's design faction is not allowed and the ship is not an exempt id
    /// (U.S.S. Vengeance), the player is lethally struck at combat start (instant loss). Gate is on
    /// hull design (`ShipRecord::faction` → [`OpponentFactionTag`]), not player reputation.
    /// Resolved out of band in [`crate::combat::engine`] pre-combat setup.
    HostileLethalUnlessAttackerFaction {
        allow_federation: bool,
        allow_klingon: bool,
        allow_romulan: bool,
        /// U.S.S. Vengeance ship-id exception (Q hostiles).
        allow_uss_vengeance: bool,
    },
    /// Dilithium Destabilization: once per trial at combat begin, with probability `chance`,
    /// instantly destroy the player ship (same instant-loss shape as faction-gate / quantum beam).
    /// Chance is a 0..=1 fraction from upstream `values[0].chance`. Rolled out of band in the
    /// engine — only draws RNG when a seat exists (Denticle Blade discipline).
    HostileLethalCombatBegin {
        chance: f64,
    },
    /// Intraluminary: at combat begin, grant the hostile (defender) Morale for `duration_rounds`
    /// (typically [`crate::combat::types::MAX_COMBAT_ROUNDS`] for "rest of combat"). Sets
    /// `defender_morale_rounds_remaining` out of band — a no-op in the per-timing accumulator.
    /// Modeled combat benefit: +10% counter-fire pierce for any hull class
    /// ([`defender_morale_adjusted_pierce`]).
    HostileSelfMorale {
        duration_rounds: u32,
    },
    /// Q Junior's Twist (Q Trials Borg, loca 73055): the engagement ends after `rounds` combat
    /// rounds. If the hostile is still alive at the cap the fight is a **loss** for the attacker
    /// (timeout semantics, DESIGN.md §4.4 — no hull-comparison tiebreak). Resolved out of band at
    /// combat setup by capping `rounds_to_simulate` — a no-op in the per-timing accumulator.
    HostileEngagementRoundLimit {
        rounds: u32,
    },
    /// Strike Down secondary: force the player's effective shield mitigation to 0% for the fight
    /// (incoming counter-fire). Resolved out of band at combat setup.
    HostileAttackerShieldMitigationZero,
    /// Breen Warship **Energy-Dampening Field**: 100% of the player's outbound damage routes
    /// into the hostile's shield pool (overflow past remaining SHP spills to hull) and the
    /// hostile regenerates `regen_max_fraction` of max shield HP at the start of each round.
    /// Per the text ("cannot be altered by officers, Forbidden Tech…"), the officer/FT
    /// shield-bypass accumulator channel does not punch through; only tag-gated ship-hull
    /// bypass abilities — the designed counter, e.g. U.S.S. Vengeance Advanced Sabotage —
    /// do (see [`shield_routing_counter_bypass_fraction`]). Resolved out of band at combat setup.
    HostileShieldDamageRouting {
        regen_max_fraction: f64,
    },
    /// Temporal Dreadnought phase alignment: restore the selected defender pools to full at the
    /// start of every combat round unless the attacking ship is an allowed counter. Charged
    /// Dreadnoughts restore shields + hull; Static Dreadnoughts restore shields only. The current
    /// catalog counter is the U.S.S. Relativity (its Anti-Charged / Anti-Static Shift abilities
    /// are always-active hull abilities). Resolved out of band at combat setup / round start.
    HostileFullRegenUnlessAttackerShip {
        restore_shields: bool,
        restore_hull: bool,
        allow_uss_relativity: bool,
    },
    /// Marker: Borg Sphere **Quantum Nullification Pulse** vs Conqueror Borg — disables the
    /// defender’s **Quantum Resonance Beam** (Suppressor) and **Hyperthermic Resonance Beam**
    /// (Obliterator) for instant-loss resolution; see [`crate::combat::conqueror_borg_beams`].
    ConquerorBorgBeamSuppression,
    /// Marker: U.S.S. Reliant **M/ARA Insulation** vs Augment Exile [WOK] hostiles — grants
    /// immunity to Hijacked D7 Class and DY-200-class **Dilithium Destabilization**
    /// ([`AbilityEffect::HostileLethalCombatBegin`]).
    DilithiumDestabilizationImmunity,
    /// Marker: S.S. Revenant **Collective's Bane** (`2302150828`) vs Q-Continuum [QC] Borg Type 03
    /// and Borg Polygon armadas — disables **Defense Protocol α**'s Cutting Beam (both the
    /// round-end lethal hook and the 2nd weapon component slot).
    BorgCuttingBeamSuppression,
    /// Delays conventional defender weapons for `delay_rounds` (e.g. Uhura on shield break).
    DefenderFireDelay {
        chance: f64,
        delay_rounds: u32,
        requires_critical: bool,
    },
    /// On round start: chance to apply one weighted random state to the defender.
    /// `state_outcomes`: `(STFC state id, relative weight)` e.g. `8→Morale`, `4→HullBreach`, `2→Burning`.
    RandomDefenderState {
        chance: f64,
        duration_rounds: u32,
        state_outcome_count: u8,
        state_outcomes: [(u32, u32); RANDOM_DEFENDER_STATE_OUTCOMES_CAP],
    },
    /// Multiplier on opponent captain-maneuver seat effects (1.0 = no change; 0.8 = 20% reduction).
    OpponentCaptainManeuverMultiplier(f64),
    /// Multiplier on this crew's captain-maneuver seat effects (1.0 = no change; 1.04 = +4% effectiveness).
    CaptainManeuverMultiplier(f64),
    /// Captain-only meta effect (Pike / McCoy / Picard `OffAbilityEffect`). Consumed at combat
    /// setup via [`sum_bridge_ability_effectiveness_add`] + [`scale_crew_bridge_ability_effects`];
    /// not applied per round. Value is the additive bonus (e.g. `0.4` for +40%).
    BridgeAbilityEffectivenessBonus(f64),
    /// Hostile per-hit stacking buff (Critical Breach / Rising Fire): each defender weapon hit
    /// that lands while the player-state gate holds pushes one stack of `per_hit` lasting
    /// `duration_rounds`. Stacks sum additively; a stack earned on hit N boosts hit N+1 of the
    /// same round ("prior events only"). Resolved out of band in counter-fire — a no-op in the
    /// per-timing accumulator. Duration is intrinsic (no `RoundRange` gate).
    DefenderOnHitStack {
        stat: DefenderOnHitStat,
        per_hit: f64,
        duration_rounds: u32,
        requires: DefenderOnHitGate,
    },
    /// Flat Critical Mitigation rating (e.g. Toryn below-decks "Andorian Resolve").
    /// Active ratings sum additively before the diminishing-returns curve
    /// `reduction = R / (R + 50_000)` (every 500 Critical Mitigation increases critical damage
    /// you can take by 1%). Bypassed by [`crate::combat::WeaponType::Polaron`].
    CritMitigationRating(f64),
    /// Flat Infusion Capacitors (Planetfall officers, `[PRO] Infusion Modulator`).
    /// Effective capacitors = `flat * (1 + spike)`. Every 1,000 capacitors adds 1% of
    /// pre-mitigation standard weapon damage as Infusion Damage ∄, bypassing Standard Mitigation
    /// and Shields (direct to hull after Apex Barrier).
    InfusionCapacitors(f64),
    /// Additive percentage increase to total Infusion Capacitors from other sources
    /// (e.g. Planetfall Scotty bridge "Infusion Capacitor Amplification": 1.0 = +100% spike).
    InfusionCapacitorSpike(f64),
    /// Flat protection against Infusion. Each 500 points adds 1% effective hull against it.
    InfusionMitigation(f64),
    /// Flat Polaron Mitigation ∃ (e.g. Planetfall Ortegas bridge "Exploit Target").
    /// Effective Polaron Mitigation = `flat * (1 + multiplier)`. Every 500 Polaron Mitigation
    /// increases the damage you can take from Polaron Weapons ∃ by 1% (`1 / (1 + PM / 50_000)`).
    PolaronMitigation(f64),
    /// Additive percentage boost to existing Polaron Mitigation ∃ from other sources
    /// (e.g. Planetfall Kirk captain "Defensive Focus": 0.2 = +20%).
    PolaronMitigationMultiplier(f64),
    /// Hostile **Inertial Diverters** (`Experimental Defense Array` / `Polaron Arsenal`):
    /// negates all Standard Damage dealt to this hostile while still allowing both Infusion Damage ∄
    /// and Isolytic Damage to damage it. Resolved out of band at combat setup.
    HostileNegatesStandardDamage,
    /// Hostile **Shield Sweep** (`Experimental Defense Array` / `Polaron Arsenal`):
    /// restores 100% of base shield HP whenever the defender's shield is depleted.
    /// Resolved out of band in the outbound damage loop.
    HostileShieldRestoreOnDeplete,
    /// Hostile **Polaron Weaponry** conditional damage modifiers on Polaron (`weapon_type == 6`)
    /// counter-fire:
    /// - `same_faction_bonus` (*Known Weakness*, +0.25): applies when attacked by a ship of the
    ///   hostile's own faction (Fed vs Fed, Klg vs Klg, Rom vs Rom).
    /// - `non_counter_bonus` (*On Lookout*, +0.50): applies when not attacked by its combat
    ///   triangle counter (`Battleship -> Explorer`, `Explorer -> Interceptor`, `Interceptor -> Battleship`).
    HostilePolaronDamageBonus {
        same_faction_bonus: f64,
        non_counter_bonus: f64,
    },
    /// Hostile **Thorn in My Side** (`Experimental Defense Array`): instantly destroys any player
    /// ship with a forbidden officer on board (Yuki, or Yuki/Tal). Resolved out of band at setup.
    HostileLethalIfAttackerOfficer {
        forbid_yuki: bool,
        forbid_tal: bool,
    },
    /// Hostile **Bane of the Enemy** (Polaron Solo Squadron `Polaron Weaponry ∃`): instantly
    /// destroys a player ship with any of [`BANE_OF_THE_ENEMY_OFFICER_LCARS_IDS`] on board *when a
    /// hostile weapon hits it*. Unlike [`Self::HostileLethalIfAttackerOfficer`] this is not a
    /// combat-begin loss: a round without a landed hostile shot (warm-up, delay, deflection) is
    /// survived. Resolved out of band in counter-fire.
    HostileLethalOnWeaponHitIfAttackerOfficer,
}

/// Which counter-fire channel a [`AbilityEffect::DefenderOnHitStack`] feeds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefenderOnHitStat {
    /// Absolute probability points added to hostile crit chance (0.1 = +10%).
    CritChance,
    /// Additive bonus fraction on counter-fire `pre_attack_multiplier` (0.15 → ×(1 + Σ0.15)).
    WeaponDamage,
    /// Additive points removed from the player's shield-mitigation fraction on subsequent
    /// hostile hits (0.10 = −10 percentage points). The final mitigation is clamped to `[0, 1]`.
    ShieldMitigationReduction,
}

/// Player-state gate for [`AbilityEffect::DefenderOnHitStack`] (attacker = player in PvE).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefenderOnHitGate {
    /// Always push a stack when the hostile weapon hit lands (Shield Disruptors).
    Always,
    /// Requires [`CombatContext::attacker_burning_active`].
    AttackerBurning,
    /// Requires [`CombatContext::attacker_hull_breach_active`].
    AttackerHullBreach,
}

/// Active prefix of a packed [`AbilityEffect::RandomDefenderState`] outcome table.
pub fn random_defender_state_outcomes(
    count: u8,
    outcomes: &[(u32, u32); RANDOM_DEFENDER_STATE_OUTCOMES_CAP],
) -> &[(u32, u32)] {
    let n = (count as usize).min(RANDOM_DEFENDER_STATE_OUTCOMES_CAP);
    &outcomes[..n]
}

/// Pack compiled `(id, weight)` pairs into a fixed `Copy`-friendly table.
pub fn pack_random_defender_state_outcomes(
    pairs: &[(u32, u32)],
) -> (u8, [(u32, u32); RANDOM_DEFENDER_STATE_OUTCOMES_CAP]) {
    let mut outcomes = [(0_u32, 0_u32); RANDOM_DEFENDER_STATE_OUTCOMES_CAP];
    let n = pairs.len().min(RANDOM_DEFENDER_STATE_OUTCOMES_CAP);
    for (i, p) in pairs.iter().take(n).enumerate() {
        outcomes[i] = *p;
    }
    (n as u8, outcomes)
}

/// Weighted pick from `(state_id, weight)` pairs; `draw` should be in `0..total_weight`.
pub fn pick_weighted_state_id(state_weights: &[(u32, u32)], draw: u64) -> u32 {
    let total: u64 = state_weights.iter().map(|(_, w)| *w as u64).sum();
    if total == 0 {
        return state_weights.first().map(|(id, _)| *id).unwrap_or(8);
    }
    let mut pick = draw % total;
    for (id, w) in state_weights {
        if pick < *w as u64 {
            return *id;
        }
        pick -= *w as u64;
    }
    state_weights.last().map(|(id, _)| *id).unwrap_or(8)
}

/// Apply one STFC random-state id to defender timers; returns trace label.
pub fn apply_defender_random_state_id(
    state_id: u32,
    duration_rounds: u32,
    defender_burning_rounds: &mut u32,
    defender_hull_breach_rounds: &mut u32,
    defender_assimilated_rounds_remaining: &mut u32,
    defender_morale_rounds_remaining: &mut u32,
) -> &'static str {
    let dur = duration_rounds.max(1);
    match state_id {
        8 => {
            *defender_morale_rounds_remaining = (*defender_morale_rounds_remaining).max(dur);
            "morale"
        }
        4 => {
            *defender_hull_breach_rounds = (*defender_hull_breach_rounds).max(dur);
            "hull_breach"
        }
        2 => {
            *defender_burning_rounds = (*defender_burning_rounds).max(dur);
            "burning"
        }
        64 => {
            *defender_assimilated_rounds_remaining =
                (*defender_assimilated_rounds_remaining).max(dur);
            "assimilated"
        }
        _ => "unknown",
    }
}

/// Apply defender Morale to a legacy aggregate counter-fire pierce scalar.
/// When raw hostile stats are available, the inbound mitigation path separately
/// applies Morale to those stats before evaluating the mitigation curve.
pub fn defender_morale_adjusted_pierce(base_pierce: f64, morale_active: bool) -> f64 {
    if !morale_active {
        return base_pierce;
    }
    use crate::combat::types::MORALE_PIERCING_BONUS;
    base_pierce * (1.0 + MORALE_PIERCING_BONUS)
}

/// Combat context for condition evaluation at runtime.
#[derive(Debug, Clone)]
pub struct CombatContext {
    pub round_index: u32,
    pub defender_hull_pct: f64,
    pub defender_shield_pct: f64,
    pub attacker_hull_pct: f64,
    /// Attacker's remaining hull relative to its actual hull at fight start.
    /// Available when sampling attacker round-start effects.
    pub attacker_hull_pct_of_fight_start: Option<f64>,
    pub attacker_shield_pct: f64,
    /// True after the round-start Morale proc succeeds for this combat round (attacker).
    pub attacker_morale_active: bool,
    /// True when the defender has an active Morale duration (e.g. random state id 8 from AddRandomState).
    pub defender_morale_active: bool,
    /// True when the defender (hostile) still has a Burning duration from the attacker's procs.
    pub defender_burning_active: bool,
    /// True when the defender still has a Hull Breach duration from the attacker's procs.
    pub defender_hull_breach_active: bool,
    /// True when the attacker (player ship) has a Burning duration (e.g. from hostile procs / receive damage).
    pub attacker_burning_active: bool,
    /// True when the attacker still has a Hull Breach duration (e.g. from hostile counter fire).
    pub attacker_hull_breach_active: bool,
    /// True when the defender (opponent) has an active Assimilate self-debuff duration (e.g. PvP vs Borg).
    pub defender_assimilated_active: bool,
    /// Faction of the defending ship (hostile) in PvE; used for "against Klingon" style abilities.
    pub defender_faction: OpponentFactionTag,
    /// Owner faction of the attacking player hull (`ShipRecord::faction` → [`OpponentFactionTag`]).
    pub attacker_owner_faction: OpponentFactionTag,
    /// Upstream STFC `faction.id` on the defending hostile (canonical `EnemyHullFaction`); `0` when missing or unset (e.g. PvP without metadata).
    pub defender_hull_faction_id: i64,
    /// Native `HullSpec.grade` on the defending hostile; `0` when unknown or unset.
    pub defender_hull_grade: u32,
    /// Hull class of the defending [`crate::combat::Combatant`] (hostile in PvE).
    pub defender_ship_type: ShipType,
    /// Hull class of the attacking [`crate::combat::Combatant`] (player ship in PvE).
    pub attacker_ship_type: ShipType,
    /// Attacking ship id slug (same as [`crate::combat::Combatant::id`], e.g. `uss_voyager`).
    /// `Arc<str>` avoids a heap allocation on every clone during the hot loop.
    pub attacker_ship_id: std::sync::Arc<str>,
    /// True when the defending side is an **NPC hostile** (canonical `EnemyHostile` / ship-vs-hostile optimizer).
    pub defender_is_npc_hostile: bool,
    /// True when the defending side is a **player ship** (PvP-shaped scenarios; canonical `EnemyPlayer`).
    pub defender_is_player_ship: bool,
    /// True when officer Tal ([`TAL_OFFICER_LCARS_ID`]) occupies a Captain or Bridge seat on the attacker crew.
    pub attacker_tal_assigned_captain_or_bridge: bool,
    /// Bitmask of tags on the defending NPC hostile (from [`crate::combat::SimulationConfig::defender_hostile_tag_mask`]).
    pub defender_hostile_tag_mask: u32,
    /// Engagement category tags from [`crate::combat::SimulationConfig::engagement_enemy_types`] (armada solo/group, etc.).
    /// `Arc<EnemyTypes>` avoids a heap allocation on every clone during the hot loop.
    pub engagement_enemy_types: std::sync::Arc<EnemyTypes>,
    /// Optional upstream STFC combat battle-type id for canonical `CombatBattleType` gating.
    /// `None` means unknown/unset for this scenario.
    pub combat_battle_type_id: Option<u32>,
    /// Optional defender level from hostile catalog for canonical `TargetMaxLevel`.
    pub defender_level: Option<u32>,
    /// Tactical overworld context (open space, station, capture node, mining node, takeover).
    pub combat_game_context: CombatGameContext,
    /// True when this perspective's ship is in the defending role (`SelfDefending` true,
    /// `SelfAttacking` false).
    pub attacker_is_defending: bool,
    /// True when this perspective's ship is docked at / defending its station (`SelfAtStation`).
    pub attacker_at_station: bool,
}

/// Condition that gates effect activation. Evaluated at runtime in the combat loop.
#[derive(Debug, Clone, PartialEq)]
pub enum AbilityCondition {
    StatBelow {
        stat: String,
        threshold_pct: f64,
    },
    StatAbove {
        stat: String,
        threshold_pct: f64,
    },
    RoundRange {
        min: u32,
        max: u32,
    },
    /// True when the attacker succeeded on the primary round-start [AbilityEffect::Morale] roll this round.
    MoraleActive,
    /// True when [CombatContext::defender_burning_active] (opponent has burning state).
    DefenderBurning,
    /// True when [CombatContext::defender_hull_breach_active].
    DefenderHullBreach,
    /// True when [CombatContext::attacker_burning_active] (player ship burning).
    AttackerBurning,
    /// True when [CombatContext::attacker_hull_breach_active] (player ship hull breached).
    AttackerHullBreach,
    /// True when [CombatContext::defender_assimilated_active] (opponent has Assimilate debuff; PvP).
    DefenderAssimilated,
    /// True when the defending hostile’s faction matches (see [`CombatContext::defender_faction`]).
    DefenderFactionIs(OpponentFactionTag),
    /// True when the attacking player hull’s owner faction matches (`ShipRecord::faction`, research `attacker_faction`).
    AttackerOwnerFactionIs(OpponentFactionTag),
    /// True when the defending hostile’s upstream `faction.id` matches (canonical `EnemyHullFaction` + `faction_id` in attributes).
    DefenderHullFactionIdIs(i64),
    /// True when the defending hostile’s native `HullSpec.grade` matches (`0` = unknown, always `false`).
    DefenderHullGradeIs(u32),
    /// True when the defending ship’s hull class matches (player hull abilities vs a hostile of that class).
    DefenderShipTypeIs(ShipType),
    /// True when the attacking ship’s hull class matches (e.g. hostile hull abilities vs the player’s class).
    AttackerShipTypeIs(ShipType),
    /// True when the attacking ship’s id slug matches (e.g. Borg Alcove bonuses on U.S.S. Voyager only).
    AttackerShipIdIs(String),
    /// True when [`CombatContext::defender_is_npc_hostile`] (opponent is an NPC hostile, not another player).
    DefenderIsNpcHostile,
    /// True when [`CombatContext::defender_is_player_ship`] (opponent is a player ship).
    DefenderIsPlayerShip,
    /// Canonical `SelfOfficerTalNotOnBridge`: true when Tal is not assigned Captain or Bridge on the attacker.
    AttackerOfficerTalNotOnBridge,
    /// Every bit in `required_mask` is set on [`CombatContext::defender_hostile_tag_mask`] (built from AND of catalog tag slugs).
    DefenderHostileTagsAllPresent {
        required_mask: u32,
    },
    /// True when [`CombatContext::engagement_enemy_types`] lists this tag (e.g. group armadas only).
    EngagementIncludes(EnemyType),
    /// True when the engagement battle-type id is in this allow-list.
    /// If battle type is unavailable in context, this condition fails closed.
    CombatBattleTypeAny(Vec<u32>),
    /// True when defender level is <= max_level.
    /// If defender level is unavailable in context, this condition fails closed.
    DefenderLevelAtMost(u32),
    /// Canonical `SelfDefending`: true when this combatant is in the defending role.
    AttackerIsDefending,
    /// Canonical `SelfAttacking`: true when this combatant is in the attacking role (`!attacker_is_defending`).
    AttackerIsAttacking,
    /// Canonical `SelfAtStation`: true when this combatant is docked at / defending its station.
    AttackerAtStation,
    /// Canonical `CombatGameContext` (`game_context=...`): true when scenario game context matches.
    CombatGameContextIs(CombatGameContext),
    /// Constant used when a canonical token has no dynamic [`CombatContext`] signal yet, but the
    /// Kobayashi **ship-vs-hostile** scenario fixes its truth value (see `docs/CANONICAL_CONDITIONS.md`).
    LiteralBool(bool),
    /// Logical negation of a single sub-condition (LCARS `not`).
    Not(Box<AbilityCondition>),
    And(Vec<AbilityCondition>),
    Or(Vec<AbilityCondition>),
}

impl AbilityCondition {
    /// Delegates to [`crate::combat::condition::evaluate_ability_condition`].
    #[inline]
    pub fn evaluate(&self, ctx: &CombatContext) -> bool {
        crate::combat::condition::evaluate_ability_condition(self, ctx)
    }
}

/// Restricts an effect to weapons of one damage type. Kept NEXT TO the effect (on [`Ability`] /
/// [`ActiveAbilityEffect`]) rather than inside the [`AbilityEffect`] enum so effects stay `Copy`.
/// Matching is lenient: weapons with [`crate::combat::WeaponType::Unknown`] match every scope,
/// so untyped data sources behave exactly as before weapon typing existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WeaponTypeScope {
    #[default]
    All,
    KineticOnly,
    EnergyOnly,
}

impl WeaponTypeScope {
    #[inline]
    pub fn matches(self, weapon_type: crate::combat::WeaponType) -> bool {
        match self {
            Self::All => true,
            Self::KineticOnly => matches!(
                weapon_type,
                crate::combat::WeaponType::Kinetic | crate::combat::WeaponType::Unknown
            ),
            Self::EnergyOnly => matches!(
                weapon_type,
                crate::combat::WeaponType::Energy | crate::combat::WeaponType::Unknown
            ),
        }
    }

    /// Stable slug for trace events and drop reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::KineticOnly => "kinetic_only",
            Self::EnergyOnly => "energy_only",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ability {
    pub name: String,
    pub class: AbilityClass,
    pub timing: TimingWindow,
    pub boostable: bool,
    pub effect: AbilityEffect,
    pub condition: Option<AbilityCondition>,
    /// Weapon-type gate (e.g. upstream `ModuleKinetic`); `All` for the vast majority of effects.
    pub weapon_scope: WeaponTypeScope,
}

/// Sentinel batch id: legacy or non-officer contexts group by consecutive matching [CrewSeatContext::officer_id].
pub const NO_EXPLICIT_CONTRIBUTION_BATCH: u32 = u32::MAX;

#[derive(Debug, Clone, PartialEq)]
pub struct CrewSeatContext {
    pub seat: CrewSeat,
    pub ability: Ability,
    pub boosted: bool,
    /// Canonical officer id when this row comes from an officer slot (LCARS / scenario resolution).
    pub officer_id: Option<String>,
    /// Rows from one officer **slot** share the same batch (captain, one bridge slot, one below slot).
    /// Use [NO_EXPLICIT_CONTRIBUTION_BATCH] for ship abilities or hand-built tests without batch metadata.
    pub contribution_batch: u32,
}

impl CrewSeatContext {
    /// Crew row without officer/batch metadata (tests, ship abilities, legacy name-based crew).
    pub fn legacy(seat: CrewSeat, ability: Ability, boosted: bool) -> Self {
        Self {
            seat,
            ability,
            boosted,
            officer_id: None,
            contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
        }
    }
}

/// Drop later seat groups that share an `officer_id` with an earlier group (defense in depth if a
/// crew row set ever contains duplicates). Grouping uses `contribution_batch` when set; otherwise
/// consecutive rows with the same `officer_id` form one group. Rows with `officer_id: None` are
/// never dropped.
pub fn apply_duplicate_officer_policy(crew: &CrewConfiguration) -> CrewConfiguration {
    without_duplicate_officers(crew).into_owned()
}

/// [`apply_duplicate_officer_policy`] that copies the crew only when there is a group to drop.
pub(crate) fn without_duplicate_officers(crew: &CrewConfiguration) -> Cow<'_, CrewConfiguration> {
    let seats = &crew.seats;
    let mut kept: Option<Vec<CrewSeatContext>> = None;
    let mut seen_officers: Vec<&str> = Vec::new();
    let mut i = 0usize;

    while i < seats.len() {
        let batch = seats[i].contribution_batch;
        let officer = seats[i].officer_id.as_deref();
        let same_group = |seat: &&CrewSeatContext| {
            seat.contribution_batch == batch
                && (batch != NO_EXPLICIT_CONTRIBUTION_BATCH
                    || (officer.is_some() && seat.officer_id.as_deref() == officer))
        };
        let j = i + 1 + seats[i + 1..].iter().take_while(same_group).count();
        if officer.is_some_and(|id| seen_officers.contains(&id)) {
            kept.get_or_insert_with(|| seats[..i].to_vec());
        } else {
            seen_officers.extend(officer);
            if let Some(kept) = &mut kept {
                kept.extend_from_slice(&seats[i..j]);
            }
        }
        i = j;
    }

    kept.map_or(Cow::Borrowed(crew), |seats| {
        Cow::Owned(CrewConfiguration { seats })
    })
}

/// LCARS officer id for Tal (`officers.lcars.yaml`); keep in sync with officer data.
pub const TAL_OFFICER_LCARS_ID: &str = "tal-c3e4eb";

/// LCARS officer id for Yuki (`officers.canonical.json`); keep in sync with officer data.
pub const YUKI_OFFICER_LCARS_ID: &str = "yuki-1ab97a";

/// LCARS officer ids named by hostile **Bane of the Enemy** (translation `97001`): Dajash Tolra,
/// Chang and Toli. Keep in sync with `officers.canonical.json`.
pub const BANE_OF_THE_ENEMY_OFFICER_LCARS_IDS: [&str; 3] =
    ["dajash-tolra-1e809f", "chang-ecc238", "toli-2d704a"];

/// True if Tal is assigned in a Captain or Bridge seat (canonical gate for `SelfOfficerTalNotOnBridge`).
pub fn attacker_crew_tal_assigned_captain_or_bridge(crew: &CrewConfiguration) -> bool {
    crew.seats.iter().any(|s| {
        matches!(s.seat, CrewSeat::Captain | CrewSeat::Bridge)
            && s.officer_id.as_deref() == Some(TAL_OFFICER_LCARS_ID)
    })
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CrewConfiguration {
    pub seats: Vec<CrewSeatContext>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActiveAbilityEffect {
    pub ability_name: String,
    /// Runtime source class, retained for officer-only effectiveness modifiers.
    pub ability_class: AbilityClass,
    /// Canonical officer id when this row comes from an officer seat (for trace attribution).
    pub officer_id: Option<String>,
    pub effect: AbilityEffect,
    pub boosted: bool,
    pub condition: Option<AbilityCondition>,
    /// Weapon-type gate copied from the source [`Ability`]; `All` unless the row is weapon-scoped.
    pub weapon_scope: WeaponTypeScope,
}

impl AbilityClass {
    pub const fn allowed_seat(self) -> CrewSeat {
        match self {
            Self::CaptainManeuver => CrewSeat::Captain,
            Self::BridgeAbility => CrewSeat::Bridge,
            Self::BelowDeck => CrewSeat::BelowDeck,
            Self::ShipAbility => CrewSeat::Ship,
        }
    }
}

pub fn can_activate_in_seat(context: &CrewSeatContext) -> bool {
    (context.seat == context.ability.class.allowed_seat()
        || (context.ability.class == AbilityClass::BridgeAbility
            && context.seat == CrewSeat::Captain))
        && (context.ability.boostable || !context.boosted)
}

/// Seats whose ability acts in this timing window, in crew order.
pub(crate) fn seats_active_at(
    crew: &CrewConfiguration,
    timing: TimingWindow,
) -> impl Iterator<Item = &CrewSeatContext> {
    crew.seats.iter().filter(move |seat_context| {
        can_activate_in_seat(seat_context) && seat_context.ability.timing == timing
    })
}

impl ActiveAbilityEffect {
    /// `named` rows carry the ability and officer names, which only trace events read.
    fn from_seat(
        seat_context: &CrewSeatContext,
        condition: Option<AbilityCondition>,
        named: bool,
    ) -> Self {
        let (ability_name, officer_id) = if named {
            (
                seat_context.ability.name.clone(),
                seat_context.officer_id.clone(),
            )
        } else {
            (String::new(), None)
        };
        Self {
            ability_name,
            ability_class: seat_context.ability.class,
            officer_id,
            effect: seat_context.ability.effect,
            boosted: seat_context.boosted,
            condition,
            weapon_scope: seat_context.ability.weapon_scope,
        }
    }
}

pub fn active_effects_for_timing(
    crew: &CrewConfiguration,
    timing: TimingWindow,
) -> Vec<ActiveAbilityEffect> {
    seats_active_at(crew, timing)
        .map(|seat| ActiveAbilityEffect::from_seat(seat, seat.ability.condition.clone(), true))
        .collect()
}

/// The rows of [`active_effects_for_timing`] whose condition holds in `ctx`.
pub(crate) fn passing_effects_for_timing(
    crew: &CrewConfiguration,
    timing: TimingWindow,
    ctx: &CombatContext,
    named: bool,
) -> Vec<ActiveAbilityEffect> {
    seats_active_at(crew, timing)
        .filter(|seat| {
            let condition = seat.ability.condition.as_ref();
            condition.is_none_or(|c| c.evaluate(ctx))
        })
        .map(|seat| ActiveAbilityEffect::from_seat(seat, seat.ability.condition.clone(), named))
        .collect()
}

/// The rows of [`active_effects_for_timing`] that any round of a fight can use, with scenario
/// invariant conditions decided once during [`crate::combat::PreCombatSetup`] construction.
///
/// Drops rows whose static gate is guaranteed false across every round, clears `condition` to
/// `None` when guaranteed true, and simplifies remaining dynamic gates. Order of surviving rows
/// is preserved verbatim.
pub(crate) fn setup_effects_for_timing(
    crew: &CrewConfiguration,
    timing: TimingWindow,
    ctx: &CombatContext,
    named: bool,
) -> Vec<ActiveAbilityEffect> {
    use crate::combat::condition::{fold_static_condition, FoldedCondition};

    seats_active_at(crew, timing)
        .filter_map(|seat| {
            let condition = match seat.ability.condition.as_ref() {
                None => None,
                Some(condition) => match fold_static_condition(condition, ctx) {
                    FoldedCondition::AlwaysFalse => return None,
                    FoldedCondition::AlwaysTrue => None,
                    FoldedCondition::Dynamic(simplified) => Some(simplified),
                },
            };
            Some(ActiveAbilityEffect::from_seat(seat, condition, named))
        })
        .collect()
}

/// Filter effects by condition. Effects without a condition always pass.
pub fn filter_effects_by_condition(
    effects: &[ActiveAbilityEffect],
    ctx: &CombatContext,
) -> Vec<ActiveAbilityEffect> {
    if effects.is_empty() {
        return Vec::new();
    }
    // Fast path: no effect has any condition — clone the whole slice directly.
    // This avoids the per-element condition evaluation overhead for the common case
    // where most timing windows have exclusively unconditional effects.
    if effects.iter().all(|e| e.condition.is_none()) {
        return effects.to_vec();
    }
    let mut out = Vec::with_capacity(effects.len());
    for e in effects {
        if e.condition.as_ref().is_none_or(|c| c.evaluate(ctx)) {
            out.push(e.clone());
        }
    }
    out
}

/// Read-only engine filtering without cloning rows when every condition passes.
/// Evaluate at the caller's current timing window, in source order, exactly once
/// per row. A rejected row materializes the same ordered subset as the owned API.
pub(crate) fn filter_effects_by_condition_borrowed<'a>(
    effects: &'a [ActiveAbilityEffect],
    ctx: &CombatContext,
) -> Cow<'a, [ActiveAbilityEffect]> {
    let Some(first_rejected) = effects
        .iter()
        .position(|e| e.condition.as_ref().is_some_and(|c| !c.evaluate(ctx)))
    else {
        return Cow::Borrowed(effects);
    };
    let mut out = Vec::with_capacity(effects.len());
    out.extend_from_slice(&effects[..first_rejected]);
    for effect in &effects[first_rejected + 1..] {
        if effect.condition.as_ref().is_none_or(|c| c.evaluate(ctx)) {
            out.push(effect.clone());
        }
    }
    Cow::Owned(out)
}

/// Zero-clone, stack-resident subset view over a slice of [`ActiveAbilityEffect`]s.
///
/// For the common case (`effects.len() <= 64`), stores a single `u64` bitmask in a register with
/// zero heap allocation and zero `ActiveAbilityEffect`/`String`/`AbilityCondition` clones.
/// Falls back to an index `Vec<usize>` (still zero effect clones) only when a timing window has
/// more than 64 rows and at least one dynamic condition rejects.
#[derive(Debug, Clone)]
pub(crate) enum ActiveMask<'a> {
    All(&'a [ActiveAbilityEffect]),
    Bitmask {
        effects: &'a [ActiveAbilityEffect],
        bits: u64,
    },
    Indices {
        effects: &'a [ActiveAbilityEffect],
        indices: Vec<usize>,
    },
}

impl<'a> ActiveMask<'a> {
    #[inline]
    pub(crate) fn empty() -> Self {
        Self::All(&[])
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Self::All(s) => s.is_empty(),
            Self::Bitmask { bits, .. } => *bits == 0,
            Self::Indices { indices, .. } => indices.is_empty(),
        }
    }

    #[inline]
    pub(crate) fn contains_index(&self, idx: usize) -> bool {
        match self {
            Self::All(s) => idx < s.len(),
            Self::Bitmask { bits, .. } => idx < 64 && (*bits & (1u64 << idx)) != 0,
            Self::Indices { indices, .. } => indices.binary_search(&idx).is_ok(),
        }
    }

    #[inline]
    pub(crate) fn iter(&self) -> ActiveMaskIter<'a, '_> {
        match self {
            Self::All(s) => ActiveMaskIter::All(s.iter()),
            Self::Bitmask { effects, bits } => ActiveMaskIter::Bitmask {
                effects,
                bits: *bits,
            },
            Self::Indices { effects, indices } => ActiveMaskIter::Indices {
                effects,
                indices: indices.iter(),
            },
        }
    }

    #[inline]
    pub(crate) fn iter_indexed(&self) -> ActiveMaskIndexedIter<'a, '_> {
        match self {
            Self::All(s) => ActiveMaskIndexedIter::All { effects: s, pos: 0 },
            Self::Bitmask { effects, bits } => ActiveMaskIndexedIter::Bitmask {
                effects,
                bits: *bits,
            },
            Self::Indices { effects, indices } => ActiveMaskIndexedIter::Indices {
                effects,
                indices: indices.iter(),
            },
        }
    }

    /// Subset of `self` restricted by weapon scope (`want_scoped == false` keeps `WeaponTypeScope::All`,
    /// `want_scoped == true` keeps non-`All`). Zero heap allocations for `effects.len() <= 64`.
    #[inline]
    pub(crate) fn filter_scope(&self, want_scoped: bool) -> Self {
        let matches_scope = |e: &ActiveAbilityEffect| {
            if want_scoped {
                e.weapon_scope != WeaponTypeScope::All
            } else {
                e.weapon_scope == WeaponTypeScope::All
            }
        };
        match self {
            Self::All(effects) => {
                if effects.is_empty() {
                    return Self::All(&[]);
                }
                if effects.len() <= 64 {
                    let mut bits = 0u64;
                    for (i, e) in effects.iter().enumerate() {
                        if matches_scope(e) {
                            bits |= 1u64 << i;
                        }
                    }
                    Self::Bitmask { effects, bits }
                } else {
                    let indices = effects
                        .iter()
                        .enumerate()
                        .filter_map(|(i, e)| matches_scope(e).then_some(i))
                        .collect();
                    Self::Indices { effects, indices }
                }
            }
            Self::Bitmask { effects, bits } => {
                let mut rem = *bits;
                let mut out = 0u64;
                while rem != 0 {
                    let idx = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    if matches_scope(&effects[idx]) {
                        out |= 1u64 << idx;
                    }
                }
                Self::Bitmask { effects, bits: out }
            }
            Self::Indices { effects, indices } => {
                let kept = indices
                    .iter()
                    .copied()
                    .filter(|&i| matches_scope(&effects[i]))
                    .collect();
                Self::Indices {
                    effects,
                    indices: kept,
                }
            }
        }
    }

    /// Elements present in `self` that were NOT present in `earlier` (both must derive from the
    /// same underlying slice, e.g. `full_round_start` vs `bench`).
    #[inline]
    pub(crate) fn difference_from(&self, earlier: &ActiveMask<'a>) -> Self {
        match (self, earlier) {
            (_, Self::All(_)) => Self::empty(),
            (
                Self::All(effects),
                Self::Bitmask {
                    bits: earlier_bits, ..
                },
            ) => {
                debug_assert!(effects.len() <= 64);
                let full_bits = if effects.len() == 64 {
                    u64::MAX
                } else {
                    (1u64 << effects.len()) - 1
                };
                Self::Bitmask {
                    effects,
                    bits: full_bits & !earlier_bits,
                }
            }
            (
                Self::Bitmask {
                    effects,
                    bits: self_bits,
                },
                Self::Bitmask {
                    bits: earlier_bits, ..
                },
            ) => Self::Bitmask {
                effects,
                bits: self_bits & !earlier_bits,
            },
            (
                Self::All(effects),
                Self::Indices {
                    indices: earlier_idx,
                    ..
                },
            ) => {
                // Both index lists are strictly increasing.
                let mut out = Vec::new();
                let mut ep = 0usize;
                for i in 0..effects.len() {
                    while ep < earlier_idx.len() && earlier_idx[ep] < i {
                        ep += 1;
                    }
                    if ep >= earlier_idx.len() || earlier_idx[ep] != i {
                        out.push(i);
                    }
                }
                Self::Indices {
                    effects,
                    indices: out,
                }
            }
            (
                Self::Indices {
                    effects,
                    indices: self_idx,
                },
                Self::Indices {
                    indices: earlier_idx,
                    ..
                },
            ) => {
                let mut out = Vec::new();
                let mut ep = 0usize;
                for &i in self_idx {
                    while ep < earlier_idx.len() && earlier_idx[ep] < i {
                        ep += 1;
                    }
                    if ep >= earlier_idx.len() || earlier_idx[ep] != i {
                        out.push(i);
                    }
                }
                Self::Indices {
                    effects,
                    indices: out,
                }
            }
            // Cross-variant fallback (cannot arise for same-length slices, kept total).
            (Self::Bitmask { effects, bits }, Self::Indices { indices, .. }) => {
                let mut out = 0u64;
                let mut rem = *bits;
                while rem != 0 {
                    let idx = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    if indices.binary_search(&idx).is_err() {
                        out |= 1u64 << idx;
                    }
                }
                Self::Bitmask { effects, bits: out }
            }
            (Self::Indices { effects, indices }, Self::Bitmask { bits, .. }) => {
                let out = indices
                    .iter()
                    .copied()
                    .filter(|&idx| idx >= 64 || (bits & (1u64 << idx)) == 0)
                    .collect();
                Self::Indices {
                    effects,
                    indices: out,
                }
            }
        }
    }

    /// Union of two masks over the same underlying slice (used to combine weapon-scoped rows from
    /// `bench` and `round_start_extra`).
    #[inline]
    pub(crate) fn union_with(&self, other: &ActiveMask<'a>) -> Self {
        if other.is_empty() {
            return self.clone();
        }
        if self.is_empty() {
            return other.clone();
        }
        match (self, other) {
            (Self::Bitmask { effects, bits: a }, Self::Bitmask { bits: b, .. }) => Self::Bitmask {
                effects,
                bits: a | b,
            },
            (Self::All(effects), _) | (_, Self::All(effects)) => Self::All(effects),
            (
                Self::Indices {
                    effects,
                    indices: a,
                },
                Self::Indices { indices: b, .. },
            ) => {
                let mut merged = Vec::with_capacity(a.len() + b.len());
                let (mut i, mut j) = (0, 0);
                while i < a.len() && j < b.len() {
                    match a[i].cmp(&b[j]) {
                        std::cmp::Ordering::Less => {
                            merged.push(a[i]);
                            i += 1;
                        }
                        std::cmp::Ordering::Greater => {
                            merged.push(b[j]);
                            j += 1;
                        }
                        std::cmp::Ordering::Equal => {
                            merged.push(a[i]);
                            i += 1;
                            j += 1;
                        }
                    }
                }
                merged.extend_from_slice(&a[i..]);
                merged.extend_from_slice(&b[j..]);
                Self::Indices {
                    effects,
                    indices: merged,
                }
            }
            (Self::Bitmask { effects, bits }, Self::Indices { indices, .. })
            | (Self::Indices { effects, indices }, Self::Bitmask { bits, .. }) => {
                let mut merged = Vec::with_capacity(indices.len() + bits.count_ones() as usize);
                let mut rem = *bits;
                while rem != 0 {
                    let idx = rem.trailing_zeros() as usize;
                    rem &= rem - 1;
                    merged.push(idx);
                }
                merged.extend_from_slice(indices);
                merged.sort_unstable();
                merged.dedup();
                Self::Indices {
                    effects,
                    indices: merged,
                }
            }
        }
    }
}

pub(crate) enum ActiveMaskIter<'a, 'b> {
    All(std::slice::Iter<'a, ActiveAbilityEffect>),
    Bitmask {
        effects: &'a [ActiveAbilityEffect],
        bits: u64,
    },
    Indices {
        effects: &'a [ActiveAbilityEffect],
        indices: std::slice::Iter<'b, usize>,
    },
}

impl<'a> Iterator for ActiveMaskIter<'a, '_> {
    type Item = &'a ActiveAbilityEffect;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::All(it) => it.next(),
            Self::Bitmask { effects, bits } => {
                if *bits == 0 {
                    return None;
                }
                let idx = bits.trailing_zeros() as usize;
                *bits &= *bits - 1;
                Some(&effects[idx])
            }
            Self::Indices { effects, indices } => indices.next().map(|&idx| &effects[idx]),
        }
    }
}

pub(crate) enum ActiveMaskIndexedIter<'a, 'b> {
    All {
        effects: &'a [ActiveAbilityEffect],
        pos: usize,
    },
    Bitmask {
        effects: &'a [ActiveAbilityEffect],
        bits: u64,
    },
    Indices {
        effects: &'a [ActiveAbilityEffect],
        indices: std::slice::Iter<'b, usize>,
    },
}

impl<'a> Iterator for ActiveMaskIndexedIter<'a, '_> {
    type Item = (usize, &'a ActiveAbilityEffect);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::All { effects, pos } => {
                let i = *pos;
                if i < effects.len() {
                    *pos = i + 1;
                    Some((i, &effects[i]))
                } else {
                    None
                }
            }
            Self::Bitmask { effects, bits } => {
                if *bits == 0 {
                    return None;
                }
                let idx = bits.trailing_zeros() as usize;
                *bits &= *bits - 1;
                Some((idx, &effects[idx]))
            }
            Self::Indices { effects, indices } => indices.next().map(|&idx| (idx, &effects[idx])),
        }
    }
}

/// Evaluate conditions on `effects` without cloning any [`ActiveAbilityEffect`] (zero heap
/// allocation for all slices with `len <= 64`, and zero heap allocation whenever all pass).
#[inline]
pub(crate) fn filter_effects_mask<'a>(
    effects: &'a [ActiveAbilityEffect],
    ctx: &CombatContext,
) -> ActiveMask<'a> {
    if effects.is_empty() {
        return ActiveMask::All(&[]);
    }
    let Some(first_rejected) = effects
        .iter()
        .position(|e| e.condition.as_ref().is_some_and(|c| !c.evaluate(ctx)))
    else {
        return ActiveMask::All(effects);
    };
    if effects.len() <= 64 {
        let mut bits = if first_rejected == 0 {
            0u64
        } else {
            (1u64 << first_rejected) - 1
        };
        for (offset, effect) in effects[first_rejected + 1..].iter().enumerate() {
            if effect.condition.as_ref().is_none_or(|c| c.evaluate(ctx)) {
                bits |= 1u64 << (first_rejected + 1 + offset);
            }
        }
        ActiveMask::Bitmask { effects, bits }
    } else {
        let mut indices = Vec::with_capacity(effects.len());
        indices.extend(0..first_rejected);
        for (offset, effect) in effects[first_rejected + 1..].iter().enumerate() {
            if effect.condition.as_ref().is_none_or(|c| c.evaluate(ctx)) {
                indices.push(first_rejected + 1 + offset);
            }
        }
        ActiveMask::Indices { effects, indices }
    }
}

/// Sum [`AbilityEffect::MitigationAdditive`] from combat-begin (or similar) filtered rows.
/// Applied on hostile return fire so gated “defense vs survey / …” armor rows affect damage taken.
pub fn sum_mitigation_additive(effects: &[ActiveAbilityEffect]) -> f64 {
    effects
        .iter()
        .filter_map(|e| match e.effect {
            AbilityEffect::MitigationAdditive(v) => Some(v),
            _ => None,
        })
        .sum()
}

/// Sum [`AbilityEffect::AccuracyBonus`] from combat-begin (or similar) filtered rows.
/// Added to the attacker's accuracy stat before computing hostile mitigation,
/// which reduces the defender's dodge contribution (higher accuracy → lower mitigation).
pub fn sum_accuracy_bonus(effects: &[ActiveAbilityEffect]) -> f64 {
    effects
        .iter()
        .filter_map(|e| match e.effect {
            AbilityEffect::AccuracyBonus(v) => Some(v),
            _ => None,
        })
        .sum()
}

/// Sum [`AbilityEffect::DodgeBonus`] from combat-begin (or similar) filtered rows.
/// Ship-type-weighted and added to player mitigation on hostile counter-fire.
pub fn sum_dodge_bonus(effects: &[ActiveAbilityEffect]) -> f64 {
    effects
        .iter()
        .filter_map(|e| match e.effect {
            AbilityEffect::DodgeBonus(v) => Some(v),
            _ => None,
        })
        .sum()
}

/// Product of [`AbilityEffect::OpponentCaptainManeuverMultiplier`] from combat-begin rows (default 1.0).
pub fn opponent_captain_maneuver_multiplier_from_effects(effects: &[ActiveAbilityEffect]) -> f64 {
    let mut mult = 1.0_f64;
    for e in effects {
        if let AbilityEffect::OpponentCaptainManeuverMultiplier(m) = e.effect {
            mult *= m.clamp(0.0, 1.0);
        }
    }
    mult
}

/// Product of [`AbilityEffect::CaptainManeuverMultiplier`] from combat-begin rows (default 1.0).
pub fn captain_maneuver_multiplier_from_effects(effects: &[ActiveAbilityEffect]) -> f64 {
    let mut mult = 1.0_f64;
    for e in effects {
        if let AbilityEffect::CaptainManeuverMultiplier(m) = e.effect {
            if m.is_finite() && m > 0.0 {
                mult *= m;
            }
        }
    }
    mult
}

/// Sum additive bridge-ability effectiveness bonuses from combat-begin rows (Pike captain, etc.).
pub fn sum_bridge_ability_effectiveness_add(effects: &[ActiveAbilityEffect]) -> f64 {
    effects
        .iter()
        .filter_map(|e| match e.effect {
            AbilityEffect::BridgeAbilityEffectivenessBonus(v) if v.is_finite() && v > 0.0 => {
                Some(v)
            }
            _ => None,
        })
        .sum()
}

/// Scale bridge-officer ability magnitudes: `effective = base × (1 + bonus_add)`, capped at `1.0`
/// for probability-style stats (shield bypass, proc chances, etc.).
pub fn scale_crew_bridge_ability_effects(crew: &mut CrewConfiguration, bonus_add: f64) {
    if !bonus_add.is_finite() || bonus_add <= 0.0 {
        return;
    }
    for seat in &mut crew.seats {
        if seat.seat != CrewSeat::Bridge || seat.ability.class != AbilityClass::BridgeAbility {
            continue;
        }
        scale_bridge_officer_ability_effect(&mut seat.ability.effect, bonus_add);
    }
}

/// Apply Pike-style officer-ability effectiveness to one compiled bridge effect.
pub fn scale_bridge_officer_ability_effect(effect: &mut AbilityEffect, bonus_add: f64) {
    if !bonus_add.is_finite() || bonus_add <= 0.0 {
        return;
    }
    let factor = 1.0 + bonus_add;
    let cap_one = |v: f64| (v * factor).clamp(0.0, 1.0);
    let scale = |v: f64| v * factor;
    // Full multiplicative factors (stored as `1 + bonus`, e.g. [`AbilityEffect::CritDamageMultiplier`])
    // must scale only their bonus part — scaling the whole factor would also amplify the base ×1.0.
    let scale_factor = |m: f64| (1.0 + (m - 1.0) * factor).max(crate::combat::EPSILON);
    match effect {
        AbilityEffect::ShieldMitigationBypassFraction(v) => *v = cap_one(*v),
        AbilityEffect::Morale(chance) | AbilityEffect::TimedMorale { chance, .. } => {
            *chance = cap_one(*chance)
        }
        AbilityEffect::Assimilated {
            chance,
            duration_rounds: _,
        } => *chance = cap_one(*chance),
        AbilityEffect::HullBreach {
            chance,
            duration_rounds: _,
            requires_critical: _,
        } => *chance = cap_one(*chance),
        AbilityEffect::Burning {
            chance,
            duration_rounds: _,
        } => *chance = cap_one(*chance),
        AbilityEffect::ProcAttackMultiplier { chance, multiplier } => {
            *chance = cap_one(*chance);
            *multiplier = scale_factor(*multiplier);
        }
        AbilityEffect::ProcPierceBonus { chance, bonus } => {
            *chance = cap_one(*chance);
            *bonus = scale(*bonus);
        }
        AbilityEffect::CritChanceBonus(c)
        | AbilityEffect::HostileCritChanceReduction(c)
        | AbilityEffect::TimedHostileCritChanceReduction { reduction: c, .. } => *c = cap_one(*c),
        AbilityEffect::UnsupportedOfficerEffect {
            coefficient,
            chance,
        } => {
            *coefficient = scale(*coefficient);
            *chance = cap_one(*chance);
        }
        AbilityEffect::AttackMultiplier(m) => *m = scale(*m),
        AbilityEffect::BaseWeaponDamageBonus(m)
        | AbilityEffect::ComponentBaseWeaponDamageBonus(m)
        | AbilityEffect::BaseCritDamageBonus(m) => *m = scale(*m),
        AbilityEffect::HullHpMultiplier(m) => *m = scale(*m),
        AbilityEffect::ShieldHpMultiplier(m) => *m = scale(*m),
        AbilityEffect::PierceBonus(p) => *p = scale(*p),
        AbilityEffect::CritDamageMultiplier(m) => *m = scale_factor(*m),
        AbilityEffect::OnHitTimedBonus {
            crit_chance,
            cascade_damage,
            ..
        } => {
            *crit_chance = cap_one(*crit_chance);
            *cascade_damage = scale(*cascade_damage);
        }
        AbilityEffect::OnHitCritDamageStack { bonus, .. }
        | AbilityEffect::DamageTakenCritStack { amount: bonus, .. } => *bonus = scale(*bonus),
        AbilityEffect::ReactiveDamageTaken { kind, chance, .. } => {
            *chance = cap_one(*chance);
            match kind {
                ReactiveDamageTakenKind::CritChanceBonus(v)
                | ReactiveDamageTakenKind::HostileCritChanceReduction(v) => *v = cap_one(*v),
                ReactiveDamageTakenKind::BaseCritDamageBonus(v)
                | ReactiveDamageTakenKind::AttackerShieldMitigationBonus(v)
                | ReactiveDamageTakenKind::BaseWeaponDamageBonus(v)
                | ReactiveDamageTakenKind::OpponentWeaponDamageReduction(v)
                | ReactiveDamageTakenKind::ApexBarrierFlatBonus(v)
                | ReactiveDamageTakenKind::ApexBarrierMultiplierBonus(v)
                | ReactiveDamageTakenKind::DrainOpponentShieldFlat(v)
                | ReactiveDamageTakenKind::PreAllAllDefensesAdd(v)
                | ReactiveDamageTakenKind::PreAllAllPiercingAdd(v)
                | ReactiveDamageTakenKind::BridgeOfficerDefenseFlat(v)
                | ReactiveDamageTakenKind::BaseDodgeBonus(v) => *v = scale(*v),
                ReactiveDamageTakenKind::ApplyDefenderBurning
                | ReactiveDamageTakenKind::ApplyDefenderHullBreach
                | ReactiveDamageTakenKind::ApplyAttackerMorale => {}
            }
        }
        AbilityEffect::ShieldMitigationBonus(v) => *v = scale(*v),
        AbilityEffect::AttackerShieldMitigationBonus(v) => *v = scale(*v),
        AbilityEffect::ChanceAttackerShieldMitigationBonus { bonus, chance, .. } => {
            *bonus = scale(*bonus);
            *chance = cap_one(*chance);
        }
        AbilityEffect::MitigationAdditive(v) => *v = scale(*v),
        AbilityEffect::BaseMitigationStatsBonus(v)
        | AbilityEffect::CumulativeBaseMitigationStatsBonus(v)
        | AbilityEffect::HostileBaseDefenseStatsReduction(v)
        | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(v)
        | AbilityEffect::HostileAllDefensesFlatSub { amount: v, .. }
        | AbilityEffect::OnHitHostileAllDefensesFlatSub(v)
        | AbilityEffect::BasePiercingStatsBonus(v)
        | AbilityEffect::BaseArmorPiercingBonus(v)
        | AbilityEffect::BaseShieldPiercingBonus(v)
        | AbilityEffect::BaseAccuracyBonus(v)
        | AbilityEffect::CumulativeBaseAccuracyBonus(v)
        | AbilityEffect::BaseDodgeBonus(v)
        | AbilityEffect::CumulativeHostileBaseDodgeReduction(v)
        | AbilityEffect::HostileIsolyticDamageReduction(v)
        | AbilityEffect::OnHitBaseArmorPiercingBonus(v)
        | AbilityEffect::CumulativeBasePiercingStatsBonus(v)
        | AbilityEffect::BaseArmorBonus(v) => *v = scale(*v),
        AbilityEffect::ChanceBaseMitigationStatsBonus { bonus, chance } => {
            *bonus = scale(*bonus);
            *chance = cap_one(*chance);
        }
        AbilityEffect::ChanceHostileBaseDefenseStatsReduction { reduction, chance } => {
            *reduction = scale(*reduction);
            *chance = cap_one(*chance);
        }
        AbilityEffect::BaseMitigationStatsAdd(v) => *v = scale(*v),
        AbilityEffect::HostileBasePiercingStatsReduction(v)
        | AbilityEffect::HostileBaseArmorPiercingReduction(v) => *v = scale(*v),
        AbilityEffect::OpponentWeaponDamageReduction { reduction, .. } => {
            *reduction = scale(*reduction)
        }
        AbilityEffect::BaseArmorPiercingAdd(v) => *v = scale(*v),
        AbilityEffect::BaseArmorPiercingPerCrewHealth(v)
        | AbilityEffect::BaseMitigationStatsPerCrewHealth(v) => *v = scale(*v),
        AbilityEffect::CrewStatScaledDeferred {
            coefficient,
            chance,
            ..
        } => {
            *coefficient = scale(*coefficient);
            *chance = cap_one(*chance);
        }
        AbilityEffect::ReactiveDefenseDelta { coefficient, .. } => {
            *coefficient = scale(*coefficient);
        }
        AbilityEffect::PreAllDefenseAdd {
            armor,
            shield_deflection,
            dodge,
            ..
        } => {
            *armor = scale(*armor);
            *shield_deflection = scale(*shield_deflection);
            *dodge = scale(*dodge);
        }
        AbilityEffect::PreAllPiercingAdd {
            armor_piercing,
            shield_piercing,
            accuracy,
            ..
        }
        | AbilityEffect::OnHitPreAllPiercingAdd {
            armor_piercing,
            shield_piercing,
            accuracy,
        } => {
            *armor_piercing = scale(*armor_piercing);
            *shield_piercing = scale(*shield_piercing);
            *accuracy = scale(*accuracy);
        }
        AbilityEffect::FlatWeaponDamagePreCrit { amount, chance, .. } => {
            *amount = scale(*amount);
            *chance = cap_one(*chance);
        }
        AbilityEffect::DodgeBonus(v) => *v = cap_one(*v),
        AbilityEffect::IsolyticDamageBonus(v) => *v = scale(*v),
        AbilityEffect::IsolyticDefenseBonus(v) => *v = scale(*v),
        AbilityEffect::IsolyticCascadeDamageBonus(v) => *v = scale(*v),
        AbilityEffect::ApexShredBonus(v) => *v = scale(*v),
        AbilityEffect::ApexBarrierBonus(v) => *v = scale(*v),
        AbilityEffect::CritMitigationRating(v) => *v = scale(*v),
        AbilityEffect::InfusionCapacitors(v) => *v = scale(*v),
        AbilityEffect::InfusionCapacitorSpike(v) => *v = scale(*v),
        AbilityEffect::InfusionMitigation(v) => *v = scale(*v),
        AbilityEffect::PolaronMitigation(v) => *v = scale(*v),
        AbilityEffect::PolaronMitigationMultiplier(v) => *v = scale(*v),
        AbilityEffect::ShieldRegen(v) => *v = scale(*v),
        AbilityEffect::ShieldRegenMaxFraction(f) => *f = cap_one(*f),
        AbilityEffect::ChanceShieldRegenMaxFraction { chance, .. } => *chance = cap_one(*chance),
        AbilityEffect::HullRegen(v) => *v = scale(*v),
        AbilityEffect::HullRegenMaxFraction(f) => *f = cap_one(*f),
        AbilityEffect::HullRegenPrevRoundFraction(f) => *f = cap_one(*f),
        AbilityEffect::ShieldRegenPrevRoundFraction(f) => *f = cap_one(*f),
        AbilityEffect::DecayingAttackMultiplier {
            initial,
            decay_per_round,
            floor,
        } => {
            // `initial`/`floor` are full factors (accumulator applies `value − 1`); the
            // per-round step is already a bonus-scale delta.
            *initial = scale_factor(*initial);
            *decay_per_round = scale(*decay_per_round);
            *floor = scale_factor(*floor);
        }
        AbilityEffect::AccumulatingAttackMultiplier {
            initial,
            growth_per_round,
            ceiling,
        } => {
            *initial = scale_factor(*initial);
            *growth_per_round = scale(*growth_per_round);
            *ceiling = scale_factor(*ceiling);
        }
        AbilityEffect::OnKillHullRegen(v) => *v = scale(*v),
        AbilityEffect::AccuracyBonus(v) => *v = scale(*v),
        AbilityEffect::GalaxyAdditiveWeaponDamageGrowth {
            growth_per_round,
            ceiling,
        } => {
            *growth_per_round = scale(*growth_per_round);
            *ceiling = scale(*ceiling);
        }
        AbilityEffect::ShotsBonus {
            chance,
            bonus_pct,
            duration_rounds: _,
        } => {
            *chance = cap_one(*chance);
            *bonus_pct = scale(*bonus_pct);
        }
        AbilityEffect::FlatShotsBonus(v) => *v = scale(*v),
        AbilityEffect::TimedFlatShotsBonus { chance, shots, .. } => {
            *chance = cap_one(*chance);
            *shots = scale(*shots);
        }
        AbilityEffect::HostileCritDamageReduction {
            reduction,
            duration_rounds: _,
            additive_percentage_points,
            stacks: _,
        } => {
            if *additive_percentage_points {
                *reduction = scale(*reduction);
            } else {
                *reduction = cap_one(*reduction);
            }
        }
        AbilityEffect::HostileLethalEndOfRound { .. }
        | AbilityEffect::HostileKemociteWeaponry { .. }
        | AbilityEffect::HostileDenticleBladeHeavyArtillery { .. }
        | AbilityEffect::HostileHyperthermicDecay { .. }
        | AbilityEffect::HostileDefenderMitigationMultiplier { .. }
        | AbilityEffect::HostileCounterPierceMultiplier { .. }
        | AbilityEffect::HostileFinalDamageReduction { .. }
        | AbilityEffect::HostileCritDamageFloorBonus(_) => {}
        AbilityEffect::HostileCounterStatDebuff {
            reduction,
            duration_rounds: _,
        } => *reduction = cap_one(*reduction),
        AbilityEffect::DefenderShieldDrainPerRound {
            fraction,
            duration_rounds: _,
        } => *fraction = cap_one(*fraction),
        AbilityEffect::DefenderShieldDrainFlat(v)
        | AbilityEffect::OnHitDefenderShieldDrainFlat(v) => *v = scale(*v),
        AbilityEffect::DefenderHullMaxDrainPerRound(v) => *v = cap_one(*v),
        AbilityEffect::HostileEngagementDefensiveBonus(v) => *v = cap_one(*v),
        AbilityEffect::CumulativeOpponentShieldMitigationDebuff { per_round, cap } => {
            *per_round = scale(*per_round);
            *cap = scale(*cap);
        }
        // Per-hit / per-crit fractions are already the resolved per-tier values; they are applied
        // out of band at the per-shot crit site (not amplified by assimilation), so leave as-is.
        AbilityEffect::BreachCumulativeCritChancePerHit(_)
        | AbilityEffect::BreachCumulativeCritDamagePerCrit(_) => {}
        AbilityEffect::DefenderFireDelay { chance, .. } => *chance = cap_one(*chance),
        AbilityEffect::BridgeAbilityEffectivenessBonus(_)
        | AbilityEffect::OpponentCaptainManeuverMultiplier(_)
        | AbilityEffect::CaptainManeuverMultiplier(_)
        | AbilityEffect::IncomingShotDeflection(_)
        | AbilityEffect::RandomDefenderState { .. }
        | AbilityEffect::HostileIsolyticVulnerability
        | AbilityEffect::HostileNegatesStandardDamage
        | AbilityEffect::HostileShieldRestoreOnDeplete
        | AbilityEffect::HostilePolaronDamageBonus { .. }
        | AbilityEffect::HostileLethalIfAttackerOfficer { .. }
        | AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer
        | AbilityEffect::HostileLethalUnlessAttackerFaction { .. }
        | AbilityEffect::HostileLethalCombatBegin { .. }
        | AbilityEffect::HostileSelfMorale { .. }
        | AbilityEffect::HostileEngagementRoundLimit { .. }
        | AbilityEffect::HostileAttackerShieldMitigationZero
        | AbilityEffect::HostileShieldDamageRouting { .. }
        | AbilityEffect::HostileFullRegenUnlessAttackerShip { .. }
        | AbilityEffect::ConquerorBorgBeamSuppression
        | AbilityEffect::DilithiumDestabilizationImmunity
        | AbilityEffect::BorgCuttingBeamSuppression
        | AbilityEffect::DefenderOnHitStack { .. } => {}
    }
}

/// Scale captain-maneuver seat effects on `crew` (debuff when `multiplier < 1`, buff when `> 1`).
pub fn scale_crew_captain_maneuver_effects(crew: &mut CrewConfiguration, multiplier: f64) {
    if !multiplier.is_finite() || (multiplier - 1.0).abs() < 1e-12 {
        return;
    }
    for seat in &mut crew.seats {
        if seat.ability.class != AbilityClass::CaptainManeuver {
            continue;
        }
        match &mut seat.ability.effect {
            AbilityEffect::AttackMultiplier(m) => *m *= multiplier,
            AbilityEffect::BaseWeaponDamageBonus(m)
            | AbilityEffect::ComponentBaseWeaponDamageBonus(m)
            | AbilityEffect::BaseCritDamageBonus(m) => *m *= multiplier,
            AbilityEffect::PierceBonus(p) => *p *= multiplier,
            AbilityEffect::CritChanceBonus(c) => *c *= multiplier,
            AbilityEffect::HostileCritChanceReduction(c)
            | AbilityEffect::TimedHostileCritChanceReduction { reduction: c, .. } => {
                *c *= multiplier
            }
            AbilityEffect::BaseMitigationStatsBonus(v)
            | AbilityEffect::CumulativeBaseMitigationStatsBonus(v)
            | AbilityEffect::HostileBaseDefenseStatsReduction(v)
            | AbilityEffect::CumulativeHostileBaseDefenseStatsReduction(v)
            | AbilityEffect::HostileAllDefensesFlatSub { amount: v, .. }
            | AbilityEffect::OnHitHostileAllDefensesFlatSub(v)
            | AbilityEffect::FlatShotsBonus(v)
            | AbilityEffect::BasePiercingStatsBonus(v)
            | AbilityEffect::BaseArmorPiercingBonus(v)
            | AbilityEffect::BaseShieldPiercingBonus(v)
            | AbilityEffect::BaseAccuracyBonus(v)
            | AbilityEffect::CumulativeBaseAccuracyBonus(v)
            | AbilityEffect::BaseDodgeBonus(v)
            | AbilityEffect::CumulativeHostileBaseDodgeReduction(v)
            | AbilityEffect::HostileIsolyticDamageReduction(v)
            | AbilityEffect::TimedFlatShotsBonus { shots: v, .. }
            | AbilityEffect::OnHitBaseArmorPiercingBonus(v)
            | AbilityEffect::HostileBaseArmorPiercingReduction(v)
            | AbilityEffect::CumulativeBasePiercingStatsBonus(v) => *v *= multiplier,
            AbilityEffect::ChanceBaseMitigationStatsBonus { bonus, .. }
            | AbilityEffect::ChanceAttackerShieldMitigationBonus { bonus, .. } => {
                *bonus *= multiplier
            }
            AbilityEffect::ChanceHostileBaseDefenseStatsReduction { reduction, .. } => {
                *reduction *= multiplier
            }
            AbilityEffect::DefenderHullMaxDrainPerRound(v) => {
                *v = (*v * multiplier).clamp(0.0, 1.0)
            }
            AbilityEffect::OpponentWeaponDamageReduction { reduction, .. } => {
                *reduction *= multiplier
            }
            AbilityEffect::ReactiveDamageTaken { kind, chance, .. } => match kind {
                ReactiveDamageTakenKind::CritChanceBonus(v)
                | ReactiveDamageTakenKind::BaseCritDamageBonus(v)
                | ReactiveDamageTakenKind::AttackerShieldMitigationBonus(v)
                | ReactiveDamageTakenKind::BaseWeaponDamageBonus(v)
                | ReactiveDamageTakenKind::OpponentWeaponDamageReduction(v)
                | ReactiveDamageTakenKind::HostileCritChanceReduction(v)
                | ReactiveDamageTakenKind::ApexBarrierFlatBonus(v)
                | ReactiveDamageTakenKind::ApexBarrierMultiplierBonus(v)
                | ReactiveDamageTakenKind::DrainOpponentShieldFlat(v)
                | ReactiveDamageTakenKind::PreAllAllDefensesAdd(v)
                | ReactiveDamageTakenKind::PreAllAllPiercingAdd(v)
                | ReactiveDamageTakenKind::BridgeOfficerDefenseFlat(v)
                | ReactiveDamageTakenKind::BaseDodgeBonus(v) => *v *= multiplier,
                ReactiveDamageTakenKind::ApplyDefenderBurning
                | ReactiveDamageTakenKind::ApplyDefenderHullBreach
                | ReactiveDamageTakenKind::ApplyAttackerMorale => {
                    *chance = (*chance * multiplier).clamp(0.0, 1.0);
                }
            },
            AbilityEffect::DefenderShieldDrainFlat(v)
            | AbilityEffect::OnHitDefenderShieldDrainFlat(v) => *v *= multiplier,
            AbilityEffect::CrewStatScaledDeferred { coefficient, .. }
            | AbilityEffect::ReactiveDefenseDelta { coefficient, .. } => *coefficient *= multiplier,
            AbilityEffect::PreAllDefenseAdd {
                armor,
                shield_deflection,
                dodge,
                ..
            } => {
                *armor *= multiplier;
                *shield_deflection *= multiplier;
                *dodge *= multiplier;
            }
            AbilityEffect::PreAllPiercingAdd {
                armor_piercing,
                shield_piercing,
                accuracy,
                ..
            }
            | AbilityEffect::OnHitPreAllPiercingAdd {
                armor_piercing,
                shield_piercing,
                accuracy,
            } => {
                *armor_piercing *= multiplier;
                *shield_piercing *= multiplier;
                *accuracy *= multiplier;
            }
            AbilityEffect::FlatWeaponDamagePreCrit { amount, .. } => *amount *= multiplier,
            AbilityEffect::ShieldRegen(v) => *v *= multiplier,
            AbilityEffect::ChanceShieldRegenMaxFraction { chance, .. } => {
                *chance = (*chance * multiplier).clamp(0.0, 1.0)
            }
            // Full factor (`1 + bonus`): scale only the bonus, else a <1 effectiveness
            // debuff would push a crit below ×1.0 (weaker than a normal hit).
            AbilityEffect::CritDamageMultiplier(c) => {
                *c = (1.0 + (*c - 1.0) * multiplier).max(crate::combat::EPSILON)
            }
            AbilityEffect::CritMitigationRating(v)
            | AbilityEffect::InfusionCapacitors(v)
            | AbilityEffect::InfusionCapacitorSpike(v)
            | AbilityEffect::InfusionMitigation(v)
            | AbilityEffect::PolaronMitigation(v)
            | AbilityEffect::PolaronMitigationMultiplier(v) => *v *= multiplier,
            _ => {}
        }
    }
}

/// Resolved hostile crit debuff for one combat round.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ActiveHostileCritReduction {
    /// Subtracted from outbound crit bonus in percentage-point units (Xindi upstream magnitude).
    pub additive_points: f64,
    /// Multiplicative fraction applied on counter-fire crits (Crozier-style, `[0, 0.95]` sum).
    pub multiplicative_fraction: f64,
    /// Sum of active flat Critical Mitigation rating seats (Toryn-style). Converted via
    /// `R / (R + 50_000)` clamped to `[0, 0.95]` and applied after conventional CDR; bypassed by
    /// Polaron weapons.
    pub crit_mitigation_rating: f64,
}

impl ActiveHostileCritReduction {
    /// Diminishing-returns true critical damage mitigation from stacked flat Critical Mitigation
    /// rating: every 500 rating increases critical damage you can take by 1%
    /// (`reduction = R / (R + 50_000)`, clamped to `[0, 0.95]`).
    #[inline]
    pub fn crit_mitigation_reduction(self) -> f64 {
        let r = self.crit_mitigation_rating.max(0.0);
        if r <= 0.0 || !r.is_finite() {
            0.0
        } else {
            (r / (r + 50_000.0)).clamp(0.0, 0.95)
        }
    }
}

/// Effective hostile crit damage reduction for `round_index` (1-based).
///
/// Seats on **defender crew** (Xindi, PvP defender with Toryn) contribute
/// [`ActiveHostileCritReduction::additive_points`] and/or
/// [`ActiveHostileCritReduction::crit_mitigation_rating`] on the player's outbound crit path.
/// Seats on **attacker crew** (Crozier, forbidden tech, Toryn) contribute
/// [`ActiveHostileCritReduction::multiplicative_fraction`] and/or
/// [`ActiveHostileCritReduction::crit_mitigation_rating`] on hostile/PvP counter-fire.
pub fn hostile_crit_damage_reduction_active_at_round(
    crew: &CrewConfiguration,
    ctx: &CombatContext,
    round_index: u32,
) -> ActiveHostileCritReduction {
    let mut additive_points = 0.0_f64;
    let mut multiplicative_fraction = 0.0_f64;
    let mut crit_mitigation_rating = 0.0_f64;
    for s in &crew.seats {
        if let AbilityEffect::CritMitigationRating(rating) = s.ability.effect {
            if !rating.is_finite() || rating <= 0.0 {
                continue;
            }
            if s.ability
                .condition
                .as_ref()
                .is_some_and(|c| !c.evaluate(ctx))
            {
                continue;
            }
            crit_mitigation_rating += rating;
            continue;
        }
        if let AbilityEffect::HostileCritDamageReduction {
            reduction: r,
            duration_rounds: d,
            additive_percentage_points,
            stacks,
        } = s.ability.effect
        {
            if s.ability
                .condition
                .as_ref()
                .is_some_and(|c| !c.evaluate(ctx))
            {
                continue;
            }
            let copies = if s.ability.timing == TimingWindow::RoundStart {
                if stacks {
                    round_index.min(d)
                } else if round_index >= 1 {
                    1
                } else {
                    0
                }
            } else if round_in_inclusive_first_n(round_index, d) {
                1
            } else {
                0
            };
            if copies == 0 {
                continue;
            }
            let contribution = r * copies as f64;
            if additive_percentage_points {
                additive_points += contribution;
            } else {
                multiplicative_fraction += contribution;
            }
        }
    }
    ActiveHostileCritReduction {
        additive_points,
        multiplicative_fraction: multiplicative_fraction.clamp(0.0, 0.95),
        crit_mitigation_rating,
    }
}

/// Hull damage from Xindi-style lethal round-end weapons on the hostile defender crew.
///
/// `defender_hull_remaining` is the hostile's own HHP after every damage term of this round,
/// matching the value the round loop uses to decide the fight is over. A destroyed hostile does
/// not fire: without this gate a kill landing exactly on the interval round (round 8 for the
/// Species 8472 Energy Focused Beam) would take the attacker with it and score a win as a
/// mutual-death loss.
pub fn hostile_lethal_end_of_round_hull_damage(
    crew: &CrewConfiguration,
    ctx: &CombatContext,
    round_index: u32,
    attacker_max_hull: f64,
    total_attacker_hull_damage: f64,
    defender_hull_remaining: f64,
) -> f64 {
    hostile_lethal_end_of_round_hull_damage_with_suppression(
        crew,
        ctx,
        round_index,
        attacker_max_hull,
        total_attacker_hull_damage,
        defender_hull_remaining,
        false,
    )
}

/// Like [`hostile_lethal_end_of_round_hull_damage`], with explicit Cutting Beam suppression from
/// [`AbilityEffect::BorgCuttingBeamSuppression`] (S.S. Revenant `Collective's Bane`).
pub fn hostile_lethal_end_of_round_hull_damage_with_suppression(
    crew: &CrewConfiguration,
    ctx: &CombatContext,
    round_index: u32,
    attacker_max_hull: f64,
    total_attacker_hull_damage: f64,
    defender_hull_remaining: f64,
    attacker_suppresses_borg_cutting_beam: bool,
) -> f64 {
    if defender_hull_remaining <= 0.0 {
        return 0.0;
    }
    let remaining = (attacker_max_hull - total_attacker_hull_damage).max(0.0);
    if remaining <= 0.0 {
        return 0.0;
    }
    let mut fires = false;
    for s in &crew.seats {
        if let AbilityEffect::HostileLethalEndOfRound {
            round_interval,
            shots: _,
            prevent_when_defender_assimilated,
            prevent_when_cutting_beam_suppressed,
        } = s.ability.effect
        {
            if s.ability
                .condition
                .as_ref()
                .is_some_and(|c| !c.evaluate(ctx))
            {
                continue;
            }
            if prevent_when_defender_assimilated && ctx.defender_assimilated_active {
                continue;
            }
            if prevent_when_cutting_beam_suppressed && attacker_suppresses_borg_cutting_beam {
                continue;
            }
            let interval = round_interval.max(1);
            if round_index > 0 && round_index.is_multiple_of(interval) {
                fires = true;
            }
        }
    }
    if fires {
        remaining
    } else {
        0.0
    }
}

/// Per-stack Kemocite growth from hostile defender crew seats (`3981152012`, six Xindi armadas).
pub fn hostile_kemocite_growth_per_stack(crew: &CrewConfiguration) -> f64 {
    let mut sum = 0.0_f64;
    for s in &crew.seats {
        if let AbilityEffect::HostileKemociteWeaponry { growth_per_stack } = s.ability.effect {
            if growth_per_stack.is_finite() && growth_per_stack > 0.0 {
                sum += growth_per_stack;
            }
        }
    }
    sum
}

/// Additive counter-fire attack multiplier bonus from Kemocite stacks (`stacks × growth`).
pub fn hostile_kemocite_attack_multiplier_bonus(crew: &CrewConfiguration, stacks: u32) -> f64 {
    if stacks == 0 {
        return 0.0;
    }
    let growth = hostile_kemocite_growth_per_stack(crew);
    if growth <= 0.0 {
        return 0.0;
    }
    stacks as f64 * growth
}

/// Total [`AbilityEffect::HostileFinalDamageReduction`] from the hostile defender crew, clamped
/// to `[0, 1]`. The engine multiplies the player's outbound post-apex damage by `1 - total`.
pub fn hostile_final_damage_reduction_from_defender_crew(crew: &CrewConfiguration) -> f64 {
    let mut total = 0.0_f64;
    for s in &crew.seats {
        if let AbilityEffect::HostileFinalDamageReduction { fraction } = s.ability.effect {
            total += fraction.max(0.0);
        }
    }
    total.min(1.0)
}

/// True when the hostile defender crew carries **Isolytic Vulnerability** (only isolytic damage applies).
pub fn hostile_isolytic_vulnerability_active(crew: &CrewConfiguration) -> bool {
    crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileIsolyticVulnerability
        )
    })
}

/// True when the hostile defender crew carries **Inertial Diverters** (Standard Damage is negated,
/// while Infusion Damage ∄ and Isolytic Damage still apply).
pub fn hostile_negates_standard_damage_active(crew: &CrewConfiguration) -> bool {
    crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileNegatesStandardDamage
        )
    })
}

/// True when the hostile defender crew carries **Shield Sweep** (restores 100% of base shield HP
/// whenever the defender's shields are depleted).
pub fn hostile_shield_restore_on_deplete_active(crew: &CrewConfiguration) -> bool {
    crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileShieldRestoreOnDeplete
        )
    })
}

/// True when `officer_id` is assigned anywhere on the attacking ship (captain, bridge, or
/// below-decks), from either the resolved crew seats or the scenario roster ids.
fn attacker_has_officer_on_board(
    attacker_crew: &CrewConfiguration,
    attacker_roster_officer_ids: &[String],
    officer_id: &str,
) -> bool {
    attacker_roster_officer_ids
        .iter()
        .any(|o| o.eq_ignore_ascii_case(officer_id))
        || attacker_crew.seats.iter().any(|s| {
            s.officer_id
                .as_deref()
                .is_some_and(|o| o.eq_ignore_ascii_case(officer_id))
        })
}

/// The first **Bane of the Enemy** officer on the attacking ship, when the hostile defender crew
/// carries [`AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer`]. `None` leaves counter-fire
/// unchanged.
pub fn hostile_lethal_on_weapon_hit_officer(
    defender_crew: &CrewConfiguration,
    attacker_crew: &CrewConfiguration,
    attacker_roster_officer_ids: &[String],
) -> Option<&'static str> {
    defender_crew
        .seats
        .iter()
        .any(|s| {
            matches!(
                s.ability.effect,
                AbilityEffect::HostileLethalOnWeaponHitIfAttackerOfficer
            )
        })
        .then(|| {
            BANE_OF_THE_ENEMY_OFFICER_LCARS_IDS.into_iter().find(|id| {
                attacker_has_officer_on_board(attacker_crew, attacker_roster_officer_ids, id)
            })
        })
        .flatten()
}

/// True when the hostile defender crew carries **Thorn in My Side** and a forbidden officer
/// (Yuki, or Yuki/Tal) is assigned anywhere on the attacking ship (captain, bridge, or below-decks).
pub fn hostile_lethal_attacker_officer_instant_loss(
    defender_crew: &CrewConfiguration,
    attacker_crew: &CrewConfiguration,
    attacker_roster_officer_ids: &[String],
) -> bool {
    let has_officer =
        |id: &str| attacker_has_officer_on_board(attacker_crew, attacker_roster_officer_ids, id);
    for s in &defender_crew.seats {
        if let AbilityEffect::HostileLethalIfAttackerOfficer {
            forbid_yuki,
            forbid_tal,
        } = s.ability.effect
        {
            if (forbid_yuki && has_officer(YUKI_OFFICER_LCARS_ID))
                || (forbid_tal && has_officer(TAL_OFFICER_LCARS_ID))
            {
                return true;
            }
        }
    }
    false
}

/// Additive weapon-damage bonus fraction for a hostile's **Polaron Weapons ∃** from
/// [`AbilityEffect::HostilePolaronDamageBonus`]:
/// - *Known Weakness*: `+same_faction_bonus` when attacker hull design faction equals the
///   hostile's faction (Federation/Klingon/Romulan).
/// - *On Lookout*: `+non_counter_bonus` when attacker hull class does NOT counter the hostile's
///   hull class (`Battleship -> Explorer`, `Explorer -> Interceptor`, `Interceptor -> Battleship`).
pub fn hostile_polaron_damage_bonus_active(
    defender_crew: &CrewConfiguration,
    attacker_owner_faction: OpponentFactionTag,
    defender_faction: OpponentFactionTag,
    attacker_ship_type: ShipType,
    defender_ship_type: ShipType,
) -> f64 {
    let same_faction = matches!(
        defender_faction,
        OpponentFactionTag::Federation | OpponentFactionTag::Klingon | OpponentFactionTag::Romulan
    ) && attacker_owner_faction == defender_faction;
    let is_counter_ship = matches!(
        (attacker_ship_type, defender_ship_type),
        (ShipType::Battleship, ShipType::Explorer)
            | (ShipType::Explorer, ShipType::Interceptor)
            | (ShipType::Interceptor, ShipType::Battleship)
    );
    let mut bonus = 0.0_f64;
    for s in &defender_crew.seats {
        if let AbilityEffect::HostilePolaronDamageBonus {
            same_faction_bonus,
            non_counter_bonus,
        } = s.ability.effect
        {
            if same_faction && same_faction_bonus.is_finite() {
                bonus += same_faction_bonus.max(0.0);
            }
            if !is_counter_ship && non_counter_bonus.is_finite() {
                bonus += non_counter_bonus.max(0.0);
            }
        }
    }
    bonus
}

/// True when a faction-gated lethal-strike seat forbids this attacker hull from engaging.
///
/// Allow if `attacker_owner_faction` matches an allowed design faction **or** the ship id is
/// `uss_vengeance` when that exception is set. Missing / unknown faction fails the faction check
/// (instant loss) unless the Vengeance exception applies.
pub fn hostile_faction_gate_instant_loss(
    crew: &CrewConfiguration,
    attacker_owner_faction: OpponentFactionTag,
    attacker_ship_id: &str,
) -> bool {
    for s in &crew.seats {
        if let AbilityEffect::HostileLethalUnlessAttackerFaction {
            allow_federation,
            allow_klingon,
            allow_romulan,
            allow_uss_vengeance,
        } = s.ability.effect
        {
            let faction_ok = match attacker_owner_faction {
                OpponentFactionTag::Federation => allow_federation,
                OpponentFactionTag::Klingon => allow_klingon,
                OpponentFactionTag::Romulan => allow_romulan,
                _ => false,
            };
            let ship_ok =
                allow_uss_vengeance && attacker_ship_id.eq_ignore_ascii_case("uss_vengeance");
            if !faction_ok && !ship_ok {
                return true;
            }
        }
    }
    false
}

/// True when Strike Down (or similar) forces player shield mitigation to 0% for the fight.
pub fn hostile_attacker_shield_mitigation_zero_active(crew: &CrewConfiguration) -> bool {
    crew.seats.iter().any(|s| {
        matches!(
            s.ability.effect,
            AbilityEffect::HostileAttackerShieldMitigationZero
        )
    })
}

/// Dilithium Destabilization (or similar) combat-begin instant-kill chance from defender crew.
/// Returns `None` when no seat exists so callers can skip the RNG draw entirely.
pub fn hostile_lethal_combat_begin_chance(crew: &CrewConfiguration) -> Option<f64> {
    for s in &crew.seats {
        if let AbilityEffect::HostileLethalCombatBegin { chance } = s.ability.effect {
            return Some(chance.clamp(0.0, 1.0));
        }
    }
    None
}

/// Intraluminary (or similar) combat-begin self-morale duration from defender crew.
/// Returns `None` when no seat exists. When multiple seats exist, takes the max duration.
pub fn hostile_self_morale_duration(crew: &CrewConfiguration) -> Option<u32> {
    let mut best: Option<u32> = None;
    for s in &crew.seats {
        if let AbilityEffect::HostileSelfMorale { duration_rounds } = s.ability.effect {
            let d = duration_rounds.max(1);
            best = Some(best.map_or(d, |b| b.max(d)));
        }
    }
    best
}

/// Breen Energy-Dampening Field (or similar) shield-damage-routing regen fraction from
/// defender crew. Returns `None` when no routing seat exists; the fraction is of MAX shield
/// HP, restored at the start of each round. When multiple seats exist, takes the max.
pub fn hostile_shield_damage_routing_regen(crew: &CrewConfiguration) -> Option<f64> {
    let mut best: Option<f64> = None;
    for s in &crew.seats {
        if let AbilityEffect::HostileShieldDamageRouting { regen_max_fraction } = s.ability.effect {
            let f = regen_max_fraction.clamp(0.0, 1.0);
            best = Some(best.map_or(f, |b: f64| b.max(f)));
        }
    }
    best
}

/// Temporal Dreadnought full-pool regeneration that remains active for `attacker_ship_id`.
/// Returns `(restore_shields, restore_hull)`, combining multiple applicable seats. The U.S.S.
/// Relativity disables seats that name it as the counter; other ships leave them active.
pub fn hostile_full_regen_unless_attacker_ship(
    crew: &CrewConfiguration,
    attacker_ship_id: &str,
) -> Option<(bool, bool)> {
    // Scenario ingress accepts canonical slugs, upstream numeric ids, and normalized names; the
    // Combatant retains the caller's identifier. Recognize every supported Relativity form.
    let normalized_ship_id: String = attacker_ship_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let attacker_is_relativity =
        normalized_ship_id == "ussrelativity" || normalized_ship_id == "442815157";
    let mut restore_shields = false;
    let mut restore_hull = false;
    for s in &crew.seats {
        if let AbilityEffect::HostileFullRegenUnlessAttackerShip {
            restore_shields: seat_shields,
            restore_hull: seat_hull,
            allow_uss_relativity,
        } = s.ability.effect
        {
            if attacker_is_relativity && allow_uss_relativity {
                continue;
            }
            restore_shields |= seat_shields;
            restore_hull |= seat_hull;
        }
    }
    (restore_shields || restore_hull).then_some((restore_shields, restore_hull))
}

/// Attacker shield-bypass fraction that counts as a **designed counter** to a hostile's
/// shield-damage routing (Breen "Energy-Dampening Field"). Per the ability text the routing
/// "cannot be altered by officers, Forbidden Tech, etc.", so only [`CrewSeat::Ship`] rows whose
/// condition names the defender's hostile tags qualify (the hull ability built to counter this
/// exact hostile family, e.g. U.S.S. Vengeance Advanced Sabotage vs `breen_warship`); the seat's
/// full condition must also pass against `ctx`. Officer / forbidden-tech bypass seats never
/// qualify. Summed and clamped to `[0, 1]`.
pub fn shield_routing_counter_bypass_fraction(
    crew: &CrewConfiguration,
    ctx: &CombatContext,
) -> f64 {
    let mut total = 0.0_f64;
    for s in &crew.seats {
        if s.seat != CrewSeat::Ship {
            continue;
        }
        let AbilityEffect::ShieldMitigationBypassFraction(v) = s.ability.effect else {
            continue;
        };
        let Some(cond) = &s.ability.condition else {
            continue;
        };
        if condition_names_hostile_tags(cond) && cond.evaluate(ctx) {
            total += v.max(0.0);
        }
    }
    total.min(1.0)
}

/// True when the condition tree contains a positive [`AbilityCondition::DefenderHostileTagsAllPresent`]
/// gate (the signature of an ability designed against a specific hostile family). Does not
/// recurse through `Not` — a negated tag gate targets everything *except* that family.
fn condition_names_hostile_tags(cond: &AbilityCondition) -> bool {
    match cond {
        AbilityCondition::DefenderHostileTagsAllPresent { .. } => true,
        AbilityCondition::And(list) | AbilityCondition::Or(list) => {
            list.iter().any(condition_names_hostile_tags)
        }
        _ => false,
    }
}

/// Q Junior's Twist (or similar) engagement round limit from defender crew. Returns `None`
/// when no seat exists. When multiple seats exist, takes the strictest (minimum) limit.
pub fn hostile_engagement_round_limit(crew: &CrewConfiguration) -> Option<u32> {
    let mut best: Option<u32> = None;
    for s in &crew.seats {
        if let AbilityEffect::HostileEngagementRoundLimit { rounds } = s.ability.effect {
            let r = rounds.max(1);
            best = Some(best.map_or(r, |b| b.min(r)));
        }
    }
    best
}

/// Combat-begin Dilithium Destabilization roll. Returns `None` when the crew has no seat
/// (no RNG drawn). On `Some(true)`, the fight ends as an instant attacker loss.
pub fn roll_hostile_lethal_combat_begin(
    crew: &CrewConfiguration,
    rng: &mut crate::combat::rng::Rng,
) -> Option<bool> {
    let chance = hostile_lethal_combat_begin_chance(crew)?;
    Some(crate::combat::proc::roll_proc_chance_short_circuit(
        chance, rng,
    ))
}

/// Denticle Blade proc chance and gated weapon slot (1-based) from hostile defender crew.
pub fn hostile_denticle_blade_config(crew: &CrewConfiguration) -> Option<(f64, u32)> {
    for s in &crew.seats {
        if let AbilityEffect::HostileDenticleBladeHeavyArtillery {
            proc_chance,
            weapon_index_one_based,
        } = s.ability.effect
        {
            return Some((proc_chance.clamp(0.0, 1.0), weapon_index_one_based.max(1)));
        }
    }
    None
}

/// True when `weapon_index` (0-based) is the Denticle-gated heavy-artillery slot.
pub fn hostile_denticle_blade_gates_weapon(crew: &CrewConfiguration, weapon_index: usize) -> bool {
    hostile_denticle_blade_config(crew).is_some_and(|(_, idx)| weapon_index + 1 == idx as usize)
}

/// Combat-start Denticle Blade proc roll. Returns `None` when the crew has no Denticle seat.
pub fn roll_hostile_denticle_blade_at_combat_begin(
    crew: &CrewConfiguration,
    rng: &mut crate::combat::rng::Rng,
) -> Option<bool> {
    let (proc_chance, _) = hostile_denticle_blade_config(crew)?;
    Some(crate::combat::proc::roll_proc_chance_short_circuit(
        proc_chance,
        rng,
    ))
}

/// Round-end Kemocite stack tick. Skipped entirely while the hostile is burning (100% prevent).
pub fn hostile_kemocite_try_add_stack(
    crew: &CrewConfiguration,
    defender_burning: bool,
    stacks: &mut u32,
) {
    if defender_burning || hostile_kemocite_growth_per_stack(crew) <= 0.0 {
        return;
    }
    *stacks = stacks.saturating_add(1);
}

/// Hostile pierce/accuracy debuff from player ship hull abilities (Quv'Sompek, B'Rel).
pub fn hostile_counter_stat_debuff_from_crew(
    crew: &CrewConfiguration,
    ctx: &CombatContext,
) -> (f64, u32) {
    let mut reduction = 0.0_f64;
    let mut rounds = 0_u32;
    for s in &crew.seats {
        if let AbilityEffect::HostileCounterStatDebuff {
            reduction: r,
            duration_rounds: d,
        } = s.ability.effect
        {
            if s.ability
                .condition
                .as_ref()
                .is_some_and(|c| !c.evaluate(ctx))
            {
                continue;
            }
            reduction = reduction.max(r);
            rounds = rounds.max(d);
        }
    }
    (reduction.clamp(0.0, 0.95), rounds)
}

/// Sanctus-style per-round defender shield drain from player ship hull abilities at round start.
pub fn defender_shield_drain_per_round_from_crew(
    crew: &CrewConfiguration,
    ctx: &CombatContext,
) -> (f64, u32) {
    let mut fraction = 0.0_f64;
    let mut rounds = 0_u32;
    for s in &crew.seats {
        if s.ability.timing != TimingWindow::RoundStart {
            continue;
        }
        if let AbilityEffect::DefenderShieldDrainPerRound {
            fraction: f,
            duration_rounds: d,
        } = s.ability.effect
        {
            if s.ability
                .condition
                .as_ref()
                .is_some_and(|c| !c.evaluate(ctx))
            {
                continue;
            }
            fraction = fraction.max(f);
            rounds = rounds.max(d);
        }
    }
    (fraction.clamp(0.0, 0.95), rounds)
}

/// Largest configured round-start hyperthermic decay fraction before evaluating seat conditions.
pub fn hostile_hyperthermic_decay_fraction_from_defender_crew(crew: &CrewConfiguration) -> f64 {
    let mut fraction = 0.0_f64;
    for s in &crew.seats {
        if s.ability.timing != TimingWindow::RoundStart {
            continue;
        }
        if let AbilityEffect::HostileHyperthermicDecay { fraction: f } = s.ability.effect {
            fraction = fraction.max(f);
        }
    }
    fraction.max(0.0)
}

/// Sum of hostile mitigation-stat inflation factors from defender crew (Aggregation defense tiers).
pub fn hostile_defender_mitigation_additive_factor_from_defender_crew(
    crew: &CrewConfiguration,
) -> f64 {
    let mut factor = 0.0_f64;
    for s in &crew.seats {
        if let AbilityEffect::HostileDefenderMitigationMultiplier { additive_factor } =
            s.ability.effect
        {
            factor += additive_factor.max(0.0);
        }
    }
    factor.max(0.0)
}

/// Flat hostile apex barrier bonus from defender crew (Aggregation tier 82107).
pub fn hostile_apex_barrier_bonus_from_defender_crew(crew: &CrewConfiguration) -> f64 {
    let mut bonus = 0.0_f64;
    for s in &crew.seats {
        if let AbilityEffect::ApexBarrierBonus(v) = s.ability.effect {
            bonus += v.max(0.0);
        }
    }
    bonus.max(0.0)
}

/// Flat hostile apex shred bonus from defender crew (Academy Interceptor Apex Offense).
pub fn hostile_apex_shred_bonus_from_defender_crew(crew: &CrewConfiguration) -> f64 {
    let mut bonus = 0.0_f64;
    for s in &crew.seats {
        if let AbilityEffect::ApexShredBonus(v) = s.ability.effect {
            bonus += v.max(0.0);
        }
    }
    bonus.max(0.0)
}

/// Player apex barrier bonus from attacker crew seats (officer / ship hull / research
/// `ApexBarrierBonus`) whose condition holds this round. Apex Barrier is a defensive stat:
/// it raises the barrier term of the counter-fire apex damage factor
/// (`compute_apex_damage_factor(defender_shred, attacker_barrier)`), reducing incoming
/// counter damage. It never applies to the player's own outbound fire.
pub fn attacker_apex_barrier_bonus_active(crew: &CrewConfiguration, ctx: &CombatContext) -> f64 {
    let mut bonus = 0.0_f64;
    for s in &crew.seats {
        if let AbilityEffect::ApexBarrierBonus(v) = s.ability.effect {
            if s.ability
                .condition
                .as_ref()
                .is_some_and(|c| !c.evaluate(ctx))
            {
                continue;
            }
            bonus += v.max(0.0);
        }
    }
    bonus.max(0.0)
}

/// Flat hostile crit-damage floor bonus from defender crew (Aggregation offense bundles).
pub fn hostile_crit_damage_floor_bonus_from_defender_crew(crew: &CrewConfiguration) -> f64 {
    let mut bonus = 0.0_f64;
    for s in &crew.seats {
        if let AbilityEffect::HostileCritDamageFloorBonus(v) = s.ability.effect {
            bonus += v.max(0.0);
        }
    }
    bonus.max(0.0)
}

/// Intrepid-style defensive bonus vs hostiles (mitigation + dodge proxy).
pub fn sum_hostile_engagement_defensive_bonus(effects: &[ActiveAbilityEffect]) -> f64 {
    effects
        .iter()
        .filter_map(|e| match e.effect {
            AbilityEffect::HostileEngagementDefensiveBonus(v) => Some(v),
            _ => None,
        })
        .sum()
}

/// Hegh'ta "Open the Wound": per-hit crit-chance increment applied while the opponent is hull
/// breached. Summed across effects so multiple sources (rare) stack additively.
pub(crate) fn sum_breach_cumulative_crit_chance_per_hit(crew: &CrewConfiguration) -> f64 {
    seats_active_at(crew, TimingWindow::AttackPhase)
        .filter_map(|seat| match seat.ability.effect {
            AbilityEffect::BreachCumulativeCritChancePerHit(v) => Some(v),
            _ => None,
        })
        .sum()
}

/// Rotarran "Bird of Prey": per-crit crit-damage increment applied while the opponent is hull
/// breached. Summed across effects so multiple sources (rare) stack additively.
pub(crate) fn sum_breach_cumulative_crit_damage_per_crit(crew: &CrewConfiguration) -> f64 {
    seats_active_at(crew, TimingWindow::AttackPhase)
        .filter_map(|seat| match seat.ability.effect {
            AbilityEffect::BreachCumulativeCritDamagePerCrit(v) => Some(v),
            _ => None,
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── helpers ──

    fn ctx_default() -> CombatContext {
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
            attacker_ship_type: ShipType::Battleship,
            attacker_ship_id: std::sync::Arc::from(""),
            defender_is_npc_hostile: true,
            defender_is_player_ship: false,
            attacker_tal_assigned_captain_or_bridge: false,
            defender_hostile_tag_mask: 0,
            engagement_enemy_types: std::sync::Arc::new(EnemyTypes::default()),
            combat_battle_type_id: None,
            defender_level: None,
            combat_game_context: CombatGameContext::OpenSpace,
            attacker_is_defending: false,
            attacker_at_station: false,
        }
    }

    fn make_ability(
        name: &str,
        class: AbilityClass,
        timing: TimingWindow,
        effect: AbilityEffect,
    ) -> Ability {
        Ability {
            weapon_scope: Default::default(),
            name: name.to_string(),
            class,
            timing,
            boostable: true,
            effect,
            condition: None,
        }
    }

    fn make_seat(seat: CrewSeat, ability: Ability, officer_id: Option<&str>) -> CrewSeatContext {
        CrewSeatContext {
            seat,
            ability,
            boosted: false,
            officer_id: officer_id.map(|s| s.to_string()),
            contribution_batch: NO_EXPLICIT_CONTRIBUTION_BATCH,
        }
    }

    // ── can_activate_in_seat ──

    #[test]
    fn captain_activates_in_captain_seat() {
        let ab = make_ability(
            "test",
            AbilityClass::CaptainManeuver,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let seat = make_seat(CrewSeat::Captain, ab, None);
        assert!(can_activate_in_seat(&seat));
    }

    #[test]
    fn bridge_ability_activates_in_bridge_seat() {
        let ab = make_ability(
            "test",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let seat = make_seat(CrewSeat::Bridge, ab, None);
        assert!(can_activate_in_seat(&seat));
    }

    #[test]
    fn below_deck_activates_in_below_deck_seat() {
        let ab = make_ability(
            "test",
            AbilityClass::BelowDeck,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let seat = make_seat(CrewSeat::BelowDeck, ab, None);
        assert!(can_activate_in_seat(&seat));
    }

    #[test]
    fn captain_does_not_activate_in_bridge_seat() {
        let ab = make_ability(
            "test",
            AbilityClass::CaptainManeuver,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let seat = make_seat(CrewSeat::Bridge, ab, None);
        assert!(!can_activate_in_seat(&seat));
    }

    #[test]
    fn boosted_non_boostable_is_filtered_out() {
        let ab = Ability {
            boostable: false,
            ..make_ability(
                "test",
                AbilityClass::BridgeAbility,
                TimingWindow::CombatBegin,
                AbilityEffect::AttackMultiplier(0.1),
            )
        };
        let mut seat = make_seat(CrewSeat::Bridge, ab, None);
        seat.boosted = true;
        assert!(!can_activate_in_seat(&seat));
    }

    #[test]
    fn boosted_boostable_is_allowed() {
        let ab = make_ability(
            "test",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let mut seat = make_seat(CrewSeat::Bridge, ab, None);
        seat.boosted = true;
        assert!(can_activate_in_seat(&seat));
    }

    #[test]
    fn ship_ability_activates_in_ship_seat() {
        let ab = make_ability(
            "test",
            AbilityClass::ShipAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let seat = make_seat(CrewSeat::Ship, ab, None);
        assert!(can_activate_in_seat(&seat));
    }

    // ── active_effects_for_timing ──

    #[test]
    fn active_effects_filters_by_timing() {
        let ab1 = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let ab2 = make_ability(
            "b",
            AbilityClass::BridgeAbility,
            TimingWindow::RoundStart,
            AbilityEffect::PierceBonus(0.05),
        );
        let crew = CrewConfiguration {
            seats: vec![
                make_seat(CrewSeat::Bridge, ab1, None),
                make_seat(CrewSeat::Bridge, ab2, None),
            ],
        };
        let effects = active_effects_for_timing(&crew, TimingWindow::CombatBegin);
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].ability_name, "a");
    }

    #[test]
    fn active_effects_returns_empty_when_no_match() {
        let ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let crew = CrewConfiguration {
            seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
        };
        let effects = active_effects_for_timing(&crew, TimingWindow::RoundEnd);
        assert!(effects.is_empty());
    }

    #[test]
    fn active_effects_respects_seat_activation_rules() {
        let ab_captain = make_ability(
            "cap",
            AbilityClass::CaptainManeuver,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let crew = CrewConfiguration {
            seats: vec![make_seat(CrewSeat::Bridge, ab_captain, None)], // wrong seat
        };
        let effects = active_effects_for_timing(&crew, TimingWindow::CombatBegin);
        assert!(effects.is_empty());
    }

    // ── filter_effects_by_condition ──

    #[test]
    fn borrowed_filter_reuses_all_passing_rows_and_empty_input() {
        let mut effect = ActiveAbilityEffect {
            ability_name: "borrowed".into(),
            ability_class: AbilityClass::BridgeAbility,
            officer_id: Some("source".into()),
            effect: AbilityEffect::AttackMultiplier(0.25),
            boosted: false,
            condition: None,
            weapon_scope: WeaponTypeScope::All,
        };
        let ctx = ctx_default();
        assert!(matches!(
            filter_effects_by_condition_borrowed(&[], &ctx),
            Cow::Borrowed(_)
        ));
        for condition in [None, Some(AbilityCondition::LiteralBool(true))] {
            effect.condition = condition;
            let rows = [effect.clone()];
            let filtered = filter_effects_by_condition_borrowed(&rows, &ctx);
            assert!(matches!(filtered, Cow::Borrowed(_)));
            assert_eq!(filtered.as_ptr(), rows.as_ptr());
            assert_eq!(filtered.as_ref(), filter_effects_by_condition(&rows, &ctx));
        }
    }

    #[test]
    fn borrowed_filter_matches_owned_for_every_rejection_position_and_context() {
        for mask in 0u32..32 {
            let rows: Vec<_> = (0..5)
                .map(|index| ActiveAbilityEffect {
                    ability_name: format!("row_{index}"),
                    ability_class: AbilityClass::BridgeAbility,
                    officer_id: Some(format!("source_{index}")),
                    effect: AbilityEffect::AttackMultiplier(index as f64 * 0.125),
                    boosted: index % 2 == 0,
                    condition: Some(AbilityCondition::And(vec![
                        AbilityCondition::LiteralBool(mask & (1 << index) != 0),
                        AbilityCondition::Or(vec![
                            AbilityCondition::MoraleActive,
                            AbilityCondition::RoundRange { min: 2, max: 3 },
                        ]),
                    ])),
                    weapon_scope: WeaponTypeScope::All,
                })
                .collect();
            for round_index in 1..=4 {
                for morale in [false, true] {
                    let mut ctx = ctx_default();
                    ctx.round_index = round_index;
                    ctx.attacker_morale_active = morale;
                    let expected = filter_effects_by_condition(&rows, &ctx);
                    let actual = filter_effects_by_condition_borrowed(&rows, &ctx);
                    assert_eq!(actual.as_ref(), expected);
                    assert_eq!(
                        matches!(actual, Cow::Borrowed(_)),
                        expected.len() == rows.len()
                    );
                }
            }
        }
    }

    #[test]
    fn borrowed_filter_preserves_duplicate_rows_and_nonfinite_effect_values() {
        let row = ActiveAbilityEffect {
            ability_name: "duplicate".into(),
            ability_class: AbilityClass::BridgeAbility,
            officer_id: None,
            effect: AbilityEffect::AttackMultiplier(f64::NAN),
            boosted: false,
            condition: None,
            weapon_scope: WeaponTypeScope::All,
        };
        let mut rejected = row.clone();
        rejected.condition = Some(AbilityCondition::StatBelow {
            stat: "hull_hp".into(),
            threshold_pct: f64::NAN,
        });
        let rows = [row.clone(), rejected, row];
        let ctx = ctx_default();
        let actual = filter_effects_by_condition_borrowed(&rows, &ctx);
        let expected = filter_effects_by_condition(&rows, &ctx);
        assert!(matches!(actual, Cow::Owned(_)));
        assert_eq!(actual.len(), expected.len());
        assert_eq!(actual.len(), 2);
        for (actual, expected) in actual.iter().zip(&expected) {
            assert_eq!(actual.ability_name, expected.ability_name);
            let AbilityEffect::AttackMultiplier(actual) = actual.effect else {
                panic!("effect changed");
            };
            let AbilityEffect::AttackMultiplier(expected) = expected.effect else {
                panic!("effect changed");
            };
            assert_eq!(actual.to_bits(), expected.to_bits());
        }
    }

    #[test]
    fn filter_no_condition_always_passes() {
        let ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let filtered = filter_effects_by_condition(&effects, &ctx_default());
        assert_eq!(filtered.len(), 1);
    }

    #[test]
    fn filter_literal_true_passes() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::LiteralBool(true));
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let filtered = filter_effects_by_condition(&effects, &ctx_default());
        assert_eq!(filtered.len(), 1);
    }

    #[test]
    fn filter_literal_false_filters_out() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::LiteralBool(false));
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let filtered = filter_effects_by_condition(&effects, &ctx_default());
        assert!(filtered.is_empty());
    }

    #[test]
    fn filter_morale_active_gates_when_morale_off() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::RoundStart,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::MoraleActive);
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::RoundStart,
        );
        let ctx = ctx_default(); // morale_active = false
        let filtered = filter_effects_by_condition(&effects, &ctx);
        assert!(filtered.is_empty());
    }

    #[test]
    fn filter_morale_active_passes_when_morale_on() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::RoundStart,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::MoraleActive);
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::RoundStart,
        );
        let mut ctx = ctx_default();
        ctx.attacker_morale_active = true;
        let filtered = filter_effects_by_condition(&effects, &ctx);
        assert_eq!(filtered.len(), 1);
    }

    #[test]
    fn filter_defender_burning_gates_correctly() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::DefenderBurning);
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        // off
        assert!(filter_effects_by_condition(&effects, &ctx_default()).is_empty());
        // on
        let mut ctx = ctx_default();
        ctx.defender_burning_active = true;
        assert_eq!(filter_effects_by_condition(&effects, &ctx).len(), 1);
    }

    #[test]
    fn filter_defender_hull_breach_gates_correctly() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::DefenderHullBreach);
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let mut ctx = ctx_default();
        ctx.defender_hull_breach_active = true;
        assert_eq!(filter_effects_by_condition(&effects, &ctx).len(), 1);
    }

    #[test]
    fn filter_defender_assimilated_gates_correctly() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::DefenderAssimilated);
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let mut ctx = ctx_default();
        ctx.defender_assimilated_active = true;
        assert_eq!(filter_effects_by_condition(&effects, &ctx).len(), 1);
    }

    #[test]
    fn filter_attacker_burning_gates_correctly() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::AttackerBurning);
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let mut ctx = ctx_default();
        ctx.attacker_burning_active = true;
        assert_eq!(filter_effects_by_condition(&effects, &ctx).len(), 1);
    }

    #[test]
    fn filter_attacker_hull_breach_gates_correctly() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::AttackerHullBreach);
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let mut ctx = ctx_default();
        ctx.attacker_hull_breach_active = true;
        assert_eq!(filter_effects_by_condition(&effects, &ctx).len(), 1);
    }

    #[test]
    fn filter_round_range_inside_passes() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::RoundRange { min: 1, max: 5 });
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let mut ctx = ctx_default();
        ctx.round_index = 3;
        assert_eq!(filter_effects_by_condition(&effects, &ctx).len(), 1);
    }

    #[test]
    fn filter_round_range_outside_filters_out() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::RoundRange { min: 1, max: 5 });
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let mut ctx = ctx_default();
        ctx.round_index = 6;
        assert!(filter_effects_by_condition(&effects, &ctx).is_empty());
    }

    #[test]
    fn filter_defender_faction_is_matches() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::DefenderFactionIs(
            OpponentFactionTag::Klingon,
        ));
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let mut ctx = ctx_default();
        ctx.defender_faction = OpponentFactionTag::Klingon;
        assert_eq!(filter_effects_by_condition(&effects, &ctx).len(), 1);
    }

    #[test]
    fn filter_defender_faction_is_mismatch_filters_out() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::DefenderFactionIs(
            OpponentFactionTag::Klingon,
        ));
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        assert!(filter_effects_by_condition(&effects, &ctx_default()).is_empty());
    }

    #[test]
    fn filter_defender_ship_type_is_matches() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::DefenderShipTypeIs(ShipType::Explorer));
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let mut ctx = ctx_default();
        ctx.defender_ship_type = ShipType::Explorer;
        assert_eq!(filter_effects_by_condition(&effects, &ctx).len(), 1);
    }

    #[test]
    fn filter_and_combines_conditions() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::And(vec![
            AbilityCondition::LiteralBool(true),
            AbilityCondition::LiteralBool(true),
        ]));
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        assert_eq!(
            filter_effects_by_condition(&effects, &ctx_default()).len(),
            1
        );
    }

    #[test]
    fn filter_and_fails_when_one_is_false() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::And(vec![
            AbilityCondition::LiteralBool(true),
            AbilityCondition::LiteralBool(false),
        ]));
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        assert!(filter_effects_by_condition(&effects, &ctx_default()).is_empty());
    }

    #[test]
    fn filter_or_passes_when_one_is_true() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::Or(vec![
            AbilityCondition::LiteralBool(false),
            AbilityCondition::LiteralBool(true),
        ]));
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        assert_eq!(
            filter_effects_by_condition(&effects, &ctx_default()).len(),
            1
        );
    }

    #[test]
    fn filter_not_inverts_condition() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::Not(Box::new(
            AbilityCondition::LiteralBool(false),
        )));
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        assert_eq!(
            filter_effects_by_condition(&effects, &ctx_default()).len(),
            1
        );
    }

    #[test]
    fn filter_defender_is_npc_hostile_gates() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::DefenderIsNpcHostile);
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        // default ctx has defender_is_npc_hostile = true
        assert_eq!(
            filter_effects_by_condition(&effects, &ctx_default()).len(),
            1
        );
        let mut ctx = ctx_default();
        ctx.defender_is_npc_hostile = false;
        assert!(filter_effects_by_condition(&effects, &ctx).is_empty());
    }

    #[test]
    fn filter_defender_is_player_ship_gates() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::DefenderIsPlayerShip);
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let mut ctx = ctx_default();
        ctx.defender_is_player_ship = true;
        assert_eq!(filter_effects_by_condition(&effects, &ctx).len(), 1);
    }

    #[test]
    fn filter_attacker_officer_tal_not_on_bridge_gates() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::AttackerOfficerTalNotOnBridge);
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        // default: tal not on bridge → true
        assert_eq!(
            filter_effects_by_condition(&effects, &ctx_default()).len(),
            1
        );
        let mut ctx = ctx_default();
        ctx.attacker_tal_assigned_captain_or_bridge = true;
        assert!(filter_effects_by_condition(&effects, &ctx).is_empty());
    }

    #[test]
    fn filter_stat_below_hull_pct_passes_when_below() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::StatBelow {
            stat: "hull_hp".to_string(),
            threshold_pct: 0.5,
        });
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        let mut ctx = ctx_default();
        ctx.defender_hull_pct = 0.3;
        assert_eq!(filter_effects_by_condition(&effects, &ctx).len(), 1);
    }

    #[test]
    fn filter_stat_below_hull_pct_fails_when_above() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::StatBelow {
            stat: "hull_hp".to_string(),
            threshold_pct: 0.5,
        });
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        assert!(filter_effects_by_condition(&effects, &ctx_default()).is_empty());
        // 1.0 > 0.5
    }

    #[test]
    fn filter_stat_above_shield_pct_passes_when_above() {
        let mut ab = make_ability(
            "a",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        ab.condition = Some(AbilityCondition::StatAbove {
            stat: "shield_hp".to_string(),
            threshold_pct: 0.7,
        });
        let effects = active_effects_for_timing(
            &CrewConfiguration {
                seats: vec![make_seat(CrewSeat::Bridge, ab, None)],
            },
            TimingWindow::CombatBegin,
        );
        assert_eq!(
            filter_effects_by_condition(&effects, &ctx_default()).len(),
            1
        ); // 1.0 > 0.7
    }

    // ── apply_duplicate_officer_policy ──

    #[test]
    fn duplicate_policy_empty_crew_returns_empty() {
        let crew = CrewConfiguration { seats: vec![] };
        let result = apply_duplicate_officer_policy(&crew);
        assert!(result.seats.is_empty());
    }

    #[test]
    fn duplicate_policy_no_duplicates_preserves_all() {
        let ab = make_ability(
            "test",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let crew = CrewConfiguration {
            seats: vec![
                make_seat(CrewSeat::Bridge, ab.clone(), Some("officer_a")),
                make_seat(CrewSeat::Bridge, ab.clone(), Some("officer_b")),
            ],
        };
        let result = apply_duplicate_officer_policy(&crew);
        assert_eq!(result.seats.len(), 2);
    }

    #[test]
    fn duplicate_policy_removes_later_group_with_same_officer() {
        let ab = make_ability(
            "test",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let crew = CrewConfiguration {
            seats: vec![
                // First officer "dup" (group 1)
                make_seat(CrewSeat::Bridge, ab.clone(), Some("dup")),
                // Different officer (group 2)
                make_seat(CrewSeat::Bridge, ab.clone(), Some("other")),
                // Same "dup" officer again (group 3) — should be dropped
                make_seat(CrewSeat::Bridge, ab.clone(), Some("dup")),
            ],
        };
        let result = apply_duplicate_officer_policy(&crew);
        assert_eq!(
            result.seats.len(),
            2,
            "third seat with duplicate 'dup' should be dropped"
        );
        assert_eq!(result.seats[0].officer_id.as_deref(), Some("dup"));
        assert_eq!(result.seats[1].officer_id.as_deref(), Some("other"));
    }

    #[test]
    fn duplicate_policy_none_officer_id_always_included() {
        let ab = make_ability(
            "test",
            AbilityClass::BridgeAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let crew = CrewConfiguration {
            seats: vec![
                make_seat(CrewSeat::Bridge, ab.clone(), None),
                make_seat(CrewSeat::Bridge, ab.clone(), None),
            ],
        };
        let result = apply_duplicate_officer_policy(&crew);
        assert_eq!(result.seats.len(), 2);
    }

    // ── attacker_crew_tal_assigned_captain_or_bridge ──

    #[test]
    fn tal_on_captain_is_detected() {
        let ab = make_ability(
            "tal_ability",
            AbilityClass::CaptainManeuver,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let crew = CrewConfiguration {
            seats: vec![make_seat(CrewSeat::Captain, ab, Some(TAL_OFFICER_LCARS_ID))],
        };
        assert!(attacker_crew_tal_assigned_captain_or_bridge(&crew));
    }

    #[test]
    fn tal_on_below_deck_is_not_detected() {
        let ab = make_ability(
            "tal_ability",
            AbilityClass::BelowDeck,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::BelowDeck,
                ab,
                Some(TAL_OFFICER_LCARS_ID),
            )],
        };
        assert!(!attacker_crew_tal_assigned_captain_or_bridge(&crew));
    }

    #[test]
    fn no_tal_returns_false() {
        let ab = make_ability(
            "test",
            AbilityClass::CaptainManeuver,
            TimingWindow::CombatBegin,
            AbilityEffect::AttackMultiplier(0.1),
        );
        let crew = CrewConfiguration {
            seats: vec![make_seat(CrewSeat::Captain, ab, Some("other_officer"))],
        };
        assert!(!attacker_crew_tal_assigned_captain_or_bridge(&crew));
    }

    // ── sum_mitigation_additive ──

    #[test]
    fn sum_mitigation_additive_sums_values() {
        let effects = vec![
            ActiveAbilityEffect {
                ability_class: AbilityClass::BridgeAbility,
                weapon_scope: Default::default(),
                ability_name: "a".into(),
                officer_id: None,
                effect: AbilityEffect::MitigationAdditive(0.1),
                boosted: false,
                condition: None,
            },
            ActiveAbilityEffect {
                ability_class: AbilityClass::BridgeAbility,
                weapon_scope: Default::default(),
                ability_name: "b".into(),
                officer_id: None,
                effect: AbilityEffect::MitigationAdditive(0.05),
                boosted: false,
                condition: None,
            },
        ];
        assert!((sum_mitigation_additive(&effects) - 0.15).abs() < 1e-12);
    }

    #[test]
    fn sum_mitigation_additive_ignores_non_mitigation_effects() {
        let effects = vec![
            ActiveAbilityEffect {
                ability_class: AbilityClass::BridgeAbility,
                weapon_scope: Default::default(),
                ability_name: "a".into(),
                officer_id: None,
                effect: AbilityEffect::AttackMultiplier(0.1),
                boosted: false,
                condition: None,
            },
            ActiveAbilityEffect {
                ability_class: AbilityClass::BridgeAbility,
                weapon_scope: Default::default(),
                ability_name: "b".into(),
                officer_id: None,
                effect: AbilityEffect::MitigationAdditive(0.05),
                boosted: false,
                condition: None,
            },
        ];
        assert!((sum_mitigation_additive(&effects) - 0.05).abs() < 1e-12);
    }

    // ── hostile_crit_damage_reduction_active_at_round ──

    fn cdr_ability(reduction: f64, duration_rounds: u32) -> Ability {
        make_ability(
            "cdr",
            AbilityClass::ShipAbility,
            TimingWindow::CombatBegin,
            AbilityEffect::HostileCritDamageReduction {
                reduction,
                duration_rounds,
                additive_percentage_points: false,
                stacks: false,
            },
        )
    }

    fn xindi_crit_debuff_ability(reduction: f64, stacks: bool) -> Ability {
        make_ability(
            "xindi",
            AbilityClass::ShipAbility,
            TimingWindow::RoundStart,
            AbilityEffect::HostileCritDamageReduction {
                reduction,
                duration_rounds: 2,
                additive_percentage_points: true,
                stacks,
            },
        )
    }

    #[test]
    fn hostile_crit_reduction_sums_active_seats_within_window() {
        // Both seats active for round 1: result is the sum 0.05 + 0.08 = 0.13.
        let crew = CrewConfiguration {
            seats: vec![
                make_seat(CrewSeat::Ship, cdr_ability(0.05, 3), None),
                make_seat(CrewSeat::Ship, cdr_ability(0.08, 5), None),
            ],
        };
        let r = hostile_crit_damage_reduction_active_at_round(&crew, &ctx_default(), 1);
        assert!(
            (r.multiplicative_fraction - 0.13).abs() < 1e-12,
            "expected 0.13, got {}",
            r.multiplicative_fraction
        );
    }

    #[test]
    fn hostile_crit_reduction_skips_seats_outside_duration_window() {
        // Seat A expires after round 2; at round 3 only seat B (full fight) contributes.
        let crew = CrewConfiguration {
            seats: vec![
                make_seat(CrewSeat::Ship, cdr_ability(0.05, 2), None),
                make_seat(CrewSeat::Ship, cdr_ability(0.08, 99), None),
            ],
        };
        let r_round_1 = hostile_crit_damage_reduction_active_at_round(&crew, &ctx_default(), 1);
        let r_round_3 = hostile_crit_damage_reduction_active_at_round(&crew, &ctx_default(), 3);
        assert!((r_round_1.multiplicative_fraction - 0.13).abs() < 1e-12);
        assert!((r_round_3.multiplicative_fraction - 0.08).abs() < 1e-12);
    }

    #[test]
    fn hostile_crit_reduction_respects_condition_gating() {
        let mut ab = cdr_ability(0.05, 3);
        ab.condition = Some(AbilityCondition::LiteralBool(false));
        let crew = CrewConfiguration {
            seats: vec![make_seat(CrewSeat::Ship, ab, None)],
        };
        let r = hostile_crit_damage_reduction_active_at_round(&crew, &ctx_default(), 1);
        assert!(r.additive_points.abs() < 1e-12 && r.multiplicative_fraction.abs() < 1e-12);
    }

    #[test]
    fn hostile_crit_reduction_clamps_sum_to_ceiling() {
        // Three seats summing to 1.10; result clamps at the documented 0.95 ceiling.
        let crew = CrewConfiguration {
            seats: vec![
                make_seat(CrewSeat::Ship, cdr_ability(0.5, 99), None),
                make_seat(CrewSeat::Ship, cdr_ability(0.4, 99), None),
                make_seat(CrewSeat::Ship, cdr_ability(0.2, 99), None),
            ],
        };
        let r = hostile_crit_damage_reduction_active_at_round(&crew, &ctx_default(), 1);
        assert!(
            (r.multiplicative_fraction - 0.95).abs() < 1e-12,
            "expected 0.95, got {}",
            r.multiplicative_fraction
        );
    }

    #[test]
    fn hostile_crit_reduction_round_start_stacks_within_duration_window() {
        let crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Ship,
                xindi_crit_debuff_ability(5.0, true),
                None,
            )],
        };
        let r1 = hostile_crit_damage_reduction_active_at_round(&crew, &ctx_default(), 1);
        let r2 = hostile_crit_damage_reduction_active_at_round(&crew, &ctx_default(), 2);
        let r3 = hostile_crit_damage_reduction_active_at_round(&crew, &ctx_default(), 3);
        assert!((r1.additive_points - 5.0).abs() < 1e-12);
        assert!((r2.additive_points - 10.0).abs() < 1e-12);
        assert!((r3.additive_points - 10.0).abs() < 1e-12);
    }

    #[test]
    fn hostile_crit_reduction_round_start_non_stacking_is_single_copy() {
        let crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Ship,
                xindi_crit_debuff_ability(25.0, false),
                None,
            )],
        };
        let r2 = hostile_crit_damage_reduction_active_at_round(&crew, &ctx_default(), 2);
        assert!((r2.additive_points - 25.0).abs() < 1e-12);
    }

    #[test]
    fn hostile_kemocite_stacks_when_not_burning_and_skips_when_burning() {
        let crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Ship,
                make_ability(
                    "3981152012",
                    AbilityClass::ShipAbility,
                    TimingWindow::RoundEnd,
                    AbilityEffect::HostileKemociteWeaponry {
                        growth_per_stack: 0.3,
                    },
                ),
                None,
            )],
        };
        let mut stacks = 0_u32;
        hostile_kemocite_try_add_stack(&crew, false, &mut stacks);
        hostile_kemocite_try_add_stack(&crew, false, &mut stacks);
        assert_eq!(stacks, 2);
        hostile_kemocite_try_add_stack(&crew, true, &mut stacks);
        assert_eq!(stacks, 2);
        assert!((hostile_kemocite_attack_multiplier_bonus(&crew, stacks) - 0.6).abs() < 1e-12);
    }

    #[test]
    fn hostile_lethal_no_mercy_skips_when_defender_assimilated() {
        let crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Ship,
                make_ability(
                    "no_mercy",
                    AbilityClass::ShipAbility,
                    TimingWindow::RoundEnd,
                    AbilityEffect::HostileLethalEndOfRound {
                        round_interval: 8,
                        shots: 1,
                        prevent_when_defender_assimilated: true,
                        prevent_when_cutting_beam_suppressed: false,
                    },
                ),
                None,
            )],
        };
        let mut ctx = ctx_default();
        assert_eq!(
            hostile_lethal_end_of_round_hull_damage(&crew, &ctx, 8, 1000.0, 0.0, 500.0),
            1000.0
        );
        ctx.defender_assimilated_active = true;
        assert_eq!(
            hostile_lethal_end_of_round_hull_damage(&crew, &ctx, 8, 1000.0, 0.0, 500.0),
            0.0
        );
    }

    #[test]
    fn hostile_lethal_combat_begin_chance_and_roll_skip_when_absent() {
        let empty = CrewConfiguration { seats: vec![] };
        assert!(hostile_lethal_combat_begin_chance(&empty).is_none());
        let mut rng = crate::combat::rng::Rng::new(1);
        assert!(roll_hostile_lethal_combat_begin(&empty, &mut rng).is_none());

        let crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Ship,
                make_ability(
                    "dilithium",
                    AbilityClass::ShipAbility,
                    TimingWindow::CombatBegin,
                    AbilityEffect::HostileLethalCombatBegin { chance: 0.3 },
                ),
                None,
            )],
        };
        assert_eq!(hostile_lethal_combat_begin_chance(&crew), Some(0.3));
        // 0% short-circuits to false without depending on seed.
        let zero = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Ship,
                make_ability(
                    "dilithium0",
                    AbilityClass::ShipAbility,
                    TimingWindow::CombatBegin,
                    AbilityEffect::HostileLethalCombatBegin { chance: 0.0 },
                ),
                None,
            )],
        };
        assert_eq!(
            roll_hostile_lethal_combat_begin(&zero, &mut rng),
            Some(false)
        );
    }

    #[test]
    fn hostile_denticle_blade_config_reads_first_seat() {
        let crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Ship,
                make_ability(
                    "141924765",
                    AbilityClass::ShipAbility,
                    TimingWindow::CombatBegin,
                    AbilityEffect::HostileDenticleBladeHeavyArtillery {
                        proc_chance: 0.3,
                        weapon_index_one_based: 5,
                    },
                ),
                None,
            )],
        };
        assert_eq!(hostile_denticle_blade_config(&crew), Some((0.3, 5)));
        assert!(hostile_denticle_blade_gates_weapon(&crew, 4));
        assert!(!hostile_denticle_blade_gates_weapon(&crew, 3));
    }

    #[test]
    fn hostile_lethal_end_of_round_fires_on_interval() {
        let crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Ship,
                make_ability(
                    "no_mercy",
                    AbilityClass::ShipAbility,
                    TimingWindow::RoundEnd,
                    AbilityEffect::HostileLethalEndOfRound {
                        round_interval: 8,
                        shots: 1,
                        prevent_when_defender_assimilated: false,
                        prevent_when_cutting_beam_suppressed: false,
                    },
                ),
                None,
            )],
        };
        let ctx = ctx_default();
        assert_eq!(
            hostile_lethal_end_of_round_hull_damage(&crew, &ctx, 7, 1000.0, 0.0, 500.0),
            0.0
        );
        assert_eq!(
            hostile_lethal_end_of_round_hull_damage(&crew, &ctx, 8, 1000.0, 200.0, 500.0),
            800.0
        );
    }

    #[test]
    fn hostile_lethal_end_of_round_skips_when_defender_destroyed() {
        // The interval round is also the round the attacker killed the hostile: the beam must not
        // fire, or the win is recorded as a mutual-death loss.
        let crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Ship,
                make_ability(
                    "energy_focused_beam",
                    AbilityClass::ShipAbility,
                    TimingWindow::RoundEnd,
                    AbilityEffect::HostileLethalEndOfRound {
                        round_interval: 8,
                        shots: 1,
                        prevent_when_defender_assimilated: false,
                        prevent_when_cutting_beam_suppressed: false,
                    },
                ),
                None,
            )],
        };
        let ctx = ctx_default();
        assert_eq!(
            hostile_lethal_end_of_round_hull_damage(&crew, &ctx, 8, 1000.0, 0.0, 0.0),
            0.0
        );
        // A hostile that survived the same round still fires.
        assert_eq!(
            hostile_lethal_end_of_round_hull_damage(&crew, &ctx, 8, 1000.0, 0.0, 0.5),
            1000.0
        );
    }

    #[test]
    fn hostile_crit_reduction_zero_duration_seat_is_inactive() {
        // A seat with duration_rounds: 0 never activates (matches round_in_inclusive_first_n contract).
        let crew = CrewConfiguration {
            seats: vec![make_seat(CrewSeat::Ship, cdr_ability(0.5, 0), None)],
        };
        let r = hostile_crit_damage_reduction_active_at_round(&crew, &ctx_default(), 1);
        assert!(r.additive_points.abs() < 1e-12 && r.multiplicative_fraction.abs() < 1e-12);
    }

    // ── effectiveness scaling of full-factor effects (bonus part only) ──

    #[test]
    fn bridge_effectiveness_scales_crit_damage_bonus_not_base() {
        // ×1.20 crit damage (+20% bonus) with +40% effectiveness → ×1.28, not 1.2 × 1.4 = ×1.68.
        let mut effect = AbilityEffect::CritDamageMultiplier(1.2);
        scale_bridge_officer_ability_effect(&mut effect, 0.4);
        assert!(
            matches!(effect, AbilityEffect::CritDamageMultiplier(m) if (m - 1.28).abs() < 1e-12)
        );
    }

    #[test]
    fn bridge_effectiveness_scales_proc_attack_multiplier_bonus_not_base() {
        let mut effect = AbilityEffect::ProcAttackMultiplier {
            chance: 0.5,
            multiplier: 1.2,
        };
        scale_bridge_officer_ability_effect(&mut effect, 0.4);
        let AbilityEffect::ProcAttackMultiplier { chance, multiplier } = effect else {
            panic!("variant changed");
        };
        assert!((chance - 0.7).abs() < 1e-12);
        assert!((multiplier - 1.28).abs() < 1e-12);
    }

    #[test]
    fn bridge_effectiveness_scales_decay_accumulate_factor_fields_bonus_only() {
        let mut decay = AbilityEffect::DecayingAttackMultiplier {
            initial: 1.6,
            decay_per_round: 0.05,
            floor: 1.0,
        };
        scale_bridge_officer_ability_effect(&mut decay, 0.5);
        let AbilityEffect::DecayingAttackMultiplier {
            initial,
            decay_per_round,
            floor,
        } = decay
        else {
            panic!("variant changed");
        };
        assert!((initial - 1.9).abs() < 1e-12, "initial bonus 0.6 × 1.5");
        assert!((decay_per_round - 0.075).abs() < 1e-12);
        assert!(
            (floor - 1.0).abs() < 1e-12,
            "×1.0 floor has no bonus to scale"
        );
    }

    #[test]
    fn captain_maneuver_debuff_scales_crit_damage_bonus_not_below_one() {
        // ×1.20 crit damage debuffed to 80% effectiveness → ×1.16; the old full-factor
        // multiply gave ×0.96 — a crit weaker than a normal hit.
        let mut crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Captain,
                make_ability(
                    "maneuver",
                    AbilityClass::CaptainManeuver,
                    TimingWindow::CombatBegin,
                    AbilityEffect::CritDamageMultiplier(1.2),
                ),
                None,
            )],
        };
        scale_crew_captain_maneuver_effects(&mut crew, 0.8);
        assert!(matches!(
            crew.seats[0].ability.effect,
            AbilityEffect::CritDamageMultiplier(m) if (m - 1.16).abs() < 1e-12
        ));
    }

    #[test]
    fn captain_maneuver_scales_genuine_crit_debuff_toward_one() {
        // A sub-×1.0 crit-damage effect (genuine debuff) at half effectiveness moves toward ×1.0.
        let mut crew = CrewConfiguration {
            seats: vec![make_seat(
                CrewSeat::Captain,
                make_ability(
                    "maneuver",
                    AbilityClass::CaptainManeuver,
                    TimingWindow::CombatBegin,
                    AbilityEffect::CritDamageMultiplier(0.9),
                ),
                None,
            )],
        };
        scale_crew_captain_maneuver_effects(&mut crew, 0.5);
        assert!(matches!(
            crew.seats[0].ability.effect,
            AbilityEffect::CritDamageMultiplier(m) if (m - 0.95).abs() < 1e-12
        ));
    }
}

#[cfg(test)]
mod weapon_type_scope_tests {
    use super::WeaponTypeScope;
    use crate::combat::WeaponType;

    #[test]
    fn matches_truth_table() {
        use WeaponType::{Energy, Kinetic, Unknown};
        use WeaponTypeScope::{All, EnergyOnly, KineticOnly};
        for wt in [Unknown, Energy, Kinetic] {
            assert!(All.matches(wt), "All matches every weapon type");
        }
        assert!(KineticOnly.matches(Kinetic));
        assert!(!KineticOnly.matches(Energy));
        assert!(
            KineticOnly.matches(Unknown),
            "untyped weapons match leniently (pre-typing behavior)"
        );
        assert!(EnergyOnly.matches(Energy));
        assert!(!EnergyOnly.matches(Kinetic));
        assert!(EnergyOnly.matches(Unknown));
    }

    #[test]
    fn default_scope_is_all() {
        assert_eq!(WeaponTypeScope::default(), WeaponTypeScope::All);
    }
}
