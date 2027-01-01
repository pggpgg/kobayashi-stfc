# Canonical officer `conditions` tokens

`data/officers/officers.canonical.json` stores PascalCase `conditions` on abilities. `generate_lcars` maps each token to an LCARS `condition` tree when the combat engine can evaluate it; unmapped tokens log `skipping unmapped canonical condition` and the emitted ability may be **weaker** than in-game (subset `and` of only the mapped arms).

See [DESIGN.md](DESIGN.md) §3.4 for LCARS condition types, `[map_canonical_condition_token](../src/lcars/canonical_conditions.rs)`, and `[lcars_condition_to_spec](../src/lcars/effect_spec_adapter.rs)`.

## Triage (frequency × feasibility)

Run `cargo run --bin report_unknown_mappings` to count the canonical tokens. All officer conditions should resolve through `map_canonical_condition_token` or the LCARS attribute merge. The table lists tokens that use ability `attributes`.

| Token                                                                                                                               | Count         | Bucket   | Note                                                                                                                                                                   |
| ----------------------------------------------------------------------------------------------------------------------------------- | ------------- | -------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `CombatBattleType` / `CombatGameContext` / `TargetMaxLevel` / `HullHealthBelowStartOfCombat` / `HullHealthBelow` / `HullHealthAbove` | (varies)      | merged   | Emitted from canonical `attributes` by `officer_model` / `generate_lcars`, not `map_canonical_condition_token` alone.                                                  |


### Task 2 audit (engine-ready mappings only)

Re-checked **unmapped** tokens from `cargo run --bin report_unknown_mappings` against resolver / `AbilityCondition` evaluation. `**SelfHasHullBreach`** and `**SelfHasBurning`** were later implemented: `[CombatContext](../src/combat/abilities.rs)` exposes `attacker_hull_breach_active` / `attacker_burning_active`, counter and receive-damage paths update attacker debuff counters, and canonical maps them to LCARS `attacker_hull_breach` / `attacker_burning`. `**SelfOfficerTalNotOnBridge`** maps to LCARS `attacker_officer_tal_not_on_bridge` / `[AbilityCondition::AttackerOfficerTalNotOnBridge](../src/combat/abilities.rs)` using `attacker_tal_assigned_captain_or_bridge` on `[CombatContext](../src/combat/abilities.rs)` (derived from attacker `[CrewConfiguration](../src/combat/abilities.rs)` Captain and Bridge seats vs `[TAL_OFFICER_LCARS_ID](../src/combat/abilities.rs)`). `**TargetHasAssimilated`** maps to LCARS `defender_assimilated` / `[AbilityCondition::DefenderAssimilated](../src/combat/abilities.rs)` using `defender_assimilated_active` on `[CombatContext](../src/combat/abilities.rs)`; the engine tracks `defender_assimilated_rounds_remaining` from defender crew `Assimilated` procs (PvP: opponent with Borg Assimilate). Ship-vs-hostile stays false unless defender crew data includes assimilate. Tokens that still trade full in-game nuance for a documented approximation (station, cloak, cargo, per-hit weapon typing, etc.) are listed in §Module line, opponent “any state”, cargo, and other approximations and §Engagement / armada helpers—not a separate “deferred token” list in code.

Regression: `[task2_attribute_merged_hull_health_tokens_remain_token_only_unmapped](../src/lcars/canonical_conditions.rs)` asserts hull-health tokens stay absent from token-only mapping (they use attribute merge).

## Mapped today (reference)

Handled in `[map_canonical_condition_token](../src/lcars/canonical_conditions.rs)` and/or **`officer_model` / `generate_lcars` attribute merge** (see `[effect_condition_from_canonical](../src/lcars/officer_model.rs)`): `TargetHasBurning`, `TargetHasAssimilated` (LCARS `defender_assimilated`), `TargetHasHullBreach`, `SelfHasBurning` (LCARS `attacker_burning`), `SelfHasHullBreach` (LCARS `attacker_hull_breach`), `SelfHasMorale`, `SelfOfficerTalNotOnBridge` (LCARS `attacker_officer_tal_not_on_bridge`), `CombatBattleType` (LCARS `combat_battle_type_any` with `battle_types=[...]` from canonical `attributes`; populated from resolved engagement + tactical context — `2` Red/Waves, `3` Mission Bosses/Q's Trial, `7` Group Armadas/Invading Entities, `8` Solo Armadas, `17` Outpost Armadas, `18` Outpost Retaliators, `4` Capture/Mining Node PvP, `1` Open-Space/Station/Takeover PvP — and fails closed with a diagnostic when unknown, e.g. `assaults`), `CombatGameContext` (LCARS `combat_game_context_is` with `game_context=` from canonical `attributes`: `open_space`, `station`, `capture_node`, `mining_node`, `takeover`), `SelfDefending` (`attacker_is_defending`), `SelfAttacking` (`attacker_is_attacking`), `SelfAtStation` (`attacker_at_station`), `TargetMaxLevel` (LCARS `defender_level_at_most` with `max_level=` from canonical `attributes`; fails closed with a diagnostic when scenario defender level is unknown), `HullHealthBelowStartOfCombat` / `HullHealthBelow` / `HullHealthAbove` (LCARS `stat_below` / `stat_above` with `percentage=` from canonical `attributes`), **`EnemyHullFaction`** (LCARS `defender_hull_faction_id` with `faction_id` parsed from ability `attributes`; evaluated against `[CombatContext::defender_hull_faction_id](../src/combat/abilities.rs)` from hostile `faction.id` via `[SimulationConfig::defender_hull_faction_id](../src/combat/types.rs)`), `EnemyHostile`, `EnemyPlayer`, `EnemyArmada`, `**TargetIsArmada**` (same as `EnemyArmada`), `**TargetNotArmada**` (exact negation of `TargetIsArmada`; see §Gates per engagement), `Enemy{Explorer,Battleship,Interceptor,Survey,Surveyor,Armada}`, `Self{…}` hull classes (explorer, …; not `SelfHas`* breach/burn, which are explicit tokens above), plus §Engagement / tactical helpers and §Scenario literals below.

In PvP (`defender_is_player_ship == true`), the combat engine evaluates defending officer crews in their own swapped perspective: `SelfDefending`/`SelfAttacking` invert (`!attacker_is_defending`), `SelfAtStation` is true for `pvp_station` defenders, and ship-class/faction predicates swap attacker and defender.

### Gates per engagement

Some tokens depend on the engagement, not only on the defender's hull class or NPC status. The
cheat sheet and the `stfc.phd` officer library per-target status agree on these values. The test
`engagement_condition_truth_table` in [`officer_eligibility.rs`](../src/data/officer_eligibility.rs)
is the specification. `1` means true.

| Canonical token | moving | group armada | solo armada | invading entity | waves | Q's Trial | mission boss | outpost armada | outpost retaliator | assault |
| --- | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: | :-: |
| `EnemyHostile` | 1 | 1 | 1 | 1 | 1 | 1 | 0 | 0 | 0 | 0 |
| `TargetIsArmada` / `EnemyArmada` | 0 | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| `TargetIsArmadaOrInvadingEntity` | 0 | 1 | 1 | 1 | 0 | 0 | 0 | 0 | 0 | 0 |
| `TargetNotArmada` | 1 | 0 | 0 | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| `TargetNotASB` | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 1 | 0 |
| `EnemyNotToaTrialHostile` | 1 | 1 | 1 | 1 | 1 | 0 | 1 | 1 | 1 | 1 |
| `EnemyNonArmadaHostileOrOutpost` | 1 | 0 | 0 | 0 | 1 | 0 | 0 | 1 | 1 | 0 |

Against players, `EnemyHostile` is false and `TargetNotArmada`, `TargetNotASB` and
`EnemyNotToaTrialHostile` are true. An Outpost Retaliation fight always has the player in the
defending role, so `SelfDefending` is true and `SelfAttacking` is false there.

### Engagement / armada / tactical helpers

- **`SelfAtSoloArmada`** → LCARS `engagement_includes` (`solo_armadas`).
- **`EnemyPolaronSoloSquadron`** and **`EnemyPolaronRaidSquadron`** match the corresponding `defender_hostile_tag` from the [ship translation IDs](../src/combat/hostile_tags.rs). **`EnemyPolaronSquadron`** accepts either tag. The Planetfall abilities also require `EnemyHostile`, `EnemyFkr` and `SelfFkrOrVengeance`. An engagement override alone cannot turn another Armada into a Squadron.
- **`CombatBattleTypeOrPolaronSquadron`** accepts a battle type listed in the ability's `battle_types` attribute or either Polaron Squadron tag. Use it for effects that also apply to ordinary hostiles. The ship, NPC and faction conditions still apply to both paths. Missing or invalid battle types disable the effect.
- **`SelfAtWaveDefenseChallenge`** → LCARS `engagement_includes` (`waves`), enabled via additive `wave_defense: true` or `enemy_type: "waves"`.
- **`SelfAtAssault2`** → LCARS `engagement_includes` (`assaults`).
- **`EnemySentinel`** / **`TargetNotPlayerStation`** → LCARS `engagement_includes` (`pvp_station`) / `not(engagement_includes: pvp_station)`.
- **`TargetIsInvadingEntity`** / **`TargetNotInvadingEntity`** → LCARS `engagement_includes` (`invading_entities`) / `not(engagement_includes: invading_entities)`.
- **`TargetIsArmada`** → `and(defender_ship_type_is: armada, not(engagement_includes: outpost_armadas))`.
- **`TargetIsArmadaOrInvadingEntity`** → `or(TargetIsArmada, engagement_includes: invading_entities)`.
- **`EnemyOutpostOrRetaliator`** → `or(engagement_includes: outpost_armadas, engagement_includes: outpost_retaliation_attackers)`.
- **`SelfDefending`** / **`SelfAttacking`** / **`SelfAtStation`** → LCARS `attacker_is_defending` / `attacker_is_attacking` / `attacker_at_station`.
- **`CombatGameContext`** → attribute-merged LCARS `combat_game_context_is` (`open_space`, `station`, `capture_node`, `mining_node`, `takeover`).

### Module line, opponent “any state”, cargo, and other approximations

| Canonical token | LCARS / condition | Fidelity note |
| --- | --- | --- |
| `ModuleKinetic` / `ModuleEnergy`, `HitEnemyWithKinetic` / `HitEnemyWithEnergy` | `attacker_weapon_scope` (`weapon_scope: kinetic\|energy`) | Compiled out-of-band into `Ability.weapon_scope` (the condition tree sees `true`, so `and` nesting stays sound); the engine applies the effect only to weapons of the matching `WeaponStats.weapon_type`. **Untyped** weapons match every scope (lenient fallback for data without weapon types). |
| `TargetStateAny` | `or` of `defender_burning`, `defender_hull_breach`, `defender_assimilated` | Matches STFC “opponent has a debuff-style state” for the three flags the engine tracks. **Defender morale** is not included (morale is modeled on the attacker as `morale_active`). |
| `SelfStateNone` | `not` → `or`(`attacker_burning`, `attacker_hull_breach`) | Approximation for “no debuff state on self”; omits assimilate / morale and other STFC “states”. |
| `SelfCloaked` / `SelfMining` | `literal_false` | Cloak and mining overworld context are not on the default ship-vs-hostile path. |
| `CargoEmpty` | `literal_true` | Lenient non-blocker (cargo is not modeled). |
| `CargoFull` / `EnemyStronger` | `literal_false` | Conservative when the engine has no cargo or strength comparison. |

## Updates (engine + LCARS)

- **`literal_true` / `literal_false`**: fixed boolean gates for the approximated canonical tokens above; resolve to `[AbilityCondition::LiteralBool](../src/combat/abilities.rs)` (`[lcars_condition_to_spec](../src/lcars/effect_spec_adapter.rs)`).
- **`engagement_includes`**: already used for `TargetNotSoloArmada` / `EnemyGroupArmadas` (group armadas); extended for **`SelfAtSoloArmada`** → `solo_armadas`.
- `**not`**: `[AbilityCondition::Not](../src/combat/abilities.rs)` + LCARS `type: not` with exactly one child (`[lcars_condition_to_spec](../src/lcars/effect_spec_adapter.rs)`).
- `**TargetIsArmada` / `TargetNotArmada`**: canonical aliases for armada gating; see §Gates per engagement.
- `**TargetHasAssimilated`**: LCARS `defender_assimilated`; opponent-side assimilate duration (`defender_assimilated_active`), driven by attacker crew assimilate procs, which land only on a player defender and are inert vs NPC hostiles, in `[engine.rs](../src/combat/engine.rs)` (canonical data pairs with `EnemyPlayer` for PvP vs assimilating opponents).
- **`EnemyHullFaction`**: not in `map_canonical_condition_token` alone; `generate_lcars` strips the token, reads `faction_id=` from `attributes`, and emits LCARS `defender_hull_faction_id`. This matches upstream hostile `faction.id` exactly (distinct from coarse `[OpponentFactionTag](../src/combat/types.rs)` / `defender_faction_is`, where e.g. Eclipse may be `Unknown`).

## Regenerate unknown-mappings report

Machine-readable Markdown (unmapped canonical tokens + hostile `upstream_ship_type` coverage from `data/hostiles/index.json`):

```bash
cargo run --bin report_unknown_mappings -- --output path/to/report.md
```

Omit `--output` to print to stdout. Paths default to `data/officers/officers.canonical.json` and `data/hostiles/index.json` (relative to the crate root). Run `cargo run --bin report_unknown_mappings -- --help` for flags.

### After editing canonical officers

After `fetch_stfcspace_officers` / `normalize_officer_id_strings.py` or any hand-edit to `officers.canonical.json`:

1. `cargo run --bin report_unknown_mappings` — confirm **Still unmapped: 0**.
2. `cargo run --bin generate-lcars -- data/officers/officers.canonical.json --output data/officers` — confirm stderr has no `skipping unmapped canonical condition`.
3. Optional stricter CI / pre-merge: set `KOBAYASHI_REQUIRE_CANONICAL_CONDITION_MAPS=1` when running `validate_data` so any future unmapped token is an **error** (default remains **warning** only).
