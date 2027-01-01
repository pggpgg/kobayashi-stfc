# Combat trace: reading mitigation and stacking

This document ties Kobayashi’s JSON trace events to **why** a shot dealt a given amount of damage. It complements [`combat_log_format.md`](combat_log_format.md) (log vocabulary) and the implementation plan’s Phase 4 explainability goals.

## Mitigation and pierce (per shot)

For each weapon sub-round, the engine records:

1. **`mitigation_calc`** (phase `defense`)  
   - **`mitigation`**: defender’s scalar mitigation for this combatant (clamped when hostile floor/ceiling apply).
   - **`multiplier`**: `max(0, 1 - mitigation)`. This is the fraction of *pre-pierce* damage that would remain if only that scalar applied.
   - When hostile mitigation params are present (`hostile_mitigation_params`), trace also includes decomposition fields:
     - **ratios**: `armor_ratio`, `shield_ratio`, `dodge_ratio`
     - **component terms**: `f_armor`, `f_shield`, `f_dodge`
     - **weights and weighted terms**: `c_armor`, `c_shield`, `c_dodge`, `weighted_armor`, `weighted_shield`, `weighted_dodge`
     - **mystery + clamp context**: `mystery_mitigation_factor`, `one_minus_mystery`, `mitigation_raw`, `mitigation_floor`, `mitigation_ceiling`

1b. **`mitigation_calc`** (phase `counter`)
   - Defender counter-fire emits player-side mitigation composition for that sub-round:
     - `base_mitigation`
     - `mitigation_additive_bonus`
     - `dodge_bonus`, `dodge_coefficient`, `dodge_mitigation_bonus`
   - Includes the same scalar `mitigation` and `multiplier` fields used by outbound shots.
   - When raw defense stats are available, `base_stat_mitigation` retains the stable
     six-decimal display. `base_stat_mitigation_unrounded` preserves the calculated
     `f64` for replay comparisons with narrower observed intervals. This extra field
     does not change damage, RNG draws, or the existing trace values. For older traces,
     account for display rounding before comparing an interval; a rounded point alone
     cannot establish agreement with a narrower bound.

1c. **`hostile_lethal_weapon_hit`** (phase `counter`)
   - Emitted once, when a landed hostile shot destroys the player ship because of an officer on board (Bane of the Enemy).
   - `forbidden_officer_id` is the officer that triggered it. `lethal_hull_damage` is the hull HP removed beyond the shot's own damage.

2. **`pierce_calc`** (phase `attack`)  
   - **`pierce`**: effective additive pierce for this round (ship base + pre-attack pierce bonuses, ×1.10 when Morale fired — Morale also lowers per-shot dynamic mitigation via +10% on all piercing stats).  
   - **`damage_through_factor`**: how much of the attack **gets through** mitigation for damage scaling:  
     `(mitigation_multiplier + pierce + defense_mitigation_bonus).max(0)`  
     where `defense_mitigation_bonus` comes from defense-phase effects on the attacker’s crew (see [`src/combat/damage.rs`](../src/combat/damage.rs)).  
   - Values **can exceed 1.0** when pierce and bonuses add enough on top of `(1 - mitigation)`.

**Reading “why did this much damage get through?”**

- Start from `mitigation_calc.multiplier` (how much would be kept after raw mitigation).
- Then add `pierce_calc.pierce` and any defense-phase mitigation bonus (not always emitted as its own event; when zero, trace only shows the combined `damage_through_factor`).  
- Compare `pierce_calc.damage_through_factor` before/after a round or between runs to see sensitivity to pierce or mitigation changes.

**Uncertainty:** In-game ordering labels may differ; Kobayashi matches the mechanistic pipeline in [`src/combat/engine.rs`](../src/combat/engine.rs).

## Attack scaling (pre-shot)

- **`attack_roll`**: `base_attack`, `effective_attack` after pre-attack multipliers from stacking (`EffectAccumulator::pre_attack_multiplier` and related).  
- **`crit_resolution`**: crit roll, hull breach interaction, resulting multiplier.
- **`flat_shots_trigger`** (phase `combat_begin` or `round_start`): one roll of an ability that adds whole
  shots to every weapon. `roll` is `null` when the ability is certain. `shots` and `duration_rounds`
  describe the grant that a success starts.
- **`morale_activation`**: `duration_rounds` is present when a success keeps Morale active for more than
  one round. Phase `self_shield_break` marks a roll made when the player's own shields broke.
- **`defender_fire_delay_trigger`**: phase `shield_break` follows the opponent's shields, phase
  `self_shield_break` the player's own shields.

Net hull/shield damage also applies apex barrier/shred and shield split; see events around damage application in the same trace.

### Weapon HP removal versus overkill

Outbound `damage_application` events distinguish damage assigned by the model
from HP actually removed on that hit:

| Field | Meaning |
| --- | --- |
| `damage_after_apex` | All resolved weapon damage, including direct-to-hull Infusion, before shield routing and HP caps. |
| `infusion_component` | Infusion assigned directly to hull after Infusion Mitigation and Apex. Present on hits with positive Infusion. |
| `hull_damage` | Assigned hull share, including overkill. |
| `shield_damage` | Shield HP removed, capped by shields remaining before the hit. |
| `applied_weapon_damage` | Shield HP removed plus hull share capped by hull remaining before the hit. |
| `applied_isolytic_damage` | Isolytic share of the HP removed by the standard and isolytic pool. Hull overkill is allocated proportionally across simultaneous damage types. |
| `hull_overkill_damage` | Assigned hull damage beyond available hull HP. |
| `discarded_shield_damage` | Shield assignment beyond available shield HP, discarded on that hit. |

For each hit, `applied_weapon_damage + hull_overkill_damage +
discarded_shield_damage = damage_after_apex`, up to floating-point rounding.
Applied damage is measured before any subsequent repair or regeneration. These
are weapon-only gauges: burning and other non-weapon damage are separate events.
Summing them requires a complete trace; a replay with `trace_truncated=true`
cannot provide a complete fight total. Event tracing uses the scalar combat path.

The legacy result fields `total_damage` and `total_isolytic_damage` retain their
existing overkill accounting. They are not target HP-pool gauges, and the latter
is not interchangeable with the game's raw isolytic export column. Mixed standard
and isolytic attribution is a proportional accounting convention after their
shared routing, not an independently verified server rule.

The modeled isolytic leg uses the weapon damage before conventional mitigation,
then applies isolytic defense. The standard leg uses conventional mitigation;
the final Apex factor applies to their combined pool. This follows Scopely's
[isolytic description](https://startrekfleetcommand.com/news/update-55-voyager-part-2/)
and [Apex description](https://startrekfleetcommand.com/news/new-battle-stat-apex-barrier-modifier/).
These modeled values do not by themselves reproduce the game's raw telemetry columns.

### Infusion and hostile Polaron weapons

Infusion adds damage to the full pre-mitigation standard hit. Add flat capacitor
points, multiply by `1 + spike`, then divide by 100,000 to get the Infusion share.
At 10,000 and 15,000 points with 10% spike, published shots added 11% and 16.5%
to the same standard weapon calculation. Infusion bypasses ordinary mitigation
and shields. At a net Infusion Mitigation rating of 29,000, the target takes
`1 / (1 + 29,000 / 50,000)` of that extra damage. The engine retains its
existing Apex and critical-hit treatment. The published sample does not isolate
either interaction or a negative net rating. [Scopely's mechanics description](https://startrekfleetcommand.com/news/outbreak-battlelines-polaron-infusion/) and [Infusion battle-log measurements](https://stfc.phd/library/concept/infusion).

Hostile Polaron weapons send their damage to hull. Their own mitigation rating
uses the same divisor. With 50,000 Polaron Mitigation a ship takes half damage.
On a mixed hostile, a conventional weapon can lose damage or miss a round from
a crew effect while its Polaron weapons keep their damage and firing schedule.
[Polaron battle-log measurements](https://stfc.phd/library/concept/polaron).

Planetfall Uhura's native bridge ability `1843833845` adds 750, 1,000, 1,250,
1,500 or 2,000 points at combat start. It requires an FKR ship of any grade or
the U.S.S. Vengeance against an FKR hostile. Native attribute 15 contains battle
types 2, 5 and 6. Her below-deck ability `4089845522` modifies Polaron Ion loot
at launch. Group 17 of the 2026-12-01 static snapshot supplies the ability
records. The snapshot digest is recorded in the [native officer catalog](../data/native_officer_core_stats.json).
[Scopely's Planetfall crew guide](https://startrekfleetcommand.com/news/outbreak-battlelines-the-planetfall-crew/).

The December 24 stfc.space export adds three Planetfall officers. On an FKR
ship or the U.S.S. Vengeance against an FKR Solo Squadron, rank 5 Una as
captain with Ush'Yn and M'Benga on the bridge produces 240,000 flat Infusion
Capacitors. M'Benga's 150% spike brings the total to 600,000. Una's captain
maneuver gives 200,000 Polaron Mitigation plus 400,000 for each distinct
non-command Planetfall class in this crew. These are modeled values before
other buffs. See the [combat tests](../tests/polaron_solo_squadron.rs).

Ush'Yn below decks adds flat Polaron Mitigation against Solo and Raid
Squadrons. M'Benga below decks scales existing mitigation on Raid Squadrons
only, following the full description of ability translation `97032`. Its short
description says FKR Hostiles. The export contains Raid Squadron names but
no Raid combat records, so the Raid checks use synthetic targets.

## Stack resolution (crew buffs)

Static and timed effects are composed in [`src/combat/stacking.rs`](../src/combat/stacking.rs) (base → modifier → flat → multiply → cap). Per-round, [`EffectAccumulator`](../src/combat/effect_accumulator.rs) maps LCARS stats into keys such as:

- Pre-attack damage / pierce  
- Attack-phase damage modifiers  
- Defense mitigation bonus (feeds `damage_through_factor`)  
- Apex, regen, isolytic, etc.

Ability activation traces (`ability_activation` / related event types) show **which** abilities were considered for a timing window; the numeric composition for a stat is the composed stack for that key, not always a separate per-contributor breakdown in the trace.

### `stack_resolution` (per shot, trace mode)

After pre-attack damage is folded into the stacking model and attack-phase damage is composed, the engine emits **`stack_resolution`** (phase `attack`, `weapon_index` set when applicable). Fields include:

- **`pre_attack_multiplier`**, **`attack_phase_damage_multiplier`**, **`round_end_damage_multiplier`** — channel-level multipliers (`1 +` sum of `AttackMultiplier`-style contributions for that channel where applicable).  
- **`stacks`** — object keyed by stack name (e.g. `pre_attack_damage`, `defense_mitigation_bonus`). Each entry has **`base`**, **`modifier_sum`**, **`flat`**, and **`composed`** (`base * (1 + modifier_sum) + flat` per [`CategoryTotals`](../src/combat/stacking.rs)). Only stacks with any non-zero component are listed.  
- **`pre_attack_damage_composed`** / **`damage_after_attack_phase_compose`** — numeric results after the pre-attack and attack-phase channels respectively (before isolytic / apex on hull).
- **`effect_contributions`** — optional array of per-effect “why” lines (only present when trace mode is enabled). Each line captures one contribution in a stable machine-readable form:
  - **`source`**: `{ "ability": "<name>", "officer_id": "<id or null>" }` (ship abilities use `ability` names like `ship_ability:<id>`).
  - **`target`**: a string key identifying the accumulator field being changed (e.g. `stack:pre_attack_damage:flat`, `attack_phase_damage_modifier_sum`, `pre_attack_pierce_bonus`).
  - **`delta`**: the applied numeric change (already scaled/normalized to engine units).
  - **`timing`**: the [`TimingWindow`](../src/combat/abilities.rs) that applied the effect.

**Reading “why did my attack multiplier end up at X?”**

1. Find the `stack_resolution` event for the round/weapon.
2. Look at `stacks.<key>` for the math decomposition (`base`, `modifier_sum`, `flat`, `composed`).
3. Use `effect_contributions` to see which abilities moved which `target` fields, then reconcile those deltas with the final `stacks` totals.

**When you need a table, not a single fight:** use the CLI `kobayashi mitigation-sensitivity <ship_id> <hostile_id> [--delta-pct <f64>]` (from the project root, with data loaded — ids are the same as in `data/ships_extended` / `data/hostiles`, e.g. `uss_enterprise` and `2918121098` (data.stfc.space numeric hostile id)), or the library helpers in [`src/combat/mitigation_sensitivity.rs`](../src/combat/mitigation_sensitivity.rs) to sweep baseline stats with small deltas.

## Structured state snapshots (`state_snapshot`)

When `SimulationConfig.emit_state_snapshots` is enabled together with `TraceMode::Events`, the engine emits additional `state_snapshot` rows carrying a serialized [`CombatStateSnapshot`](../src/combat/snapshot.rs) under `values.snapshot` (hull/shield remaining, flags, optional attacker stacking summary). See [`combat_log_format.md`](combat_log_format.md) schema_version 3 and pairing rules for ingest.

## Officers: one seat each

The game does not allow duplicate officers on a crew. The optimizer and [`resolve_crew_to_buff_set`](../src/lcars/resolver.rs) enforce **at most one contribution per officer id** (captain, then bridge order, then below decks). [`apply_duplicate_officer_policy`](../src/combat/abilities.rs) drops duplicate `officer_id` groups if malformed input ever reaches the engine.
