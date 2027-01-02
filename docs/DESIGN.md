# KOBAYASHI

**Komprehensive Officer Battle Analysis: Your Assets Simulated against Hostiles Iteratively**

A high-performance Monte Carlo combat simulator and crew optimizer for Star Trek Fleet Command. Locally run, multithreaded, with a web interface on localhost. Inspired by [tu_optimize](https://github.com/zachanassian/tu_optimize) for Tyrant Unleashed.

Officers are described using **LCARS** (Language for Combat Ability Resolution & Simulation), a declarative DSL that allows any officer ability to be defined without code changes.

---

## Table of Contents

1. [Project Overview](#1-project-overview)
2. [Architecture](#2-architecture)
3. [LCARS Language Specification](#3-lcars-language-specification)
4. [Combat Engine](#4-combat-engine) (includes [4.6 Effect ownership & defender crews](#46-effect-ownership-combatcontext-and-defender-side-crews))
5. [Player Profile & Bonus Layer](#5-player-profile--bonus-layer)
6. [Optimizer Strategies](#6-optimizer-strategies)
7. [Synergy System](#7-synergy-system)
8. [Parallelism & Performance](#8-parallelism--performance)
9. [Data Maintenance & User Roster Import](#9-data-maintenance--user-roster-import)
10. [Frontend & UI](#10-frontend--ui)
11. [Project Structure](#11-project-structure)
12. [Dependencies](#12-dependencies)
13. [Open Questions & Future Work](#13-open-questions--future-work)

---

## 1. Project Overview

### Problem

STFC has ~280 officers (and growing), each with abilities that vary by slot (captain, bridge, below decks), rank, and level. Combat effectiveness depends on the interaction between officers, ship stats, player research, buildings, reputation, artifacts, exocomps, forbidden tech, alliance research, favors, and more. The combinatorial space is enormous and players currently rely on community guides and intuition to pick crews.

### Solution

KOBAYASHI simulates thousands of fights using Monte Carlo methods, testing crew combinations against specific hostiles and ranking them by configurable metrics (round-1 kill rate, win rate, hull remaining, etc.). It uses smart search strategies (synergy prioritization, tiered simulation, genetic algorithms) to handle the massive search space efficiently.

### Design Principles

- **Local server + Web UI**: Rust backend using **Tokio + Axum** (`src/server/`). CPU-heavy handlers offload work with `tokio::task::spawn_blocking` and share a process-wide **semaphore** (`KOBAYASHI_MAX_CONCURRENT_CPU_JOBS`) so many concurrent requests do not oversubscribe the machine; optional bounded queue wait returns HTTP 503 when saturated (`KOBAYASHI_CPU_JOB_QUEUE_WAIT_MS`). The frontend is built separately (Node/npm) and served from disk (`frontend/dist`) via `tower-http` static serving and SPA fallback. Runtime assets are discovered from `KOBAYASHI_HOME`, the working directory, or beside the executable, allowing release archives to run independently after extraction. No Docker.
- **Community-driven data**: Officers defined in LCARS (YAML), hostiles and ships in JSON. Community contributes definitions via pull requests. Schema validation catches errors automatically.
- **Graceful degradation**: Unknown ability types are logged and skipped, not crashed on. Accuracy improves incrementally as more mechanics are supported.
- **Performance-first**: The combat engine is the hot loop, with pre-computed static buffs. Static conditions are folded once at setup, and the per-trial hot loop reuses scratch buffers instead of allocating (see §4.1 for what is and is not established). Target: 2–5M simulations/sec/core; this is a target, not a measured throughput claim.

---

## 2. Architecture

**Actual stack:** Tokio + Axum 0.7 (`src/server/mod.rs` + `routes.rs`). Multi-threaded async runtime; CPU-bound work (optimize, simulate) offloaded via `tokio::task::spawn_blocking` and gated by a shared **Tokio semaphore** (`cpu_admission`, env `KOBAYASHI_MAX_CONCURRENT_CPU_JOBS`). The API is **REST-first**; there is **no WebSocket**. Long-running optimize jobs can be tracked with **JSON polling** (`GET /api/optimize/status/:job_id`) or **Server-Sent Events** (`GET /api/optimize/jobs/:job_id/stream`). Optional `KOBAYASHI_CPU_JOB_QUEUE_WAIT_MS` bounds how long a handler waits for a CPU slot; when exceeded, the server responds with **503** and `code: cpu_busy` (plus `Retry-After`). Frontend is served from the filesystem (`frontend/dist`) when present, not embedded in the binary.

```
┌─────────────────────────────────────────────────────┐
│                    FRONTEND                         │
│  React on localhost:3000 (served from frontend/dist)│
│  ┌─────────┐ ┌──────────┐ ┌───────────┐            │
│  │  Crew   │ │   Sim    │ │  Synergy  │            │
│  │ Builder │ │ Results  │ │   Graph   │            │
│  └────┬────┘ └────┬─────┘ └─────┬─────┘            │
│       └───────────┼─────────────┘                   │
│    REST + SSE (optimize job stream); no WebSocket   │
├─────────────────────────────────────────────────────┤
│                  RUST BACKEND                       │
│                                                     │
│  ┌──────────────────┐  ┌───────────┐  ┌──────────┐ │
│  │ Axum HTTP Server │  │ Optimizer │  │  Combat  │ │
│  │ (Tokio async)    │──│  Layer    │──│  Engine  │ │
│  └──────────────────┘  └───────────┘  └──────────┘ │
│           │                    │             │      │
│  ┌────────┴────────┐  ┌────────┴───┐  ┌─────┴────┐ │
│  │ Roster / Static │  │  Synergy   │  │  LCARS   │ │
│  │ (frontend/dist) │  │  Index     │  │  Parser  │ │
│  └─────────────────┘  └───────────┘  └──────────┘ │
│                              │                      │
│  ┌───────────────────────────┴──────────────┐      │
│  │  Data Layer: officers, ships, hostiles,  │      │
│  │  profiles (filesystem, run from root)     │      │
│  └──────────────────────────────────────────┘      │
│                                                     │
│  ┌──────────────────────────────────────────┐      │
│  │  Rayon Thread Pool (work-stealing)       │      │
│  │  Each thread: own PRNG, lock-free output │      │
│  └──────────────────────────────────────────┘      │
└─────────────────────────────────────────────────────┘
```

### 2.1 Contributor data flow

This is the onboarding-level flow from synced game data to rendered UI output:

```mermaid
flowchart LR
  syncIngress["SyncIngress"] --> profileMerge["ProfileMerge"]
  profileMerge --> scenarioBuild["ScenarioBuild"]
  scenarioBuild --> optimizerRun["OptimizerAndSimulation"]
  optimizerRun --> apiResponse["ApiResponse"]
  apiResponse --> spaRender["SPARender"]
```

- **Sync ingress:** data enters through the sync endpoints in `src/server/sync.rs`.
- **Profile merge:** synced roster and profile bonuses are merged from profile files under `profiles/{id}/`.
- **Scenario build:** optimizer requests construct attacker/defender scenarios before simulation (`src/optimizer/monte_carlo/scenario.rs`).
- **Optimizer and simulation:** candidate crews are evaluated through optimizer strategies and the combat engine (`src/optimizer/` + `src/combat/`).
- **SPA render:** Axum API responses are consumed by the frontend workspace components under `frontend/src/`.

---

## 3. LCARS Language Specification

### 3.1 Overview

LCARS is a YAML-based DSL for describing officer abilities declaratively. Each officer has up to three ability sets (captain, bridge, below_decks), each containing one or more effects. Effects are composed from a vocabulary of primitives.

**Optional file naming:** For file-based LCARS workflows, use extension `.lcars.yaml` (or `.lcars.yml`). When the YAML parser loads a directory (e.g. `data/officers`), it reads only files whose names match `*.lcars.yaml` or `*.lcars.yml`; other YAML files in the same directory are ignored. The default runtime instead builds the LCARS model in-process from `officers.canonical.json` and upstream officer data.

### 3.2 Primitives

#### Stats (anything the combat engine tracks)

Combat stats: `weapon_damage`, `shield_hp`, `shield_mitigation`, `hull_hp`, `armor`, `crit_chance`, `crit_damage`, `dodge_chance`, `armor_pierce`, `shield_pierce`, `accuracy`, `damage_reduction`, `isolytic_damage`, `isolytic_defense`, `apex_shred`, `apex_barrier`, `shield_regen`

Non-combat stats: `repair_speed`, `warp_speed`, `cargo_capacity`, `mining_rate`

**Burning** is not modeled as a scalable combat stat (no known officer/research that turns 1% into 2%, etc.). While burning is active on the target, the engine applies a fixed fraction of the target’s **maximum** hull per round; when inactive, that tick is zero. Combat traces may still label the resulting hull loss with the key `burning_damage` for readability—that is event telemetry, not an officer `stat_modify` target.

The stat list is extensible. The engine ignores stats it doesn't recognize (with a warning).

#### Supported mechanics matrix

The simulator tracks implementation status per combat mechanic. LCARS validation maps each effect/condition to this matrix so users can see whether a ranking is exact or partial.


| Mechanic        | LCARS cues (effects/conditions/stats)                                                                                                                                         | Status                                                                        |
| --------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------- |
| Mitigation      | `shield_mitigation`, `damage_reduction`                                                                                                                                       | **implemented**                                                               |
| Piercing        | `shield_pierce`, `armor_pierce`                                                                                                                                               | **implemented**                                                               |
| Armor           | `armor`                                                                                                                                                                       | **implemented**                                                               |
| Critical        | `crit_chance`, `crit_damage`, `on_critical`                                                                                                                                   | **implemented**                                                               |
| Extra attack    | `extra_attack`, double-shot style triggers                                                                                                                                    | **implemented**                                                               |
| Burn            | LCARS `type: burning` / ship `burning` at supported timings; tick = 1% of target max hull per round while state on, hull-only; hostile burning the player ship is not modeled | **implemented**                                                               |
| Defender fire delay | LCARS `allreloadspeed:enemy_delay` / `AllLoadSpeed` on enemy + Add; `DefenderFireDelay` skips defender counter-fire at combat_begin, round_start, attack (crit-gated), shield_break, self_shield_break. The ability value is the number of delayed rounds; `num_rounds` is only a fallback | **implemented** (per-weapon reload nuance not modeled; delay skips all counter-fire regardless of weapon type) |
| Attacker weapon recharge | LCARS `allreloadspeed:self_recharge` / self + Sub at combat start; proxied as round-1 `ShotsBonus` (+100% shots) | **partial** (recharge ≈ double shots hypothesis; `ModuleKinetic` gate honored — bonus applies to kinetic weapons only, untyped weapons match leniently) |
| Weapon-type gating | `ModuleKinetic` / `ModuleEnergy` and `HitEnemyWithKinetic` / `HitEnemyWithEnergy` conditions → `Ability.weapon_scope`; `WeaponStats.weapon_type` from `ships_extended` / hostile components (upstream `weapon_type`: 1 = Energy, 2 = Kinetic). Scoped `ShotsBonus` and CombatBegin/RoundStart `AttackMultiplier` / `CritDamageMultiplier` apply per matching weapon; untyped weapons match every scope | **implemented** (attacker side; defender counter path stays lenient) |
| Shot bonuses | `ShotsPerAttack` + `MultiplyAdd` → `shots_bonus` (fraction of a weapon's shots); `ShotsPerAttack` + `Add` → `flat_shots` (whole shots added to every weapon) | **implemented** (kept until the end of the fight unless the ability declares a duration that its text confirms) |
| Timed Morale | `AddState` Morale with `num_rounds` ≥ 2 → `TimedMorale`: one roll per trigger, and a success keeps Morale active for that many rounds | **implemented** |
| Raw single-stat bonuses | Percentages on own dodge, accuracy, armor, armor piercing or shield piercing and on opponent dodge add up in one pool per stat, then pass through the mitigation curve | **implemented** (needs raw stats on both ships) |
| Once-per-weapon on-hit stacks | Seska-shaped `CritDamage` + `EnemyTakesHit` + `num_rounds` → `OnHitCritDamageStack`: one stack per weapon, refreshed when that weapon hits; stacks multiply as `(1+X)^active` | **implemented** (refresh-on-hit reading; once-per-fight alternate reading agrees for fights ≤ duration) |
| Regeneration    | `shield_regen`, repair/heal effects                                                                                                                                           | **partial**                                                                   |
| Isolytic        | `isolytic_damage`, `isolytic_defense`, `isolytic_cascade_damage`                                                                                                              | **implemented**                                                               |
| Apex            | `apex_shred`, `apex_barrier`                                                                                                                                                  | **partial** (engine implemented; officer/ability stacking can be added later) |
| Non-combat tags | mining/loot/cargo/warp effects                                                                                                                                                | **planned (ignored in combat sim)**                                           |


#### Targets


| Target        | Description                  |
| ------------- | ---------------------------- |
| `self`        | The player's ship            |
| `enemy`       | The hostile / opponent       |
| `all_allies`  | All friendly ships (armadas) |
| `all_enemies` | All hostile ships            |


#### Triggers


| Trigger                 | When it fires                                                                                                                                                                                                                                                                                                                                                       |
| ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `passive`               | Always active                                                                                                                                                                                                                                                                                                                                                       |
| `on_combat_start`       | Once, before round 1                                                                                                                                                                                                                                                                                                                                                |
| `on_round_start`        | Each round, before attacks                                                                                                                                                                                                                                                                                                                                          |
| `on_attack`             | Each time this ship attacks                                                                                                                                                                                                                                                                                                                                         |
| `on_hit`                | Each time an attack lands                                                                                                                                                                                                                                                                                                                                           |
| `on_critical`           | Each time a critical hit lands                                                                                                                                                                                                                                                                                                                                      |
| `on_shield_break`       | Legacy: **whose** shields is inferred from `target` — `target: self` → your shields depleted (`[TimingWindow::SelfShieldBreak](../src/combat/abilities.rs)`); `target: enemy` → enemy shields depleted (`[ShieldBreak](../src/combat/abilities.rs)`). If `target` is omitted, **self** is assumed. Prefer explicit `on_own_shield_break` / `on_enemy_shield_break`. |
| `on_own_shield_break`   | When **your** ship's shields reach 0 (counter-fire, etc.)                                                                                                                                                                                                                                                                                                           |
| `on_enemy_shield_break` | When the **opponent's** shields reach 0 (Yan'Agh-style)                                                                                                                                                                                                                                                                                                             |
| `on_hull_breach`        | When target's hull drops below threshold                                                                                                                                                                                                                                                                                                                            |
| `on_kill`               | When this ship destroys a target                                                                                                                                                                                                                                                                                                                                    |
| `on_receive_damage`     | When this ship takes damage                                                                                                                                                                                                                                                                                                                                         |
| `on_round_end`          | Each round, after attacks                                                                                                                                                                                                                                                                                                                                           |
| `on_combat_end`         | Once, after fight resolves                                                                                                                                                                                                                                                                                                                                          |


#### Operators


| Operator         | Behavior                                     |
| ---------------- | -------------------------------------------- |
| `add`            | Flat addition to stat                        |
| `multiply`       | Multiplicative scaling                       |
| `set`            | Override stat to exact value                 |
| `min`            | Set a floor                                  |
| `max`            | Set a ceiling                                |

> Note: there is no "percentage of max" operator. "% of the stat's max" effects are modeled with dedicated stats (e.g. `shield_regen_max_fraction`, `hull_hp_repair_max_fraction`), not an operator. Any unrecognized operator falls through to `add`.


#### Duration


| Duration             | Behavior                       |
| -------------------- | ------------------------------ |
| `permanent`          | Lasts entire fight             |
| `rounds: N`          | Lasts N rounds from activation |
| `stacks: N`          | Can stack up to N times        |
| `until: <condition>` | Lasts until condition is met   |


### 3.3 Effect Types

#### `stat_modify` — the workhorse

Modifies a stat on a target. Supports scaling, decay, accumulation, and conditions.

```yaml
- type: stat_modify
  stat: weapon_damage
  target: self
  operator: multiply
  value: 1.60
  trigger: on_round_start
  duration:
    rounds: 1
  decay:
    type: linear          # linear | exponential
    amount: 0.15          # per round
    floor: 1.0            # minimum value
  scaling:
    base: 1.40            # value at rank 1
    per_rank: 0.05        # added per rank
    max_rank: 5           # effective_value = base + (rank-1) * per_rank
  condition:
    type: stat_below
    stat: shield_hp
    threshold_pct: 0.50
```

**Decay/accumulate round indexing:** the engine evaluates decay/accumulate curves as
`value ± round_index × amount` with `round_index` starting at **1**, so round 1 already includes
one step (the round-start tick of round 1 counts — the same convention as the ship-catalog
`accumulating_attack_multiplier` rows, "round n → n × value"). The stated `value` is therefore the
round-0 anchor, not the round-1 magnitude. No shipped officer uses `decay`/`accumulate` yet, and
the decay compile path does not fold the LCARS `operator` (see the
`AbilityEffect::DecayingAttackMultiplier` doc) — treat `value` as a full multiplier there.

**Scaling precedence:** When `scaling.values` is present and non-empty, the effect’s numeric magnitude at officer tier *T* is `values[T-1]` (after clamping *T* to `max_rank` and the index to the table length). Otherwise the linear model `base + (T-1) * per_rank` applies. The same rule applies to proc chances via `scaling.chance_values` versus `base_chance`/`base` + `per_rank`. Game data often uses non-linear rank tables; prefer explicit lists when they differ from a straight line between rank 1 and max rank.

```yaml
  scaling:
    values: [0.15, 0.25, 0.35, 0.5, 0.7]   # index 0 = rank 1
    max_rank: 5
```

#### `extra_attack` — additional shots

```yaml
- type: extra_attack
  chance: 0.50
  multiplier: 1.0         # damage multiplier on extra shot
  trigger: on_attack
  duration:
    rounds: 2
  scaling:
    base_chance: 0.35
    per_rank: 0.0375
    max_rank: 5
```

#### `tag` — non-combat metadata

For effects that don't affect the combat simulation directly (loot bonuses, mining bonuses, etc.) but are useful for crew selection.

```yaml
- type: tag
  tag: loot_bonus
  value: 0.25
  trigger: passive
```

#### `accumulate` — effects that grow over time

```yaml
accumulate:
  type: linear             # linear | exponential | step
  amount: 0.05            # growth per round
  ceiling: 1.50           # maximum accumulated value
```

### 3.4 Conditions

Conditions gate whether an effect activates. They are predicates evaluated by the engine.


| Condition Type          | Parameters                | Example                                                                                                                                                    |
| ----------------------- | ------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `stat_below`            | stat, threshold_pct       | Shields below 50%                                                                                                                                          |
| `stat_above`            | stat, threshold_pct       | Hull above 80%                                                                                                                                             |
| `defender_faction_is`   | `faction` or `tag` (slug) | Against Romulan hostiles (aliases: `opponent_faction_is`, `faction_is`, …)                                                                                 |
| `defender_hull_faction_id` | `faction_id` (integer) | Upstream hostile `faction.id` equals `faction_id` (canonical `EnemyHullFaction` + attributes; aliases: `enemy_hull_faction`, `enemy_hull_faction_id`)        |
| `defender_ship_type_is` | `ship_type` hull slug     | Enemy hull is explorer / battleship / interceptor / survey / armada (aliases: `defender_ship_class_is`, `opponent_ship_type_is`, `opponent_ship_class_is`) |
| `attacker_ship_type_is` | `ship_type` hull slug     | Player’s ship hull matches (aliases: `attacker_ship_class_is`, `self_ship_type_is`, `self_ship_class_is`)                                                  |
| `round_range`           | min, max                  | Only rounds 1–3                                                                                                                                            |
| `morale_active`         | —                         | Attacker succeeded on primary morale roll this round                                                                                                       |
| `defender_burning`      | —                         | Opponent has burning                                                                                                                                       |
| `defender_hull_breach`  | —                         | Opponent hull breached                                                                                                                                     |
| `attacker_burning`      | —                         | Player ship has burning (e.g. from hostile procs; aliases: `self_burning`, `player_burning`)                                                              |
| `attacker_hull_breach`  | —                         | Player ship hull breached (aliases: `self_hull_breach`, `player_hull_breach`)                                                                               |
| `not`                   | `conditions` (one child)  | Negates a single sub-condition (e.g. opponent is not `armada`)                                                                                              |


Hull slugs match `[ShipType::from_data_slug](../src/combat/types.rs)`: `battleship`, `explorer`, `interceptor`, `survey`, `armada`. In combat, the engine sets **defender** hull class from the hostile and **attacker** hull class from the player ship record.

**Upstream hostile `ship_type` (data.stfc.space):** The JSON field `ship_type` is stored on `[HostileRecord](../src/data/hostile.rs)` as `upstream_ship_type`. It is **not** hull class (hull line comes from `hull_type` → `ship_class` via [`hostile_hull_type_raw_to_ship_class`](../src/data/hostile.rs); player ships use [`player_hull_type_raw_to_ship_class`](../src/data/hostile.rs)). Kobayashi maps selected integers in `[upstream_hostile_ship_type_profile](../src/data/upstream_hostile_ship_type.rs)`; `[HostileRecord::ship_type_for_combat](../src/data/hostile.rs)` uses that mapping so the defender’s effective class can be `[ShipType::Armada](../src/combat/types.rs)` for **armada targets** (currently `upstream_ship_type == 1`, aligned with UI string “ARMADA TARGET”). Unmapped values fall back to hull-derived `ship_class` only. The maintainer table of known ids and open reverse-engineering notes lives in [UPSTREAM_HOSTILE_SHIP_TYPES.md](UPSTREAM_HOSTILE_SHIP_TYPES.md).

`kobayashi validate <lcars_dir>` rejects effects whose `condition` does not resolve (unknown `type`, missing `ship_type` / `faction` / `faction_id` where required, unknown slug, empty `and` / `or`, or `not` without exactly one child).

**Passive + permanent `stat_modify`** is merged into `static_buffs` at resolve time and **does not** evaluate `condition` today. Use ship-class (and other) gates on timed effects (e.g. `on_combat_start`) or extend the resolver/engine before conditioning passive stats such as `armor`.

**Timed `armor` (`on_combat_start` / `on_round_start`):** resolved to [`AbilityEffect::MitigationAdditive`](../src/combat/abilities.rs) via IR [`AbilityModifierSpec::MitigationAdditive`](../src/data/combat_effect_spec.rs) (JSON/YAML token remains `armor`). Research/catalog **`shield_deflection`** uses [`AbilityModifierSpec::ShieldDeflection`](../src/data/combat_effect_spec.rs) and compiles through the same mitigation-additive path (labeling only; no separate engine split yet). Summed from combat-begin officer rows and applied when **hostiles return fire** (increases effective player mitigation). LCARS magnitudes `|v| > 1` are treated as percent points (`v / 100`) for the mitigation fraction; this is an approximation of “all defenses” / sheet-style values, not a full armor–deflection–dodge split.

**Verified base-defense research:** `base_mitigation_stats_bonus` preserves the raw ranked fraction and adds it to each base armor, shield-deflection, and dodge multiplier. Status conditions are sampled at round start for that round. Incoming fire uses the raw-stat mitigation curve whenever nonzero raw defense context exists, including rounds with no active research bonus, so activating a status does not switch mitigation models. Missing or all-zero raw defense context retains the legacy fallback. See [research routing and source evidence](research_conditional_routing.md#client-verified-corrections).

Conditions are composable with `and` / `or` / `not` (exactly one child for `not`):

```yaml
condition:
  type: and
  conditions:
    - type: stat_below
      stat: hull_hp
      threshold_pct: 0.50
    - type: round_range
      min: 3
      max: 10
```

Negation (exactly one child):

```yaml
condition:
  type: not
  conditions:
    - type: defender_ship_type_is
      ship_type: armada
```

Ship-class gate on the opponent (player officers vs hostiles):

```yaml
condition:
  type: defender_ship_type_is
  ship_type: explorer
```

Ship-class gate on the player ship:

```yaml
condition:
  type: self_ship_class_is
  ship_type: battleship
```

### 3.5 Complete Officer Example

```yaml
officers:
  - id: khan
    name: "Khan Noonien Singh"
    faction: augment
    rarity: epic
    group: "Botany Bay"

    captain_ability:
      name: "Superior Intellect"
      effects:
        - type: stat_modify
          stat: shield_pierce
          target: self
          operator: add
          value: 0.30
          trigger: passive
          duration: permanent
          scaling:
            base: 0.20
            per_rank: 0.025
            max_rank: 5

    bridge_ability:
      name: "Wrath"
      effects:
        - type: stat_modify
          stat: weapon_damage
          target: self
          operator: multiply
          value: 1.15
          trigger: passive
          duration: permanent
          scaling:
            base: 1.08
            per_rank: 0.0175
            max_rank: 5

    below_decks_ability:
      name: "Augmented Blood"
      effects:
        - type: stat_modify
          stat: hull_hp
          target: self
          operator: multiply
          value: 1.10
          trigger: passive
          duration: permanent
```

### 3.6 Resolution Order

Per round, the engine processes effects in this order:

1. Passive effects (always on)
2. Round-start maintenance (`HULL_REPAIR_START` / `HULL_REPAIR_END`)
3. For each sub-round (weapon index `i`):
  - Apply officer + ship ability buffs
  - Apply forbidden-tech and chaos-tech buffs
  - Resolve all attacks using weapon `i`
  - Process `on_attack` → `on_hit` / `on_critical` / `on_receive_damage`
4. End-of-round effects (`on_round_end`)
5. Burning tick and temporary-effect cleanup
6. Check `on_kill`, `on_shield_break`, `on_hull_breach`, and round cap (100)

Notes:

- **Forbidden tech and chaos tech (implementation):** Fleet Loadouts saves one Forbidden Tech and one Chaos Tech slot per synced player ship ID in `profile.json`. Saving a move clears the item’s old slot in the same transaction. The scenario builder uses the selected hull and tier/level to find the owned ship, breaking ties by PSID as it does for components. It merges the equipped tech’s static bonuses into `profile.bonuses` and compiles supported timed effects into crew seats. Mod sync supplies the owned inventory and ranks. Previous profile-wide selections remain available for manual assignment in Fleet Loadouts.
- UI logs can collapse duplicate ability/forbidden-tech lines even when multiple ships apply the same source.
- Ordering details for per-ship buff application are currently treated as implementation targets inferred from raw logs and should remain test-backed as fixtures expand.

#### Ship hull abilities (data.stfc.space → engine)

Officer abilities come from LCARS. **Ship hull abilities** are separate: they originate from the upstream ship JSON `ability` array (numeric `id`, `values[]`, optional `value_is_percentage` per row). End-to-end path:

1. **Catalog:** [data/upstream/data-stfc-space/ship_ability_catalog.json](../data/upstream/data-stfc-space/ship_ability_catalog.json) maps each ability `id` (string key) to `timing`, `effect_type`, and default percentage semantics. Rows with no catalog entry are skipped during normalization; other rows on the same ship still emit.
2. **Normalizer:** `cargo run --bin normalize_data_stfc_space` reads `data/upstream/data-stfc-space/ships/<numeric_id>.json`, applies the catalog, and writes [data/ships_extended/](../data/ships_extended/) `<kobayashi_id>.json` with optional top-level `abilities`: `{ id, timing, effect_type, value, level_scaled_values? }`. `value` is always the `values[0]`-derived scalar (or the catalog `value_override`); when the ability's live upstream `values[]` entries vary, the normalizer also emits the per-level curve as `level_scaled_values` (auto-detected; `values_scale_with_ship_level` force-emits). Curves are suppressed for `combat_noop` rows (no effect to scale) and for rows with a `value_override` (a curve would overwrite the override at resolution), and are truncated to the ship's max level (upstream arrays are zero-padded to a fixed width, and some keep rising past the level cap).
3. **Load / resolve:** [src/data/ship.rs](../src/data/ship.rs) (`ExtendedShipRecord`, `ShipRecord`) deserializes `abilities`; `ExtendedShipRecord::to_ship_record` copies them onto the flat record for the chosen tier/level, collapsing `level_scaled_values` into a concrete `value` via `ship_ability_value_for_level` (index = **level − 1**; out-of-range levels fall back to the last positive entry, i.e. the max-level value).
4. **Scenario:** [src/optimizer/monte_carlo/scenario.rs](../src/optimizer/monte_carlo/scenario.rs) calls `extend_crew_with_ship_abilities`, which appends [src/data/ship_ability_resolve.rs](../src/data/ship_ability_resolve.rs) `ship_abilities_to_crew_seat_contexts` after officer seats. Each supported ability becomes a `CrewSeatContext` with `CrewSeat::Ship` and `AbilityClass::ShipAbility`.
5. **Combat loop:** The hot path treats these like other timed crew effects: [src/combat/engine.rs](../src/combat/engine.rs) and [src/combat/effect_accumulator.rs](../src/combat/effect_accumulator.rs) apply the same `TimingWindow` ordering described above (passive, round start, per sub-round attack/defense, round end, shield break, receive_damage, kill, hull breach, combat end). When the **defender’s** shields are depleted, defender-side `ShieldBreak` effects (e.g. from hostile ship abilities in `defender_crew`) are evaluated too: immediate shield/hull regen on the defender where applicable, and other effects feed that sub-round’s counter-attack; return fire’s damage-through uses weapon pierce plus the accumulator’s `pre_attack_pierce_bonus` (same stacking model as outbound fire).

**Manual / test data:** You can set `abilities` on `ships_extended/<id>.json` directly (same JSON shape as normalizer output). Fixture coverage for catalog effect types: [tests/fixtures/ship_abilities/catalog_effect_coverage.json](../tests/fixtures/ship_abilities/catalog_effect_coverage.json).

**Implemented (example):** U.S.S. Crozier *Gunboat Diplomacy* maps to `hostile_crit_damage_reduction` in the catalog: on **defender return fire**, when the hostile rolls a crit, damage uses `crit_mult = max(floor, crit_mult × max(0.05, 1.0 - reduction))` for combat rounds `1..=duration_rounds` (default 5), with hull-breach amplification applied after the floor. The full-multiplier convention is supported by the official [Critical Mitigation guide](https://startrekfleetcommand.com/news/starfleet-academy-remote-campus-critical-mitigation/), whose worked example applies 62.41% mitigation to the full critical damage rather than only the bonus above ×1.0. Xindi additive-points crit reduction remains a separate bonus-only stat family.

**Catalog approximations (heuristic pass):** The regenerator [scripts/generate_full_ship_ability_catalog.py](../scripts/generate_full_ship_ability_catalog.py) classifies upstream ability text into catalog rows. Where the engine does not mirror the client verbatim, the following proxies apply:

- **Morale, burning, hull breach** — Optional `condition_morale`, `condition_defender_burning`, `condition_defender_hull_breach` gate effects using round-start `CombatContext` flags. This assumes morale success and DOT state align with those flags for the purpose of the sim (RNG and exact client timing may differ).
- **Game context and unknown slugs** — Optional `condition_game_context` (`takeover`, `capture_node`, …; `CombatGameContext::from_data_slug`) gates a hull ability on the scenario game context (Sarcophagus *Close-Quarters Combat*). An unknown slug in any slug-based `condition_*` gate fails closed (ability never fires) and `validate_data` reports it; see `docs/SHIP_ABILITY_COMBAT_NOOP_AUDIT.md` §6.8.
- **Cumulative weapon damage with morale (e.g. U.S.S. Enterprise-D Galaxy class)** — Implemented as `round_start` + `additive_weapon_damage_growth` while morale is active; growth stacks additively with profile `weapon_damage` in the engine (`×(1+g/(1+p))`), not as another term in `pre_attack_multiplier`. **Enterprise-E** and other hulls still use `round_start` + `accumulating_attack_multiplier` where catalogued that way. Neither is modeled as per-weapon-hit or per-sub-round stacks tied to individual shots.
- **Shield restore when hit while morale (e.g. Enterprise TOS)** — `receive_damage` + `shield_regen_max_fraction` for percentage-of-max shield restores, or `shield_regen` for flat restores. The engine ties this to the receive-damage path; client rules about which hits count may differ.
- **Weapon damage increase when hit while morale (e.g. Enterprise-A)** — `receive_damage` + `attack_multiplier` (percentage). Treated as stacking attack bonus on damage taken, not a separate “on hull hit only” layer unless the engine already filters that path.
- **“Each time hit” + cumulative weapon damage (e.g. Northcutt-style)** — Same `receive_damage` / `attack_multiplier` pattern; true stack caps and reset rules are not copied from the client.
- **“Each time hit” + cumulative critical damage (e.g. Vor’cha-style)** — **Explicit proxy:** `attack_multiplier` stands in for crit damage scaling because there is no ship-ability hook for “crit damage only” in the catalog resolver.
- **Opponent burning + extra shots** — `round_start` + `shots` with `duration_rounds: 1` and `condition_defender_burning`. Models an extra shot for the round while burning is active, not necessarily the client’s exact shot order or proc window.
- **Opponent burning + cumulative weapon damage** — `round_start` + `accumulating_attack_multiplier` with burning condition (e.g. Scimitar / Augur-style text).
- **Defender hull breach + cumulative weapon damage** — `round_start` + `accumulating_attack_multiplier` with `condition_defender_hull_breach` (D4 / Krennla-style lines).
- **Defender hull breach + cumulative crit (proc chains)** — `attack_phase` + `cumulative_breach_crit_chance` (Hegh'ta "Open the Wound", per **hit**) or `cumulative_breach_crit_damage` (Rotarran "Bird of Prey", per **crit**). Applied per shot at the crit-resolution site while the opponent is hull breached: crit chance grows additively (`+ per_hit × prior breached hits`, the roll clamps to `[0,1]`); crit damage grows as **additive percentage points** on the crit multiplier (`crit_mult = weapon_crit × officer_crit + per_crit × prior breached crits`, via a dedicated additive arg to `resolve_vehicle_weapon_crit`). Both uncapped (snowball), bonus reflects prior events only. See [SHIP_ABILITY_COMBAT_NOOP_AUDIT.md §6.5](SHIP_ABILITY_COMBAT_NOOP_AUDIT.md). Other hull-breach + crit chains whose text requires further chained procs remain `combat_noop`.
- **I.S.S. Jellyfish-style stacking each combat round (no morale in text)** — `round_start` + `accumulating_attack_multiplier` without a morale gate.
- **Piercing increases each time hit (Corvus-style)** — `receive_damage` + `pierce_bonus`; pierce is folded into the engine’s pierce stack like other sources.
- **Isolytic offense / defense** — `combat_begin` + `isolytic_damage` or `isolytic_defense`. Value-scale conventions ground-truthed 2026-07-16 (backlog #13, `tests/isolytic_value_scale.rs`): C#-style `%` placeholders (`{0:0.#%}`, `{1:#.#%}`) render the upstream number ×100, so the upstream value is already an engine-unit **fraction** and is never divided by 100 — regardless of the upstream `value_is_percentage` flag (Something To Prove: 68.1 → +6,810%; the old flag-driven ÷100 was 100× too small). Multi-stat texts reuse `values[0].chance` as the second placeholder `{1}` (catalog `value_source: "chance"`; Double Down: `value` = flat apex barrier, `chance` = isolytic defense fraction). Hardcoded-number texts pin `value_override` from the text (Isolytic Dampeners 1000% → 10.0; Interdimensional Threat family). Conditional self-debuffs ("Isolytic Defense is reduced by X% when fighting a battleship/explorer") emit negative seats gated by `condition_attacker_ship_type` → `AttackerShipTypeIs`. Only no-placeholder, no-hardcoded-number multi-stat texts (Black Market Armaments, Krenim Temporal Core, Static Displacer/Collider) keep the legacy flag-driven scale — unvalidated, documented in the audit doc; Replicated Honorguard Apex is a review-bucket noop (per-stat values unattributable).
- **Apex shred / barrier** — `combat_begin` + `apex_shred` / `apex_barrier`. Both are directional (2026-07-15 rewiring): attacker-crew `apex_shred` boosts the player's outbound apex factor, while attacker-crew `apex_barrier` is **defensive only** — condition-filtered seats raise the barrier term of the **counter-fire** apex factor (`attacker_apex_barrier_bonus_active`, `src/combat/abilities.rs`) and never shield the defender from the player's own fire. PvP-defender barrier seats fold into the defender stat at scenario build unconditionally (seat conditions are not evaluated there — documented approximation).
- **Critical Mitigation rating (e.g. U.S.S. Athena "Athena's Revenge")** — `combat_begin` + `crit_mitigation_rating`: a flat rating converted at resolution to the existing counter-fire crit-damage-reduction path via `reduction = CM / (CM + 50,000)`, always active. The formula is pinned by the official Remote Campus guide's worked example (rating 83,000 ⇒ 62.41% off the **full** critical damage); the resolver's 0.95 reduction clamp binds above rating 950,000.
- **Generic “when fighting hostiles” weapon damage (e.g. Gladius)** — `combat_begin` + `attack_multiplier` applied **unconditionally** in the sim (no hostile-only branch); see gap note below.
- **Combat start: armor/shield piercing or weapon damage** — Mapped to `combat_begin` + `pierce_bonus` or `attack_multiplier` with percentage flags set from text heuristics. **“Ignores X% of … shields” (2026-07-17 reclassification)** — Mapped to `shield_mitigation_bypass` (`AbilityEffect::ShieldMitigationBypassFraction`, the Harrison Sabotage outbound path), not pierce: bypass scales the target's shield mitigation and is inert against a shieldless target, while pierce is a fraction-scale additive damage-through term that would help everywhere. Sole live instance: U.S.S. Vengeance **Advanced Sabotage** (`2432056626`, upstream value 1 with a `{0:#.#%}` placeholder → 100% bypass), gated on the `breen_warship` hostile tag (Breen Warship / Elite / Primarch, `loca_id` 80600–80602). See `tests/vengeance_advanced_sabotage.rs`.
- **Upstream `values[]`** — The live (non-zero-tail) portion is a **per-level** curve: its length matches the ship's `max_level` (never the tier count — e.g. Enterprise-D: 60 live entries, 12 tiers; Augur: 45 live entries, 9 tiers), so index = level − 1. The normalizer emits `level_scaled_values` for every varying curve (truncated to max level) and the resolved ability magnitude scales with the requested ship level; constant curves stay a scalar `value`.

**Gaps:** **Accuracy** from ship hull abilities: catalog `effect_type` `accuracy` / `accuracy_bonus` at `combat_begin` only is summed by `sum_combat_begin_accuracy_from_ship_abilities` into attacker stats (not a crew `AbilityEffect`; see `ship_ability_resolve`). Other timings or accuracy tied to non-combat-begin windows are not modeled. Text conditions such as “when fighting Hostiles” are not modeled separately—the effect applies in all scenarios once the ship is loaded. Remaining ship `combat_noop` ids are inventoried in [SHIP_ABILITY_COMBAT_NOOP_AUDIT.md](SHIP_ABILITY_COMBAT_NOOP_AUDIT.md); hostile ids in [HOSTILE_ABILITY_COMBAT_NOOP_AUDIT.md](HOSTILE_ABILITY_COMBAT_NOOP_AUDIT.md).

#### Hostile hull abilities (data.stfc.space → defender counter-fire)

Hostile upstream `ability[]` rows use the same translation source as ships (`translations-ship_buffs.json`, `ship_ability_desc` keyed by row `loca_id`). They apply to **defender return fire**, not the player's crew.

1. **Catalog:** [data/upstream/data-stfc-space/hostile_ability_catalog.json](../data/upstream/data-stfc-space/hostile_ability_catalog.json) — one row per unique upstream ability id (regen: `python3 scripts/generate_full_hostile_ability_catalog.py`). Overrides: [hostile_ability_catalog_overrides.json](../data/upstream/data-stfc-space/hostile_ability_catalog_overrides.json).
2. **Storage:** [normalize_hostiles_stfc_space.rs](../src/bin/normalize_hostiles_stfc_space.rs) copies `ability[]` verbatim onto [HostileRecord](../src/data/hostile.rs).
3. **Scenario:** [scenario.rs](../src/optimizer/monte_carlo/scenario.rs) calls [`hostile_abilities_to_defender_crew`](../src/data/hostile_ability_resolve.rs) → `defender_crew` seats (`CrewSeat::Ship`, `AbilityClass::ShipAbility`).
4. **Resolver:** [`hostile_ability_effect_from_catalog`](../src/data/hostile_ability_resolve.rs) maps proc attack/pierce locally; other effect types delegate to [`ship_ability_effect_from_catalog`](../src/data/ship_ability_resolve.rs) where defender-safe.
5. **Combat loop:** Counter-fire reads defender `CombatBegin` / round effects from `defender_crew` (isolytic, apex barrier, proc multipliers, etc.) via the same effect accumulator as ship hull abilities. **Critical Training / Diverted Power (2026-07-07):** Critical Training (`2291206649`) emits `crit_chance` plus `crit_damage` and `hostile_crit_damage_floor` extra seats; Diverted Power (`2486538514`, `788454016`) emits `hostile_crit_damage_floor`. Counter-fire crit floors clamp after player hostile-crit-damage reduction and before hull-breach amplification, matching the outbound reduction → floor → hull-breach ordering. **Xindi (2026-06-16):** round-start `hostile_crit_damage_reduction` subtracts upstream magnitude in percentage points from the player's outbound crit *bonus* (value 25 → 2500% UI → −25 points, collapsing typical crit toward ×1.0 before Critical Damage Floor). Stacking seats sum reduction first. **`1271329828` (Doomed Species + Xindi Weaponry):** round-end `hostile_lethal_end_of_round` instant kill every round (particle beam; separate from the 6×100k weapon component). **`141924765` (Denticle Blade):** combat-start 30% proc gates counter-fire for weapon slot 5 (heavy artillery component stats). **Be Like Water / Xindi Might** (`1408273502`, `141924765`): Xindi Might lethal text is the 9×20B weapon only — no catalog lethal seat. **No Mercy** armadas: lethal every 8th round; assimilated = 100% prevent. **Defender-alive gate (2026-07-27):** every `hostile_lethal_end_of_round` seat is skipped when the hostile's post-round-end HHP is already ≤ 0 — the round loop resolves round end *before* its death check, so without the gate a kill landing on the interval round (Species 8472 at round 8, Q Trials Borg Defense Protocol α at every round) fired the dead hostile's beam and turned the win into a mutual-death loss. **Kemocite:** round-end +30% stack when not burning. **Fidelity pass (2026-07-08):** upstream `values[].chance: 1` now normalizes to 100% (was 1% — all 22 live proc-typed rows were effectively inert); `ProcAttackMultiplier` composes as `×(1 + value)` so catalog values are bonus fractions matching upstream texts; catalog entries accept `round_cap` ("for the first N rounds" → `RoundRange` seat condition); defender combat-begin `burning` seats roll onto the **player's** burning state (Persistence Hunter, 1% max-hull tick/round); `hostile_counter_pierce_multiplier` scales counter-fire pierce ×(1+X) (Pen of Kahless — pierce is fraction-scale in the additive damage-through factor, so a flat `pierce_bonus` would be inert); Psionic Assault maps to `round_start` `hostile_hyperthermic_decay`. Generator treats `{0:#.#%}` placeholder values as fractions (no ÷100). **Faction-gated lethal strikes (2026-07-08):** Tal Shiar / Mo'Kai / S31 Elite and Q Almost Omnipotent / Strike Down (`hostile_lethal_unless_attacker_faction`) instant-lose wrong hull-design factions at combat start (same early-return as Conqueror Borg beams); Q texts allow `uss_vengeance` by ship id; both Q abilities set `hostile_crit_damage_floor` 3.0; Strike Down adds `hostile_attacker_shield_mitigation_zero` (incoming SM forced to 0%). **Per-hit stacks (2026-07-08):** Critical Breach / Rising Fire (`DefenderOnHitStack`) push uncapped per-hit stacks lasting 2 rounds while the player is hull-breached / burning; stacks earned on hit N boost hit N+1 same round ("prior events only"); Critical Breach also sets crit floor 1.5. Companions Hole Puncher / Immolator apply combat-begin `hull_breach` / `burning` to the player for the rest of combat (`MAX_COMBAT_ROUNDS`). **Dilithium Destabilization (2026-07-08):** `hostile_lethal_combat_begin` rolls once per trial at combat begin from upstream `values[].chance` (0.9 / 0.3); on success, same instant-loss early return (`rounds_simulated == 0`); RNG only when a seat exists (after Denticle / Burning / HullBreach combat-begin rolls). **Energy-Dampening Field (2026-07-19):** Breen Warships (`hostile_shield_damage_routing`, 8 hostiles) route ALL outbound damage into the shield pool — the per-shot split, the round-end bonus/burning terms, and combat-end damage all use effective shield mitigation 1.0, with overflow past remaining SHP spilling to hull — and regenerate 25% of max SHP at the start of each round (clamped, no RNG). Resolved out of band at setup (`defender_shield_damage_routing_regen`). The per-hit officer/FT `ShieldMitigationBypassFraction` channel is ignored while routing is active ("cannot be altered by officers, Forbidden Tech"); only tag-gated `CrewSeat::Ship` bypass seats (Vengeance Advanced Sabotage vs `breen_warship`) fold into the routing override at setup as the designed counter. Approximations: burning/round-end damage rides the shield pool rather than ticking hull (so burn crews are under-credited when a counter keeps shields up), and the counter bypass applies only to weapon fire. See [HOSTILE_ABILITY_COMBAT_NOOP_AUDIT.md](HOSTILE_ABILITY_COMBAT_NOOP_AUDIT.md) and `tests/hostile_fidelity_new_mechanics.rs`.

**Shield Disruptors (2026-07-19):** loca 55049 resolves to `defender_on_hit_shield_mitigation_reduction` for all 31 carrier ids. A hostile weapon hit pushes a 0.10 additive-point reduction to the player's shield-mitigation fraction after that hit resolves; later hits in the same round see all prior stacks. The stacks use `DefenderOnHitStack` with the ungated `Always` trigger and `duration_rounds: 1`, so they are pruned before the next round. Shield mitigation is clamped to `[0, 1]` after subtracting stacks and before applying hostile bypass.

**Other hostile mechanics (not catalog ids):** Base stats/components on `HostileRecord`; Conqueror Borg resonance beams + Evolutionary Assimilation via curated `hostile_tags` ([HOSTILE_ABILITY_COMBAT_NOOP_AUDIT.md §1](HOSTILE_ABILITY_COMBAT_NOOP_AUDIT.md)). Attacker ship abilities that debuff hostiles (Crozier CDR, Track D2) remain in the **ship** catalog.

**Trace note:** `EventSource.hostile_ability_id` in combat traces labels synthetic mechanics (e.g. `{defender_id}_mitigation`) — not upstream catalog ids.

**Combat-begin and pre-combat stats:** Combat_begin effects are applied at the start of each round to a fresh per-round effect accumulator (see engine loop). They are not re-accumulated across rounds, so they behave as permanent pre-combat modifiers. The first round uses the same effective stats as later rounds (same accumulator build: combat_begin → round_start → attack → defense → round_end).

#### Sub-round and weapon-index ordering

The engine implements the canonical STFC client order (from community toolbox / combat logs):

1. **Start of round:** `START_ROUND` → hull repair window (`HULL_REPAIR_START` / `HULL_REPAIR_END`), once per round.
2. **Per sub-round (weapon index 0, 1, …):**
  - Officer/ship abilities for that sub-round (AttackPhase, DefensePhase with current weapon base).  
  - Forbidden tech and chaos tech buffs.  
  - Attacker fires weapon `i` (if present), then defender fires weapon `i` (if present).
3. **End of round:** `END_ROUND` → ability activation record, burning tick (1% of target max hull per round while burning active), regen, temporary-effect cleanup, then next round (max 100).

Combatants have an optional `weapons: Vec<WeaponStats>`; when empty, one weapon with the scalar `attack` is used (backward compatible). Trace events for attack/damage include optional `weapon_index` for parity with logs (see [combat_log_format.md](combat_log_format.md)).

### 3.7 Stacking Rules

- Same stat, same operator from different sources: all apply
- Resolution order: per category, `base × (1 + Σ pct) + Σ flat` (flat/pct order-independent within a category), then damage-channel multipliers, then caps/clamps
- `set` overrides everything (last `set` wins)
- `min` and `max` applied after all other operations

### 3.8 Extensibility & Validation

- Unknown effect types are logged as warnings and skipped (no crash)
- Unknown stats are stored but ignored by the combat engine
- On load, every officer definition is validated against the LCARS schema
- Officers with validation warnings are still usable, flagged in the UI
- This allows the community to define officers before the engine supports all their mechanics

---

## 4. Combat Engine

### 4.1 Design

The combat engine is the hot loop. Every design decision here affects throughput by millions of simulations.

The implemented entry points are functions such as `simulate_combat_with_defender_faction_and_defender_crew` in `src/combat/engine.rs`: they take resolved attacker/defender `[Combatant](../src/combat/types.rs)` values, crew context, a `[SimulationConfig](../src/combat/types.rs)` (seed, optional trace mode, chain carry-over hull damage), and return a `[SimulationResult](../src/combat/types.rs)`. Scenario building (ship + hostile + profile + LCARS resolution) lives in the data/optimizer layers before the hot loop runs.

Key design constraints:

- **Allocation behavior of the v2 hot loop**: scenario-invariant conditions are folded once during `PreCombatSetup` construction (`fold_static_condition` in [`src/combat/condition.rs`](../src/combat/condition.rs)). Per-round effect subsets use `ActiveMask` in [`src/combat/abilities.rs`](../src/combat/abilities.rs), a borrowed view that holds a `u64` bitmask for windows of at most 64 rows and allocates an index `Vec` only when a window has more than 64 rows and a dynamic condition rejects at least one. Monte Carlo workers reuse `CombatTrialScratch` ([`src/combat/engine.rs`](../src/combat/engine.rs)), whose doc comment states that repeated trials with `TraceMode::Off` perform no heap allocations; the SIMD outbound weapon path uses fixed four-lane stack arrays. The owned and `Cow` filter helpers (`filter_effects_by_condition`, `filter_effects_by_condition_borrowed`) still clone rows into a new `Vec` when a condition rejects. **What is measured:** the `hot_path_bench` binary ([`src/bin/hot_path_bench.rs`](../src/bin/hot_path_bench.rs)) built with the `bench-alloc-count` Cargo feature and run with `--allocations` counts allocator requests (calls and requested bytes, not live or peak heap) in a separate instrumented executable that cannot produce timing data. No test in the repository asserts a zero-allocation fight, and `tests/no_hot_loop_warnings.rs` is a source check on logging, not an allocation check. The last recorded counts, in the [2026-10-26 report](performance/2026-10-26.md), predate the v2 hot loop (#449) and show non-zero counts for the cases measured (for example 4 requests per fight for an empty crew over 100 rounds, and 687 for a status-effect fight over 40 rounds). Re-run `--allocations` on the current build for the current figures, and run release-mode benchmarks before proposing further allocation work.
- **No trait objects or dynamic dispatch in the inner loop**: abilities are resolved to a flat `BuffSet` before combat starts
- **Only abilities with per-round variance** (Nero's double shot, decay/accumulate effects) are evaluated inside the loop; static buffs are pre-computed
- **SplitMix64 PRNG**: ~0.8ns per call, passes BigCrush, deterministic per seed

### 4.2 Pre-combat Resolution

Before the fight loop begins, the runtime builds the LCARS officer model in-process from `officers.canonical.json` and upstream officer data, then resolves the selected crew into a `BuffSet`:

```
canonical officer data + upstream stats and ability names
    → in-process LCARS officer model → ResolvedAbilities → BuffSet
                                                        ├── static_buffs (applied once)
                                                        ├── per_round_effects (evaluated each round)
                                                        └── triggered_effects (evaluated on trigger)
```

The `generate_lcars` command can export that model as YAML for inspection or explicit file-based workflows. The default runtime does not require or load this generated export.

**Temporal Dreadnought phase alignment (2026-07-19):** Charged Quantum Hull Repair restores defender shields and hull to full at round start; Static Collider Cannon keeps its isolytic-damage seat and restores shields only. `HostileFullRegenUnlessAttackerShip` is resolved once at setup into full-pool round-start flags and is disabled when the attacker identifies as the Relativity (canonical slug `uss_relativity`, upstream id `442815157`, or normalized display name; its anti-shift hull abilities are always active but remain catalog `combat_noop`). A hostile killed during the attack phase does not reach another regeneration tick. Coverage: `tests/hostile_temporal_dreadnought_regen.rs`.

Static buffs (passive `stat_modify` with permanent duration) are folded into the ship's effective stats before round 1. Only dynamic effects remain in the loop.

### 4.3 Fight Loop

```
for each round (1..MAX_ROUNDS):
    1. Apply on_round_start effects (decay, accumulate, round-limited buffs)
    2. Compute player effective damage (base × modifiers × crit roll)
    3. Resolve extra_attack chances
    4. Apply damage to enemy (shields → mitigation → overflow → armor → hull)
    5. Check on_hit, on_critical, on_shield_break, on_kill triggers
    6. Compute enemy damage, apply to player
    7. Check on_receive_damage, on_hull_breach triggers
    8. Apply on_round_end effects
    9. Check termination (enemy hull ≤ 0, player hull ≤ 0, max rounds)
```

### 4.4 Output

A single fight returns `[SimulationResult](../src/combat/types.rs)` (serialized for API/replay when tracing is on):

```rust
pub struct SimulationResult {
    pub total_damage: f64,
    pub attacker_won: bool,
    pub winner_by_round_limit: bool,
    pub rounds_simulated: u32,
    pub attacker_hull_remaining: f64,
    pub defender_hull_remaining: f64,
    pub defender_shield_remaining: f64,
    pub attacker_shield_remaining: f64,
    pub events: Vec<CombatEvent>,
}
```

The Monte Carlo layer aggregates many `SimulationResult` values into win rate, hull remaining, R1 kill rate, etc. A minimal `[FightResult { won }](../src/combat/types.rs)` exists for tests/stubs only; it is not the combat engine’s real output.

**Round-limit outcome (2026-07-10):** when both ships survive to the configured round cap (`SimulationConfig::rounds`, clamped to `MAX_COMBAT_ROUNDS = 100`), the fight is a **timeout**: `winner_by_round_limit` is true and `attacker_won` is always false — in game a timed-out fight yields no kill/loot (the attacker survives but does not win), so there is no hull-comparison tiebreak. Read the historically-named flag as "ended by round limit". The optimizer layers count these as **stalls**, distinct from losses (see `distribution_for_crew` / chain `failed_on_stall`).

### 4.5 Target Throughput


| Metric                                                      | Target         |
| ----------------------------------------------------------- | -------------- |
| Single sim, single core                                     | < 1 μs         |
| Sims/sec, single core                                       | 2–5 million    |
| Sims/sec, 16 cores                                          | 30–80 million  |
| Full exhaustive sweep (current: all combos, user sim count) | ~3 min typical |
| Phase 1 scouting only (tiered strategy)                     | ~8 seconds     |
| Phase 1 + Phase 2 (tiered strategy)                         | ~16 seconds    |

### 4.6 Effect ownership, `CombatContext`, and defender-side crews

The combat loop always instantiates two [`Combatant`](../src/combat/types.rs) values in fixed roles: **attacker** (first) and **defender** (second). [`CombatContext`](../src/combat/abilities.rs) fields such as `defender_hull_pct`, `defender_faction`, and `defender_ship_type` describe **that geometry** (who is being shot in the primary outbound arc), not “the ship whose YAML file defined this effect.”

LCARS trigger mapping ([`effect_trigger_timing`](../src/lcars/resolver.rs)) attaches labels such as **self** vs **enemy** to [`TimingWindow`](../src/combat/abilities.rs) values (for example [`SelfShieldBreak`](../src/combat/abilities.rs) vs [`ShieldBreak`](../src/combat/abilities.rs)). In PvE today, “self” is consistently the **player attacker**; when a second officer-driven crew is attached to the defender (PvP-shaped defender or scripted tests), the engine must treat **effect owner** explicitly:

- **Effect owner**: the combatant whose [`CrewConfiguration`](../src/combat/abilities.rs) produced the [`ActiveAbilityEffect`](../src/combat/abilities.rs) row (attacker crew vs merged defender crew: hostile ship abilities + optional player-defender officers).
- **CombatContext**: still the global fight snapshot for condition gating (hull/shield fractions, factions, tags, assimilated flags for each side).

Future work when expanding defender officers: decide per mechanic whether “self” in LCARS is interpreted in the **author’s** hull frame (the defender’s ship when evaluating defender-owned rows) while keeping `CombatContext` as the single shared condition struct, vs introducing a parallel context or resolver pass. The prototype **inbound** path ([`simulate_combat_from_setup`](../src/combat/engine.rs)) applies defender-owned [`TimingWindow::DefensePhase`](../src/combat/abilities.rs) stacks when resolving **outbound** hits against the defender using the same round `CombatContext` as the attacker (correct for global gates like `defender_hull_pct`).

---

## 5. Player Profile & Bonus Layer

### 5.1 The Problem

Combat effectiveness depends on a massive stack of multiplicative and additive modifiers from non-officer sources: research trees, station buildings, reputation tiers, alliance research, artifacts, exocomps, forbidden tech, favors, and more. Scopely keeps adding new modifier sources.

### 5.2 Key Insight

Most bonuses collapse into the same handful of stats before combat. The player profile captures effective stat modifiers after all systems are applied.

### 5.3 Quick Mode (MVP)

Player enters their effective total bonuses from all non-officer sources:

```yaml
player_profile:
  name: "MyAccount"
  effective_bonuses:
    weapon_damage: 1.45       # +145% from all non-officer sources combined
    shield_hp: 1.30
    shield_mitigation: 0.05
    hull_hp: 1.55
    armor: 2500               # flat bonus
    crit_chance: 0.08
    crit_damage: 0.20
```

The engine applies these as a pre-combat modifier layer. This gets ~90% accuracy for ~10% of the implementation effort.

### 5.4 Advanced Mode (research, buildings, forbidden tech)

Research is implemented via a **research catalog** and merge into the profile. Synced research levels (`profiles/{id}/research.imported.json`, by `rid` and `level`) are looked up in `data/research_catalog.json`. Each record declares `level_value_mode`: imported `"snapshot"` records select the complete bonus at the owned rank; authored records default to `"cumulative"` and compose increments from levels 1 through the owned level. All catalog merge paths share this selection. Level zero contributes nothing, above-maximum levels use the final defined rank, and an empty or missing snapshot rank contributes nothing. Canonical overrides retain their independent `snapshot_by_level` semantics.

Only supported combat stats enter `profile.bonuses`; conditional rows use the matching faction, scenario, or timed-effect path. Grade-only `accuracy`, `armor_piercing`, and `shield_piercing` bonuses are merged after resolving the ship's preserved `grade`. Known grade 4+ receives research `2999437` (4-star Direct Hit); lower or unknown grade does not. These fractional bonuses scale distinct base stats before aggregate and per-weapon mitigation. The generic damage-through `pierce` channel is separate. Compound grade conditions and unsupported grade-gated stats remain unapplied rather than losing their restrictions.

Merge order is forbidden tech → buildings → research. **Forbidden/chaos tech** uses the equipped catalog fids for the selected owned ship. See §5. Apex research bonuses stack additively onto the player combatant with ship base apex values when building the scenario attacker. Morale-gated isolytic catalog rows use `stat: isolytic_damage` with `requires_morale: true` and compile to round-start conditional combat seats. See [data/README.md](../data/README.md) for the import pipeline and [research_conditional_routing.md](research_conditional_routing.md) for routing and regression coverage.

Itemized sources (conceptual; research/building/forbidden-tech are implemented as above):

```yaml
sources:
  - type: research
    tree: combat
    nodes:
      - { id: "weapon_dmg_1", level: 30, stat: weapon_damage, value: 0.45, operator: add }
  - type: building
    name: "Operations"
    level: 35
    bonuses:
      - { stat: hull_hp, value: 0.20, operator: add }
  - type: reputation
    faction: "Federation"
    tier: 5
    bonuses:
      - { stat: weapon_damage, value: 0.10, operator: add, condition: { vs_faction: "romulan" } }
  - type: exocomp
    bonuses:
      - { stat: crit_damage, value: 0.15, operator: add }
  - type: artifact
    bonuses:
      - { stat: shield_pierce, value: 0.05, operator: add }
  - type: forbidden_tech
    bonuses:
      - { stat: armor, value: 800, operator: add }
  - type: alliance_research
    bonuses:
      - { stat: weapon_damage, value: 0.12, operator: add }
```

### 5.5 Why Quick Mode First

Modeling every individual research node is a huge data entry burden and may not meaningfully change crew *rankings*. It shifts absolute numbers but the relative order of crews tends to stay stable. Quick mode is the pragmatic MVP; advanced mode follows if there's demand.

---

## 6. Optimizer Strategies

**Current implementation:** The optimizer supports six strategy names (`parse_strategy` and `is_supported_strategy_name` in `src/server/api/requests.rs`): `exhaustive`, `genetic`, `tiered`, `linear_eval`, `random_stratified` and `portfolio`. The strategy is chosen per request; the SPA defaults to **portfolio** (§6.3.1), and the server picks tiered or exhaustive itself when `strategy` is omitted — see below. An unrecognized name parses as exhaustive in `parse_strategy`. **Exhaustive:** full (or `max_candidates`-capped) candidate set from the crew generator, full `sims` Monte Carlo per crew, then rank (`strategy: "exhaustive"`). **Genetic:** `src/optimizer/genetic.rs` for very large spaces (`strategy: "genetic"`). **Tiered:** `src/optimizer/tiered.rs` — scout each candidate with fewer simulations (server default **500** per crew, overridable with `tiered_scout_sims`), then run the request’s full `sims` on the top **K** (default **20**, overridable with `tiered_top_k`) (`strategy: "tiered"`). **Linear eval:** `src/optimizer/linear_eval.rs` — rank all generated candidates by closed-form expected hull damage only; no Monte Carlo (`strategy: "linear_eval"`). **Portfolio:** `src/optimizer/portfolio.rs` — multi-lane discovery with racing, a quality-diversity archive and independent confirmation (`strategy: "portfolio"`, §6.3.1). **Random stratified:** `src/optimizer/random_stratified.rs` — random legal crews stratified across captain and below-decks families, then scout and confirm; kept as a baseline control (`strategy: "random_stratified"`). Tiered uses the request’s `ship_tier` / `ship_level` when building the shared scenario. Optional **`warm_start_crews`** prepends deduped crews before generated candidates (used by the SPA for local warm-start).

**Pipeline (non-genetic, registry-backed):** `CrewGenerator` → optional **pool narrowing** from `CrewSearchConstraints` (`narrow_officer_pools_for_constraints` in `src/optimizer/crew_generator.rs`) → all crews, or a draw of **`max_candidates`** crews that reaches every officer and prefers the best-ranked ones for the fight (`src/optimizer/crew_draw.rs`), with the officers of `bridge_must_include` and `below_decks_must_include` already in their seats → **`prepend_warm_start_dedupe`** → **`filter_candidates`** → optional **prefilter** (`prefilter_candidates` in `src/optimizer/mod.rs`) → Monte Carlo or tiered scout/confirm. Drawn crews already follow the constraints; **`filter_candidates`** checks all crews, warm-start crews included.

**Omitting `strategy` on `POST /api/optimize` and `POST /api/optimize/start`:** the server counts **effective** candidates with **`count_effective_optimize_candidates`** (`src/optimizer/mod.rs`) — generation from all eligible officers, warm start and constraint filter — and picks **tiered** when that count is at least **`TIERED_AUTO_THRESHOLD`** (400), otherwise **exhaustive** (`src/server/api/execution.rs`). The server never auto-picks portfolio; it runs only when the request, or the SPA's default, names it. With `heuristics_only` and no `strategy`, the server uses exhaustive without counting. Raw generation length alone is not used. The optimize response scenario includes **`effective_strategy`**, **`strategy_auto`**, and **`requested_strategy`** so clients can tell what ran.

**Prefilter (auto cap):** When there are more crews than the cap, six fights of every crew decide which ones stay, and the closed-form score of §6.2 breaks ties. If the client omits **`analytical_prefilter_keep`**, non-genetic paths may apply **`analytical_prefilter_keep_auto`**, which scales with candidate count and **`tiered_top_k`** and can tighten further when **`max_candidates`** is set (see `src/optimizer/mod.rs`).

### Single-fight objectives

Set `objective` on either optimize endpoint. The completed response reports the selection in `scenario.objective`. The [ranking code](../src/optimizer/ranking.rs) defines each metric. Larger values are better.

| Objective | Metric |
| --- | --- |
| `balanced` (default) | 80% win rate plus 20% mean surviving hull. The existing damage tie-break applies when no crew wins. |
| `win_rate` | Fraction of fights won. |
| `round_one` | Fraction of fights won in the first round. |
| `hull_remaining` | Mean fraction of starting hull left across all trials. Losses and round-limit outcomes contribute zero. |
| `damage_dealt` | One minus the mean fraction of enemy hull left across all trials. Overkill adds no credit. |
| `loot_per_kill` | Max loot per kill ranks token-limited attempts by win probability × primary loot from one kill. Losses and stalls pay zero. The estimate includes eligible officer bonuses and the ship's cargo limit across all drops. Faction reputation takes no cargo space and earns no loot score. Without a known drop, the result uses multiples of one unbuffed drop. The confidence interval reflects win probability only. Loops save the highest expected payout and use win rate for ladder clearance. |
| `loot_per_hull` | Single-fight effective loot per trip/hull: Renewal-Reward ratio `(win_rate * loot_per_kill) / (1 - avg_hull_remaining)` smoothly capped by effective primary cargo capacity `U * (1 - exp(-C_eff / U))`, or regularized repair efficiency when cargo capacity is unavailable. Keeps applicable loot and cargo officers eligible in pool filtering and beam search. |

The selected metric guides the prefilter, Monte Carlo promotion, racing, genetic selection, refinement, confirmation and ranking. For specialized objectives, final ties favor higher win rate, then surviving hull, then first-round kills. Optional result diversification can still reorder rows. Candidate generation keeps its existing heuristics. Specialized runs skip early exits and profile-wide learning based on the default score or win rate. They can use more scout trials. Warm starts and history are separated by objective.

Chain mode and linear evaluation retain their own scoring. The API rejects specialized objectives with either mode. In Loops, existing `no_hits` records remain win-rate records. Hull remaining has its own ladder. Its default viability test requires a 95% lower confidence bound of at least 70% hull.

The [scheduled optimizer benchmark](../.github/workflows/optimizer-method-bench.yml) checks the four specialized goals separately from the Balanced baseline. Each portfolio winner must finish within three percentage points of the best confirmed score for that matchup and seed. The reference crews get 32 times as many fights as the search, so small gaps are normal. The reference pool is bounded, so a pass does not establish a global optimum.

For a smaller local check, run this command in a checkout with the demo profile. The command fails if a comparison is missing or exceeds the limit. Use the rescore rows to compare finalists on a shared seed panel.

```sh
cargo run --release --locked --bin optimizer_method_bench -- \
  --methods portfolio --case saladin_t9_corvus --objective round_one \
  --seed-panel 7,13 --budget-mode equal-trials --trial-budget 10000 \
  --scout-sims 32 --sims 128 --top-k 8 --reference-sweep \
  --reference-max-crews 96 --reference-sims 256 --recall-top-k 8 \
  --max-objective-regret 0.03 --rescore-sims 1000
```

### 6.1 Monte Carlo Simulation

The baseline approach. Run N thousand iterations of a given crew vs. a given hostile, with RNG for crit rolls, proc chances, etc. Track win rate, average rounds to kill, average hull remaining, and R1 kill rate. Works well because STFC combat has meaningful randomness.

### 6.2 Analytical / Deterministic Solver

Reduce combat to closed-form math: expected damage per round given stats. Skip simulation entirely and just compute the answer. Dramatically faster, but only works for abilities without complex variance. Useful to order crews and to break ties. It underrates many winners, so it does not decide alone which crews to drop.

**Matchup priors (non-genetic paths):** Before the prefilter (`analytical_prefilter_keep` / auto), the optimizer sorts candidates by a composite score: closed-form [`expected_damage`](../src/optimizer/analytical.rs) plus small priors from [`src/optimizer/matchup_priors.rs`](../src/optimizer/matchup_priors.rs) (static LCARS gate hints vs the defender, encounter heuristics, overlap with client warm-start, persisted `optimize_history` reference crews when `optimize_cache_key` matches — reference crews are **not** prepended to the candidate list — and a **captain–bridge synergy tier** bump from canonical `Officer::group` + `officer`-slot abilities via [`bridge_synergy_prefilter_score`](../src/data/heuristics.rs)). The **genetic** strategy does not use this analytical sort.

**Hard pruning** (dropping candidates solely because static gates look “failed”) is intentionally not the default: it can remove true optima when conditions are unknown or abilities are mis-ranked analytically; a future explicit API flag could revisit this.

### 6.2.1 Linear eval (implemented)

**Strategy:** `linear_eval` (`src/optimizer/linear_eval.rs`). Generates the same candidate crews as exhaustive (warm-start, constraints, pool mode), evaluates each with [`expected_damage`](../src/optimizer/analytical.rs), and returns a ranked list — **no Monte Carlo**, no prefilter, no matchup priors in the sort key (pure expected hull damage).

**Use case:** Fast “which crew deals the most damage?” scouting over large officer pools before running tiered or exhaustive confirmation.

**API:** Response `engine` is `"linear_eval"`; each recommendation may include `expected_hull_damage`. Win-rate fields are zero. `chain` and `heuristics_only` are rejected at validation. Learned officer scores and optimize_history confirmation reuse are skipped.

**Known limitations:** Same as §6.2 analytical proxy — static stats only; ignores per-round dynamic abilities, morale, burning, defender return fire, and proc/crit variance beyond expectation. Not a win-rate predictor.

### 6.3 Tiered Simulation (implemented)

```
Phase 1: "Scouting"
  - Default 500 sims per crew (optional `tiered_scout_sims`, capped server-side)
  - All synergy combos + random sample of others
  - Rank scouts; promote top K (default 20, optional `tiered_top_k`)

Phase 2: "Confirmation"
  - Full `sims` (request) per promoted crew
  - Full statistical output (confidence intervals, percentiles)
  - Final ranking with error bars

Phase 3: "Deep Dive" (optional, user-triggered)
  - 100,000+ sims on top 10
  - Per-round damage distribution histograms
  - Sensitivity analysis (what if officer X is +1 rank?)
```

### 6.3.1 Portfolio (implemented)

**Strategy:** `portfolio` ([`src/optimizer/portfolio.rs`](../src/optimizer/portfolio.rs), `OptimizerStrategy::Portfolio`). A deterministic, budget-bounded pipeline that the SPA selects by default. `max_candidates` is the total number of crews that it tests: 4,096 when omitted, which is also the SPA's default. Half of those crews explore the officer pools and the other half climb from the best crews found so far (`CrewPlan`):

1. **Multi-lane exploration** over the scenario-eligible officer pools: optional `warm_start` crews, a six-beam LCARS diversity beam search ([`src/optimizer/beam.rs`](../src/optimizer/beam.rs); beams for damage, survivability, round-1 burst, sustain chain, anti-dodge and pierce, and captain diversity) and stratified random exploration ([`src/optimizer/random_stratified.rs`](../src/optimizer/random_stratified.rs)). Beam search only proposes legal crews; Monte Carlo remains the judge.
2. **Hyperband-style CRN racing** ([`src/optimizer/racing.rs`](../src/optimizer/racing.rs)): candidates advance through increasing trial rungs (`6 -> 18 -> 54 -> 144`, up to the scout cap) on a shared seed panel. About a third of them survive each rung, and survivors run only the incremental trials. Confidence-interval overlap retains borderline crews, and the strongest crew per captain stratum is protected in early rungs.
3. **Climbing rounds**: about twelve rounds of single-officer swaps, for any seat and any officer of the pools. Each round swaps officers of the two best crews so far (the best one, and the best one whose captain belongs to another group), races the new crews on the same seed panel, and hands its result to the next round.
4. **Quality-diversity archive** ([`src/optimizer/qd_archive.rs`](../src/optimizer/qd_archive.rs)): a MAP-Elites archive over every raced crew that keeps the best crew per `(captain_group, speed_bucket, survival_bucket)` cell so finalists do not collapse onto one captain archetype.
5. **Independent-seed confirmation**: finalists (global leaders plus diverse archive elites) are re-run on a decorrelated seed (`portfolio_confirmation_seed`), so racing selection noise does not enter reported win rates.

**Why half climbs, and why 4,096:** adding random and beam crews alone finds better crews slowly, because a strong crew needs up to ten officers that fit together. Swapping one officer at a time on the best crews reaches them with far fewer fights. Measured on 40 validation fights that played no part in the tuning (two seeds each, finalists scored again with 20,000 fights; regret is the distance to the best crew that any of the searches found):

| Search | Crews | Mean score | Mean regret | Racing fights |
| --- | ---: | ---: | ---: | ---: |
| Single neighborhood pass (before) | 256 + 96 | 0.853 | 0.097 | 20,000 |
| Single neighborhood pass (before) | 4,096 + 180 | 0.900 | 0.050 | 167,000 |
| Climbing rounds | 256 | 0.887 | 0.063 | 17,000 |
| Climbing rounds | 4,096 | 0.948 | 0.002 | 86,000 |
| Climbing rounds | 8,192 | 0.948 | 0.002 | 156,000 |

With 4,096 crews the climbing search found a better crew than the earlier default of 256 in 76 of the 80 searches, and an equal one (within 0.002) in the other 4. More crews still help in a few hard matchups. The price is variety: the ten best rows are closer variants of one crew than before, with 1.3 different captains on average instead of 2.2. The best crews of other captain groups still get their confirmation fights through the archive.

**Opt-in deep search:** `search_effort: "deep"` on the optimize request (values `standard` or `deep`, `SEARCH_EFFORT_VALUES` in `src/server/api/requests.rs`; `standard` or omitted is the default) adds a deep-polish stage ([`src/optimizer/deep_polish.rs`](../src/optimizer/deep_polish.rs)). It hill-climbs the top raced crews and the best crew of each captain group: it races each incumbent against its single-slot, bridge-pair and captain-plus-partner neighbors, accepts a challenger only if it also beats the incumbent on a fresh verification seed panel, and repeats until no tested move helps. With the default number of crews it takes about 2-7 times as long (median 3, on 21 loop fights), which is what the SPA's label says. Reported scores still come from the portfolio's independent confirmation, not from the polish stage.

**Related passes:** local refinement ([`src/optimizer/refinement.rs`](../src/optimizer/refinement.rs)) is a separate opt-in step on the tiered and genetic paths (`local_refinement`); Pareto tags ([`src/optimizer/pareto.rs`](../src/optimizer/pareto.rs)) annotate every optimize response without reordering it.

### 6.4 Hill Climbing

Start with a random crew, try swapping one officer at a time, keep the swap if it improves your score, repeat until no single swap helps. Simple and fast, but can get trapped in local optima (a crew that can't be improved by changing one officer, but swapping two simultaneously would find something better).

Mitigations: random restarts, beam search (track top N candidates in parallel).

### 6.5 Genetic Algorithm

**Implemented.** For large search spaces (especially with multiple below-decks slots where exhaustive search is impractical):

1. Build officer pools (same as crew generator) and initialize a random population of valid crews.
2. Score each via Monte Carlo (configurable sims per evaluation).
3. Tournament selection, crossover (distinct officers), mutation, elitism.
4. Iterate for a fixed number of generations or until stagnation.
5. Final Monte Carlo pass on top candidates with requested sim count; rank and return.

Select by sending `"strategy": "genetic"` in the optimize API request. Response `engine` will be `"genetic"`. Converges on good solutions much faster than exhaustive search, at the cost of potentially missing the global optimum.

### 6.6 Simulated Annealing

Like hill climbing but with a "temperature" parameter that allows occasionally accepting worse solutions early on, helping escape local optima. Temperature cools over time, gradually locking in. Good middle ground between hill climbing and genetic algorithms.

### 6.7 Bayesian Optimization

Builds a probabilistic model of which crew configurations are likely to score well and strategically picks the next crew to test based on where the model is most uncertain. Very sample-efficient — useful when each simulation is expensive or the search space is vast.

### 6.8 Recommended Approach

**Current:** The workspace UI defaults to **portfolio** (`optimizerStrategy: "portfolio"` in `frontend/src/lib/useOptimizerSettings.ts`); omitting `strategy` on optimize lets the **server auto-pick** tiered vs exhaustive from **effective** candidate count (after constraints and warm-start). Use **`strategy: "genetic"`** for huge below-decks exploration spaces. **Tiered** supports optional `tiered_scout_sims` / `tiered_top_k` and **`warm_start_crews`**. Tiered and exhaustive can apply the **prefilter** (explicit `analytical_prefilter_keep` or **`analytical_prefilter_keep_auto`** when omitted). The SPA persists last winning crews in **localStorage** with a versioned key (`frontend/src/lib/optimizeWarmStart.ts`, **SCHEMA** bumps invalidate stale entries). **Planned:** richer synergy ordering inside tiered and deeper “deep dive” tooling (§6.3 phase 3) as first-class UI.

### 6.9 Sensitivity Analysis (stat-level Δ-on-outcome)

**Implemented.** For a fixed scenario (crew + ship + research + hostile + profile + support buffs), rank in-game stats by their measured Δ on a chosen outcome metric — answering "which stat, if it were higher right now, would matter most." Surfaced as the async job `POST /api/sensitivity/start` (progress over SSE), CLI `kobayashi sensitivity`, and the `/sensitivity` SPA page. Engine: [`src/optimizer/sensitivity.rs`](../src/optimizer/sensitivity.rs); perturbation hook: [`src/combat/perturb.rs`](../src/combat/perturb.rs).

**Perturbation model.** A stat is perturbed by mutating one of two pieces of resolved state immediately before `build_combat_setup` / `simulate_combat_from_setup`:

- `Combatant` (attacker) for HP, crit, isolytic, apex, shield mitigation, `crit_damage_floor`, and the four mitigation components (`armor`, `shield_deflection`, `dodge`, `damage_reduction`). The aggregated `mitigation` scalar is kept in sync as a back-compat fallback.
- `HostileMitigationParams::base_attacker_stats` embedded in the defender's `Combatant` for armor piercing, shield piercing, and accuracy (these feed the component-based mitigation calc in [`mitigation_breakdown`](../src/combat/mitigation.rs)).

The catalog covers 18 stats. `crit_damage_reduction` was previously included as a 19th but is no longer perturbable — it had no natural home as a resolved-once `Combatant` scalar (CDR is a per-round-summed value gated by seat duration windows; see [`hostile_crit_damage_reduction_active_at_round`](../src/combat/abilities.rs)), so supporting it required a perturb-only field on `Combatant` plus a special engine branch. The bookkeeping was sensitivity-only infrastructure leaking into the combat engine for a single stat that, in practice, often had a 95% CI crossing zero and produced no actionable answer (CDR investment is discrete: you have Crozier / Borg OT / etc. or you don't, not a continuous knob).

**Method.** One stat at a time (OAT) with paired Common Random Numbers — baseline run uses seeds `s0..s0+N`, each perturbed run uses the *same* seeds. We compute per-seed Δ, then a 95% paired t-interval (large-N normal approximation, `z = 1.959963…`). When a perturbation changes a branch (e.g. extra crit triggers an extra weapon roll), downstream RNG draws *diverge* from the baseline for that seed — pairing still helps because the initial state is shared, but variance reduction is partial. The reported CI reflects whatever variance survives.

**Resolved modeling limitations:**

- ~~`armor`, `shield_deflection`, `dodge`, `damage_reduction` collapse into one `Combatant.mitigation` scalar in `apply_profile_to_attacker`, so the v1 sensitivity catalog exposes a single aggregated `mitigation` row instead of four separate ones.~~ **Resolved.** Each component is tracked as its own `Combatant` field; the inbound counter-fire path in `engine.rs` applies ship-type coefficients (`c_armor·armor + c_shield·shield_deflection + c_dodge·(dodge + dodge_bonus) + damage_reduction + mitigation_additive`). Sensitivity catalog exposes four `StatKey` variants (`Armor`, `ShieldDeflection`, `Dodge`, `DamageReduction`).
- ~~Critical Damage Floor research feeds the same `crit_damage` engine field as headline crit damage; no separate floor clamp is modeled.~~ **Resolved.** The 4 "Critical Damage Floor" research nodes route to a dedicated `crit_damage_floor` profile key; [`Combatant::crit_damage_floor`](../src/combat/types.rs) is populated separately from `crit_multiplier`. The per-shot resolution in [`resolve_vehicle_weapon_crit`](../src/combat/crit.rs) applies the clamp `effective = max(reduced, floor)` AFTER attacker-outbound crit-damage reduction and BEFORE hull-breach amplification (hull breach is an amplification on the reduced+floored base, not on the raw multiplier). The clamp activates whenever an attacker-outbound crit-damage reduction is present — currently sourced from PvP opponent profiles' `player_crit_damage_reduction` via a `HostileCritDamageReduction` seat on the defender's crew (see [scenario.rs](../src/optimizer/monte_carlo/scenario.rs)). In PvE with no opponent-side CDR, the floor is dormant and the unclamped multiplier flows through (regression-guarded). Exposed as `StatKey::CritDamageFloor` in the sensitivity catalog (additive perturbation, default δ = 0.10).

### 6.9.1 Morris-method screening (random trajectories, μ\* / σ)

**Implemented.** Where v1 OAT perturbs one stat at a time from a fixed baseline, Morris draws `r` random **trajectories** through stat space and reports interaction-aware statistics. Surfaced as the async job `POST /api/sensitivity/morris/start`, CLI `kobayashi morris-sensitivity`, and a method toggle on the `/sensitivity` SPA page. Engine: [`src/optimizer/sensitivity_morris.rs`](../src/optimizer/sensitivity_morris.rs).

**Trajectory definition.** For each trajectory r ∈ [0, R):

1. Derive a permutation π of the `k` stats from `trajectory_seed = base_seed ⊕ r·golden64` via SplitMix64-driven Fisher-Yates.
2. Visit `k + 1` points by **cumulatively** applying perturbations in the order π[0], π[1], …, π[k−1]. Point 0 is the baseline; point j is the state with the first `j` perturbations applied (the same `apply_perturbation` hook used by OAT, called repeatedly — additive deltas accumulate, multiplicative deltas compound, clamped stats clamp at each step).
3. At each point, run `num_sims` paired-CRN sims using seeds `crn_base + i` (same `crn_base` for all k+1 points → strong pairing within the trajectory; different trajectories use disjoint seed ranges so they are independent samples).
4. The elementary effect for the stat introduced at step j is `EE = (ȳ_j − ȳ_{j−1}) / δ_{π[j−1]}`, where `ȳ_j` is the mean metric value at point j.

Across `r` trajectories each stat collects exactly `r` EE samples.

**Aggregation.** Per stat:

- **μ\*** = `mean(|EE|)` — importance, robust to sign cancellation.
- **μ** = `mean(EE)` — signed direction (positive ⇒ increasing the stat helps the attacker, under the same sign convention as v1).
- **σ** = sample std of `EE` (denominator `r − 1`) — interaction signal. High σ relative to μ\* means the stat's effect depends on the values of previously-perturbed stats.
- A 95% normal CI on μ\* is reported using the std of `|EE|` and `n = r`.

**Compute budget.** `r × (k + 1) × num_sims` engine calls. Defaults `r = 10`, `num_sims = 200`, `k = 15` → ~32k sims, comparable to the v1 OAT default of `(k+1) × 2000`.

**Caveats and limits.**

- Morris is a **screening** method. σ flags stats whose effect depends on other stats but does **not** identify which specific pairs interact; the SPA UI surfaces a heuristic "Interacts?" dot when `σ > 0.5 × μ\*`. Use the Sobol method below when pairwise variance decomposition is needed.
- Same engine limitations as v1 OAT apply (`crit_damage_reduction` is not in the perturbable catalog — see § 6.9 for why).
- Cumulative perturbation on clamped stats (e.g. `Mitigation` clamps to `[0, 1]`) is mildly order-dependent if an intermediate step hits the clamp. With default per-stat δs (≤ 0.10 on a [0, 1] scale) this is rare and treated as part of the model's inherent variance — the determinism property is preserved per seed.

For first-order, total-order, and pairwise indices, see the Sobol method in § 6.9.2.

### 6.9.2 Sobol variance decomposition (Saltelli design, S_i / S_T_i / S_ij)

**Implemented.** Where Morris reports interaction-aware heuristics (μ\* / σ), Sobol decomposes the variance of the outcome metric into per-stat contributions and reports first-order, total-order, and (opt-in) pairwise indices. Surfaced as the async job `POST /api/sensitivity/sobol/start`, CLI `kobayashi sobol-sensitivity`, and a method toggle on the `/sensitivity` SPA page. Engine: [`src/optimizer/sensitivity_sobol.rs`](../src/optimizer/sensitivity_sobol.rs).

**Saltelli sample design.** Two independent N×k uniform sample matrices `A` and `B` are drawn from `[0, 1]^k` via SplitMix64. For each input `i`, the swapped matrix `A_B^(i)` is `A` with column `i` replaced by B's column `i`. The combat model is evaluated on every row of `A`, `B`, and each `A_B^(i)`. The `[0, 1]` coordinate `u_i` is mapped to a perturbation `δ_i ∈ [0, 2 · base_δ_i]` (uniform; expected δ = base_δ_i). The same `apply_perturbation` hook used by OAT and Morris applies the perturbations cumulatively.

**Jansen 1999 estimators.** For each stat `i`:

```text
V(Y)   ≈ Var(f(A) ∪ f(B))                           (combined-sample estimator)
V_i    ≈ (1/N) Σ f(B)_j · (f(A_B^(i))_j − f(A)_j)
V_T_i  ≈ (1/2N) Σ (f(A)_j − f(A_B^(i))_j)²
S_i    = V_i / V(Y)         (clamped to [0, ∞) for display)
S_T_i  = V_T_i / V(Y)        (lower-bounded at 0)
```

The Jansen total-order estimator is the recommended robust choice — positive by construction and well-behaved when V(Y) is small.

**CRN pairing.** Row `j` of `A` and row `j` of `A_B^(i)` differ only in column `i`. The combat sim uses the **same** seed for both — any noise unrelated to the parameter swap cancels in the estimator. Rows of `B` use a disjoint seed range so they sample independent combat outcomes.

**Bootstrap CIs.** 95% confidence intervals on every reported index are produced by resampling rows with replacement and recomputing the estimators (default 200 resamples). No additional engine calls.

**Pairwise indices (opt-in via `include_pairwise: true`).** For every distinct pair `(i, j)` with `i < j` in `StatKey::ALL` order, build a third swapped matrix `A_B^(ij)` (A with columns `i` *and* `j` replaced from B) and evaluate the model on its N rows. The "closed" second-order variance `V_c_ij ≈ (1/N) Σ f(B)_r · (f(A_B^(ij))_r − f(A)_r)` includes both main effects and the interaction; subtracting the cached single-stat estimators yields the **pure** pairwise contribution:

```text
V_ij = V_c_ij − V_i − V_j
S_ij = V_ij / V(Y)         (clamped to [0, 1] for display)
```

CRN seed for row `r` of `A_B^(ij)` matches row `r` of `A` and of every `A_B^(*)` matrix, so all five vectors (A, B, A_B^(i), A_B^(j), A_B^(ij)) share the same combat seed per row and the bootstrap can resample row indices coherently across them.

**Compute budget.** `N × (k + 2)` engine calls for first/total-order, plus `N × k(k − 1)/2` extra when `include_pairwise` is set. Defaults `N = 512`, `k = 18` → ~10k sims first-order (~88k all-in with pairwise; ~8.6× multiplier). Still **cheaper** than Morris (~32k) and OAT (~32k) for the first-order-only mode; pairwise is opt-in for users who specifically want to find interacting stat pairs.

**Caveats and limits.**

- **Finite-sample noise.** All three estimators (S_1, S_T, S_ij) can return small negative values when V(Y) is tiny or the parameter has essentially no effect; we clamp to 0 for display. The bootstrap CIs reflect the actual estimator variance.
- **Input-distribution dependence.** S_i / S_T_i are defined relative to the chosen input distribution; here that's uniform δ ∈ [0, 2 · base_δ]. Rankings are robust to this choice; absolute values shift if you widen or narrow the per-stat range via the `deltas` override.

---

## 7. Synergy System

### 7.1 Overview

Synergies are a first-class concept in KOBAYASHI. They serve two purposes: guiding the optimizer to try promising combinations first, and helping the player understand *why* certain crews work well together.

**HTTP surface:** There is no `/api/synergies` (or “learn synergies”) route wired in the server today. Synergy-related types and logic live in the Rust data layer (e.g. `src/data/synergy.rs`) and UI concepts; exposing a REST API for synergy graphs or learning would be additive.

### 7.2 Manual Synergies

Known mechanical synergies, tagged by the community:

```yaml
synergies:
  - id: "khan_marcus_pierce"
    name: "Shield Breaker"
    officers: [khan, marcus]
    mechanism: "Both add shield_pierce — stacks to ~45%"
    priority: high

  - id: "khan_nero_burst"
    name: "Alpha Strike"
    officers: [khan, nero]
    mechanism: "Shield pierce + double shot = massive R1 burst"
    priority: high

  - id: "botany_bay_group"
    name: "Botany Bay Crew"
    officers: [khan, harrison, mudd]
    mechanism: "Group bonus: +10% to all abilities"
    group: "Botany Bay"
    bonus:
      - type: stat_modify
        stat: all_ability_values
        operator: multiply
        value: 1.10
        condition:
          min_group_members: 2
```

### 7.3 Learned Synergies

After running a large batch of simulations, KOBAYASHI analyzes which officer *pairs* appear in top-performing crews disproportionately often vs. random baseline. This builds a co-occurrence matrix:

```rust
pub struct SynergyIndex {
    manual: Vec<SynergyTag>,
    learned: CoOccurrenceMatrix,  // built from past simulation runs
}

impl SynergyIndex {
    /// After a batch run, find officer pairs that co-occur
    /// in top-N results more often than chance predicts
    pub fn learn_from_results(&mut self, results: &[RankedCrew]) { ... }
}
```

Over time, this discovers synergies the player (or the community) didn't know about.

### 7.4 Synergy-Prioritized Search

The crew generator yields combinations in priority order:

1. Synergy-tagged combos (manual + learned, high priority first)
2. High-tier officers in novel combinations
3. Exhaustive remainder (if enabled)

This front-loads the most promising candidates, meaning even if the user cancels a long optimization run early, they likely already have the best results.

---

## 8. Parallelism & Performance

### 8.1 Architecture

Each simulation is independent — the problem is embarrassingly parallel. KOBAYASHI uses Rayon's work-stealing thread pool to distribute crew combos across all cores.

- Each thread owns its own PRNG instance (seeded deterministically from crew index)
- Lock-free result collection (e.g. via channel or shared output)
- **Optimize job progress:** `GET /api/optimize/status/:job_id` returns JSON snapshots; `GET /api/optimize/jobs/:job_id/stream` pushes **Server-Sent Events** until the job completes or errors. Synchronous `POST /api/optimize` still returns one final JSON response when it finishes. There is no WebSocket API.

### 8.2 Scaling Estimates

For ~280 officers with 3 crew slots. **Current optimizer:** **portfolio** is the SPA default and **tiered** (scout → confirm top K) is the server's auto-routing choice for large spaces when `strategy` is omitted; **exhaustive** / sampled sweep via `strategy: "exhaustive"`; **genetic** via `strategy: "genetic"` for very large spaces.


| Scenario                   | Combos   | Sims                        | Total Sims | Time (16 cores)                     |
| -------------------------- | -------- | --------------------------- | ---------- | ----------------------------------- |
| Full sweep (current)       | ~800K    | user choice (e.g. 10K each) | e.g. 8B    | ~3 min typical                      |
| Tiered scout (implemented) | ~800K    | default 500 each (tunable)  | ~400M      | order of ~8s scale (hardware-bound) |
| Tiered confirm top K       | ≤K       | full `sims` each            | K × sims   | dominates wall time for large sims  |
| With 5 below-decks         | billions | —                           | —          | genetic (use `strategy: "genetic"`) |


### 8.3 PRNG Choice

SplitMix64: ~0.8ns per call, passes BigCrush, deterministic, trivially seedable per thread. Reproducible results across runs (same seed → same fight outcome).

---

## 9. Data Maintenance & User Roster Import

### 9.1 Maintainer-Curated Global Officer Catalog

The canonical officer catalog (full inventory of available officers and their tier-by-tier skill progression) is maintained by project maintainers. Updates are applied manually when new officers are added to STFC.

### 9.2 User-Owned Roster Import

User-specific roster data (which officers a player owns, with current tier/level) is a separate dataset and should be importable to personalize simulation output.

Accepted source formats can include exported data from community tools such as Spocks.club.

**Simulator sync with officer tools:** When an imported roster (or stfc-mod sync) is available, the simulator uses **per-officer tier** from that roster when resolving LCARS abilities. Ability values (e.g. scaling with rank: `value_at_rank`, `chance_at_rank`) are computed using each officer's tier, so simulation results (static buffs, proc chances, phase effects) match the player's actual officer levels. The same roster data is used for officer list filtering, candidate generation, and resolution; sim results are aligned with stfc-mod (or imported roster) when sync is used.

### 9.3 Maintainer Data-Maintenance Process

Global officer catalog updates are maintained in `data/officers/officers.canonical.json`. The runtime builds its LCARS officer model from that catalog and upstream officer data. The generated YAML export is optional and intended for inspection or explicit file-based workflows.

```
1. Edit the officer and ability data in `data/officers/officers.canonical.json`. After refreshing upstream officer data, run `python3 scripts/normalize_officer_id_strings.py` when required by that pipeline.
2. Validate with `kobayashi validate data/officers`.
3. Run simulation and regression checks to confirm no unintended behavior changes.
4. Optionally export the in-process model for inspection with `cargo xtask regen-lcars`.
5. Review and commit the canonical data changes and any intentional export changes.
```

### 9.4 Community Contribution

Contributors can propose new or corrected officer definitions by changing the canonical catalog. The runtime converts that catalog to the LCARS model; schema and data validation check the supported structure and mechanics.

---

## 10. Frontend & UI

### 10.1 Delivery

The frontend is a React app, built to static files (`npm run build` in `frontend/`). It is **not embedded** in the Rust binary: the server serves it from the filesystem (`frontend/dist` or `dist`) under the discovered runtime asset root. No separate frontend dev server is needed for production; the same server serves both the API and the SPA.

### 10.2 Styling

LCARS-inspired UI aesthetic: the iconic Star Trek computer interface with rounded rectangles, orange/purple/blue color blocks, and Federation typography. The dashboard should feel like operating a starship's tactical console.

### 10.3 Key Components


| Component             | Purpose                                                                                   |
| --------------------- | ----------------------------------------------------------------------------------------- |
| **CrewBuilder**       | Drag-and-drop crew assembly with slot constraints                                         |
| **SimResults**        | Results table + charts, sortable by multiple metrics                                      |
| **FightReplay**       | Round-by-round visual replay of a sample fight                                            |
| **SynergyGraph**      | Network visualization of officer synergies (nodes = officers, edges = synergy strength)   |
| **RosterImportPanel** | Import player-owned officer list (tier/level) for personalization                         |
| **PlayerProfile**     | Quick mode bonus entry + advanced mode source editor                                      |
| **OptimizePanel**     | Optimization config (strategy, default portfolio; sims, max crews, tiered scout/top-K for tiered and portfolio, deep-search toggle for portfolio, constraints, chain grind) + live progress |
| **GuidedModePanel**   | Roster-backed scenario → crew → run → results walkthrough that hides advanced optimizer controls |


### 10.4 API

**Canonical contract:** OpenAPI is served at `**GET /api/openapi.yaml`** and `**GET /api/openapi.json**`. The bundled document is maintained as `[docs/openapi/kobayashi-openapi.yaml](../docs/openapi/kobayashi-openapi.yaml)` and wired through `[src/server/openapi.rs](../src/server/openapi.rs)`. Prefer those definitions over this summary; routes evolve in `src/server/routes.rs`.

**Primary endpoints (illustrative):**


| Method        | Path                                           | Role                                                               |
| ------------- | ---------------------------------------------- | ------------------------------------------------------------------ |
| `POST`        | `/api/simulate`                                | Monte Carlo for one crew                                           |
| `POST`        | `/api/optimize`                                | Optimize (blocking until done); CPU-bound work in `spawn_blocking` |
| `POST`        | `/api/optimize/start`                          | Start background optimize job                                      |
| `GET`         | `/api/optimize/status/:job_id`                 | Poll job status (JSON)                                             |
| `GET`         | `/api/optimize/jobs/:job_id/stream`            | SSE stream of job status until done/error                          |
| `POST`        | `/api/optimize/jobs/:job_id/cancel`            | Request cancellation                                               |
| `GET`         | `/api/sync/status`                             | stfc-mod / sync state                                              |
| `POST`        | `/api/sync/ingress`                            | Sync payload ingress                                               |
| `GET` / `PUT` | `/api/profile`                                 | Active player profile                                              |
| `GET`         | `/api/officers`, `/api/ships`, `/api/hostiles` | Catalogs                                                           |


Also exposed: health, mechanics coverage, officer resolved view, ship tiers/levels, data version, forbidden-tech catalog, profile/buildings and research summaries, profiles CRUD + zip export/import, presets, heuristics list, optimize estimate/replay-seed, compare crews, large-body import routes, etc. Requests may pass through API-key middleware (`src/server/api_key.rs`).

---

## 11. Project Structure

```
kobayashi/
├── Cargo.toml
├── README.md
├── data/
│   ├── officers/                    # canonical catalog plus optional LCARS YAML export
│   │   ├── officers.canonical.json  # maintained officer ability catalog
│   │   ├── officers.lcars.yaml      # optional generated export for inspection/file workflows
│   │   ├── id_registry.json
│   │   └── name_aliases.json
│   ├── ships_extended/              # index.json + per-ship JSON (extended tiers/levels)
│   ├── hostiles/                    # index.json + per-hostile JSON
│   ├── buildings/                   # index.json + per-building JSON
│   ├── heuristics/                  # *.txt optimizer seed lists
│   ├── research_catalog.json
│   ├── registry.json                # top-level loader registry
│   ├── import/                      # user-imported roster payloads
│   └── profiles/                    # per-profile trees (YAML/JSON import state)
│
├── src/
│   ├── lib.rs
│   ├── main.rs
│   ├── cli.rs
│   │
│   ├── data/                        # loader, registry, ship, hostile, officer, profile, import, …
│   ├── lcars/
│   │   ├── mod.rs
│   │   ├── parser.rs                # YAML → LCARS structs; directory load
│   │   └── resolver.rs              # LCARS → BuffSet + validation helpers
│   │
│   ├── combat/
│   │   ├── mod.rs
│   │   ├── engine.rs                # Fight loop (hot path)
│   │   ├── abilities.rs             # Effect evaluation, triggers
│   │   ├── stacking.rs              # Per-category composition (base/pct/flat)
│   │   ├── effect_accumulator.rs    # Channel multipliers + caps
│   │   ├── damage.rs, mitigation.rs, condition.rs, types.rs, events.rs, rng.rs, …
│   │
│   ├── optimizer/
│   │   ├── mod.rs
│   │   ├── crew_generator.rs
│   │   ├── genetic.rs, tiered.rs, analytical.rs, ranking.rs
│   │   ├── chain.rs, constraints.rs
│   │   └── monte_carlo/             # scenario, simulation, compare_crews, crew_resolution, …
│   │
│   ├── parallel/
│   │   ├── mod.rs, pool.rs, batch.rs, progress.rs
│   │
│   └── server/
│       ├── mod.rs                   # Multi-thread Tokio runtime + axum::serve
│       ├── routes.rs                # Axum router; spawn_blocking for CPU routes
│       ├── api.rs, api/             # Handlers, request types, execution helpers
│       ├── openapi.rs               # OpenAPI document for /api/openapi.{yaml,json}
│       ├── sync.rs                  # stfc-mod sync ingress/status
│       ├── api_key.rs, profile_backup.rs, static_files.rs
│
├── frontend/
│   ├── package.json
│   ├── src/ …
│   └── dist/                        # Built SPA → served from disk (tower-http + fallback)
│
└── tests/
    ├── …
    └── fixtures/
        ├── officers/
        └── recorded_fights/
```

---

## 12. Dependencies

Core backend crates (versions and the full dependency set live in `Cargo.toml`):

- **axum** — HTTP router and handlers (0.7)
- **tokio** — async runtime (`spawn_blocking` for simulate/optimize)
- **tower-http** — static file serving, compression for `frontend/dist`
- **tokio-stream** — SSE for optimize job progress stream
- **rayon** — parallel Monte Carlo / optimizer work-stealing pool
- **serde** / **serde_json** / **serde_yaml** — data + LCARS YAML
- **clap** — CLI
- **tracing** / **tracing-subscriber** — logging
- **zip**, **calamine**, **csv**, **chrono**, **uuid**, **futures-util**, **getrandom** — import, profiles, utilities

The combat engine uses a built-in **SplitMix64** implementation (not `rand` on the hot path for fight resolution).

---

## 13. Open Questions & Future Work

### Open Questions

- **Combat formula accuracy**: STFC's exact formulas aren't public. The engine needs validation against recorded in-game fights. How many recorded fights do we need for confidence?
- **Below-decks slot count**: Real STFC has 2–3 below-decks slots depending on ship tier. This explodes the search space. When do we switch from exhaustive to genetic?
- **Hostile-specific mechanics**: Borg, Eclipse, Swarm, Armada bosses all have special behaviors. How deeply do we model these in LCARS vs. hardcoding?
- **Ability interaction edge cases**: Do some abilities interact in non-obvious ways that LCARS's stacking rules don't capture? Need community testing.

### Future Work

- **Chain grinding (simulator)**: Implemented in the optimizer as an optional mode: **N** consecutive wins against the **same** hostile template; **attacker hull HP carries** between links; **attacker shields reset to full** at the start of each new fight (models fast post-fight shield regen). Ranking is **lexicographic**: primary = Wilson-scored chain completion rate; secondary = conditional mean (hull remaining after the Nth win, or a **documented loot/hull placeholder** until real loot is resolved from LCARS/combat). **Between-fight hull repair** (e.g. Mudd-style) is out of scope until explicitly modeled. Round-limit “stall” outcomes on a link abort the chain (same stall semantics as single-fight MC for that link).
- **Armada mode**: Multi-ship combat with ally-targeting abilities.
- **Per-weapon pierce/crit/proc**: When STFC or upstream data differentiates pierce/crit/proc by weapon, add optional per-weapon fields to data and engine (partially implemented today via `WeaponStats` / ship and hostile normalizers; engine caveats remain around tier-averaged mitigation and counter-fire richness).
- ~~After-shot effects affecting next shot(s)~~ — **implemented**: `after_shot` / `subround_end` triggers map to `TimingWindow::AfterSubround`, and buff state carries between sub-rounds via `after_subround_carry` ([src/combat/engine.rs](../src/combat/engine.rs)).
- **Sensitivity analysis**: "What if I promote officer X to the next rank? How much does my best crew improve?"
- **Auto-updater**: Check for new LCARS definitions on GitHub and pull updates.
- **GPU acceleration**: Port combat engine to CUDA/WebGPU for billions of sims. Probably overkill but fun.
- **Mobile companion**: PWA version that talks to the desktop KOBAYASHI instance on the local network.
- **Direct account sync (deferred)**: If a stable and trusted API emerges, allow one-click refresh of user-owned roster data while keeping the global catalog maintainer-curated.
