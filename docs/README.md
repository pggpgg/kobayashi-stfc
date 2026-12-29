# Documentation

This directory holds the reference documents and the design documents of KOBAYASHI. The
main [README](../README.md) is the front page. The documents here give more detail.

## Getting started

- [AUTOMATION.md](AUTOMATION.md) — Find IDs, replay a simulation or start a crew search from a script.
- [SYNC.md](SYNC.md) — How to get your roster from the game in near-real time with the STFC
  Community Mod.
- [DEPLOYMENT_SECURITY.md](DEPLOYMENT_SECURITY.md) — How to make the server available
  outside the loopback address. It describes the optional API key, the sync tokens, the
  loopback trust, and other protections.
- [PVP.md](PVP.md) — How to find an attacker crew that wins against a fixed opponent ship
  in the PvP workspace.
- [TRANSOGEN.md](TRANSOGEN.md) — Test the Serene Squall against Suliban hostiles and plan a refinery exchange.
- [workflows.html](workflows.html) — Interactive workflow diagrams. This page shows the
  data in `workflows.json`.
- [STYLE_STE100.md](STYLE_STE100.md) — The documentation style guide (ASD-STE100
  Simplified Technical English).

## Design and architecture

- [DESIGN.md](DESIGN.md) — The primary design document: the combat model, the LCARS
  grammar, the optimizer, the profiles, and the support buffs.
- [CREW_OPTIMIZATION_METHODS.md](CREW_OPTIMIZATION_METHODS.md) — Practical search methods
  for the large crew spaces of STFC.
- [OPTIMIZER_AMBITIOUS_ROADMAP.md](OPTIMIZER_AMBITIOUS_ROADMAP.md) — A roadmap in stages
  for the next optimizer portfolio of Kobayashi.
- [KOBAYASHI_MOONSHOT_ROADMAP.md](KOBAYASHI_MOONSHOT_ROADMAP.md) — A long-term roadmap for
  Kobayashi as an autonomous laboratory for STFC combat.
- [OFFICER_STAT_FORMULA.md](OFFICER_STAT_FORMULA.md) — How the tool calculates the attack,
  defense, and health statistics of an officer, and how they go into combat.
- [COMBAT_EFFECT_SPEC.md](COMBAT_EFFECT_SPEC.md) — The order of effect resolution, the
  triggers, the conditions, and the rules for composition.
- [COMBAT_TRACE.md](COMBAT_TRACE.md) — The debug trace format for a fight log.
- [PERFORMANCE.md](PERFORMANCE.md) — Compare release builds and check the benchmark limits.
- [combinatorics-and-optimization-theory.md](combinatorics-and-optimization-theory.md) —
  The mathematics of the search space behind the optimizer strategies.
- [OPTIMIZATION_SPECIAL_HEURISTICS.md](OPTIMIZATION_SPECIAL_HEURISTICS.md) — The heuristics
  that the optimizer applies now: the hard filters, the pool rules, the ranking priors, and
  the strategy selection.
- [OPTIMIZATION_HEURISTICS.md](OPTIMIZATION_HEURISTICS.md) — A research list of more
  heuristics for the crew search. The optimizer does not use them now.
- [PVE_CREW_SEARCH_SPACE_REDUCTION.md](PVE_CREW_SEARCH_SPACE_REDUCTION.md) — The measured
  effect of each reduction of the search space on the candidate count and on the time of an
  exhaustive search.

## API reference

- [openapi/kobayashi-openapi.yaml](openapi/kobayashi-openapi.yaml) — The OpenAPI 3.1
  specification of the HTTP API. The server also sends it at `/api/openapi.yaml` and
  `/api/openapi.json`.

## Contributing officer data

- [LCARS_CONTRIBUTING.md](LCARS_CONTRIBUTING.md) — The guide to contribute an officer
  definition: the schema, the examples, and the `generate_lcars` operation.
- [OFFICER_TRANSLATIONS_MAPPING.md](OFFICER_TRANSLATIONS_MAPPING.md) — How ability ids and
  localization ids connect officer abilities to their display names and descriptions.
- [OFFICER_MODELING_SCORECARD.md](OFFICER_MODELING_SCORECARD.md) — The fidelity audit for
  each officer. To make it again, run `cargo run --bin generate_officer_scorecard`.
- [CANONICAL_CONDITIONS.md](CANONICAL_CONDITIONS.md) — The canonical condition strings that
  the generator writes into the LCARS data.
- **The LCARS coverage report** — The effects that the combat adapter drops from the
  model built from canonical data. To make it locally, run `cargo run --bin validate_data -- --coverage`.
  The command writes `docs/lcars_coverage_report.md` and `docs/lcars_coverage_report.json`.
  Git ignores both files.

## Data pipeline

- [ACCOUNT_COMBAT_BONUSES.md](ACCOUNT_COMBAT_BONUSES.md) — Syndicate and Archive
  source checks, combat bonus support, and remaining gaps.
- [SNAPSHOT_REPLAY_VALIDATION.md](SNAPSHOT_REPLAY_VALIDATION.md) — Replay frozen
  capture inputs in an isolated runtime and compare scoped combat observations.
- [STFC_SPACE_DATA_STRATEGY.md](STFC_SPACE_DATA_STRATEGY.md) — Where the upstream data
  comes from on data.stfc.space, and how the project refreshes it.
- [UPSTREAM_HOSTILE_SHIP_TYPES.md](UPSTREAM_HOSTILE_SHIP_TYPES.md) — The taxonomy of the
  hostile types and the mapping to the factions.
- [client_combat_log_mapping.md](client_combat_log_mapping.md) — The mapping between the
  combat log of the game and the format of the simulator.
- [combat_log_format.md](combat_log_format.md) — Detailed notes on how to parse a combat
  log.
- [SHIP_ABILITY_COMBAT_NOOP_AUDIT.md](SHIP_ABILITY_COMBAT_NOOP_AUDIT.md) — The ships whose
  modeled abilities have no effect in combat now. Some rows are intentional, and some rows
  are open work.
- [HOSTILE_ABILITY_COMBAT_NOOP_AUDIT.md](HOSTILE_ABILITY_COMBAT_NOOP_AUDIT.md) — The
  upstream hostile abilities that the model supports, ignores on purpose, or does not
  support yet.
- [NATIVE_CONSUMABLE_BUFFS.md](NATIVE_CONSUMABLE_BUFFS.md) — The reviewed subset of the
  synced account buffs and consumable buffs that goes into combat.
- [RESEARCH_CLIENT_STAT_MAPPING.md](RESEARCH_CLIENT_STAT_MAPPING.md) — How the research
  importer maps the health, weapon, critical, isolytic, defense, and penetration statistics
  from the client data.
- [research_conditional_routing.md](research_conditional_routing.md) — How research rows
  with conditions get to combat.
- [research_conditional_inventory.md](research_conditional_inventory.md) — The number of
  research rows on each route. To make it again, run
  `node scripts/inventory_research_conditional.mjs --markdown`.
- [research_unmapped_triage.md](research_unmapped_triage.md) — A triage of the research
  buffs with no mapping, from June 2026.
- [building_gaps.md](building_gaps.md) — The opaque `buff_*` building statistics that need
  work. The rows for the economy and the alliance are on an allowlist, and the report
  excludes them. To make the report again, run
  `cargo run --bin report_building_mapping_gaps`. Refer also to
  `data/buildings/opaque_buff_allowlist.json`.

## Evidence and investigation records

These documents record the evidence for combat mechanics and the results of past checks.
Each record keeps its date and its limits. Code, data, and other documents link to some
of these records.

- [COMBAT_ENGINE_AUDIT_2026-09-29.md](COMBAT_ENGINE_AUDIT_2026-09-29.md) — The fight
  exports that corrected the shield overflow, the volley order, and the stop after
  destruction. It also lists the gaps that remain.
- [GORN_CALIBRATION_INVESTIGATION_2026-10-25.md](GORN_CALIBRATION_INVESTIGATION_2026-10-25.md)
  — Why a Gorn calibration check failed. The check compared the kill summary with
  simulator counters that include overkill damage.
- The October 2026 issue checks for #300 to #303 and #315 to #375 are in the Git history.
  See the [first report](https://github.com/pggpgg/kobayashi-stfc/blob/0006133c29c4fc9eb4af7e38e1f8939a838c73eb/docs/GITHUB_ISSUE_VALIDATION_2026-10-24.md)
  and the [follow-up report](https://github.com/pggpgg/kobayashi-stfc/blob/0006133c29c4fc9eb4af7e38e1f8939a838c73eb/docs/GITHUB_REMAINING_ISSUE_VALIDATION_2026-10-24.md).
- [OFFICER_REALTA_VALIDATION.md](OFFICER_REALTA_VALIDATION.md) — The controlled Realta
  fight of October 2026 and the officer corrections that it supports.
- [TOM_PARIS_CAPTAIN_SWAP_20261026.md](TOM_PARIS_CAPTAIN_SWAP_20261026.md) — New captain
  controls for a comparison, and the older discrepancy in the measurement.
- [SNAPSHOT_REPLAY_RESULTS.md](SNAPSHOT_REPLAY_RESULTS.md) — Four replays of frozen
  controls from October 2026 against the public catalogs.
- [RESEARCH_COMBAT_VALIDATION.md](RESEARCH_COMBAT_VALIDATION.md) — The research
  correction, the recorded combat observations, and the limits of the historical
  snapshots.
- [STFC_CLIENT_REVERSE_ENGINEERING.md](STFC_CLIENT_REVERSE_ENGINEERING.md) — An
  inspection of the installed client: the artifact identities, the cached combat
  configuration, and the evidence that the simulation needs for more fidelity.
- [MONAVEEN_ENTERPRISE_D_COMBAT.md](MONAVEEN_ENTERPRISE_D_COMBAT.md) — The saved fights
  that corrected the ship abilities, the launch health pools, and the incoming piercing.
- [BORG_SPHERE_OMICRON_EVIDENCE.md](BORG_SPHERE_OMICRON_EVIDENCE.md) — The evidence and
  the limits for the Omicron Particle Charge of the Borg Sphere.
- [NATIVE_CRITICAL_DAMAGE_UNITS.md](NATIVE_CRITICAL_DAMAGE_UNITS.md) — Why the native
  critical damage value is the final critical-hit factor and not a bonus.
- [native-vger-gorn-hunter.md](native-vger-gorn-hunter.md) — The native evidence that
  identifies the V'ger Gorn Hunter at level 62.

## Process

- [ROADMAP.md](ROADMAP.md) — The future work and the planning priorities.
- [RECORDED_FIGHT_SUITE_GUIDE.md](RECORDED_FIGHT_SUITE_GUIDE.md) — How to select 30 to 50
  fights that are bound to one snapshot, for calibration. This document is a reference
  only. The work is not on the roadmap. Refer to [NOT_ROADMAP.md](NOT_ROADMAP.md).
- [CALIBRATION_ADD_FIGHT.md](CALIBRATION_ADD_FIGHT.md) — How to add one recorded fight to
  the calibration suite.
- [NOT_ROADMAP.md](NOT_ROADMAP.md) — The work that the project will not do.
- [HUMAN_INTERVENTION_TASKS.md](HUMAN_INTERVENTION_TASKS.md) — The maintainer tasks that
  need human judgment, for example data curation and calibration decisions.
- [CALIBRATION_SCOREBOARD.md](CALIBRATION_SCOREBOARD.md) — How close the combat engine is
  to the reference bands. To make it again, run
  `cargo xtask calibration-scoreboard --write docs/CALIBRATION_SCOREBOARD.md`.
- [OFFICER_CATALOG_M90_REFRESH.md](OFFICER_CATALOG_M90_REFRESH.md) — The plan to update the
  officer catalog from m86 to m90. The update of the statistics waits for a calibration
  snapshot.

---

Refer also to these documents:

- [AGENTS.md](../AGENTS.md) — Shared agent instructions, commands, and runtime controls.
- [CONTRIBUTING.md](../CONTRIBUTING.md) — CI, the pre-commit hooks, and the branch
  protection.
- [data/README.md](../data/README.md) — The layout of the ship data, the hostile data, the
  building data, and the research data.
- [scripts/README.md](../scripts/README.md) — The order of the maintenance scripts.
- [profiles/README.md](../profiles/README.md) — The policy on profile sharing.
