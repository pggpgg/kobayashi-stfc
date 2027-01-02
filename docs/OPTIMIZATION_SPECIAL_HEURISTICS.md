# Optimization Special Heuristics

This document describes **heuristics that Kobayashi actually applies today** during crew optimization — hard filters, pool shaping, ranking priors, and strategy routing. It complements the aspirational catalog in [`OPTIMIZATION_HEURISTICS.md`](OPTIMIZATION_HEURISTICS.md), which lists ideas not yet implemented.

For player-provided seed crews (`data/heuristics/*.txt`), see also the **Heuristics seeds** section in [`CLAUDE.md`](../CLAUDE.md).

---

## Ban list (curation opt-out)

**Purpose:** Opt out of *simulating* officers that aren't worth optimization budget in a given seat/mode — even if their ability technically works (e.g. economy/logistics captains like Quark). This is **curation**, distinct from the functional [eligibility matrix](#officer-eligibility-matrix-scenario-filter) ("does the ability work at all?").

**Data:** [`data/optimizer/officer_ban_list.csv`](../data/optimizer/officer_ban_list.csv) — **one row per officer**, keyed by canonical `officer_id`, with six flags (`x` = banned, empty = allowed):

| column | bans the officer from… |
| --- | --- |
| `pve_captain` / `pvp_captain` | captain seat in PvE / PvP |
| `pve_bridge` / `pvp_bridge` | bridge seat in PvE / PvP |
| `pve_below_decks` / `pvp_below_decks` | below-decks seat in PvE / PvP |

`officer_name` is informational; the join key is `officer_id`. Officers with no row (or all-empty flags) are not banned. To ban an officer, set `x` in the relevant cell(s) and restart (cached for the process lifetime).

Today only economy captains are listed (Quark, Airiam). Bridge/below-decks columns are intentionally empty: the [eligibility matrix](#officer-eligibility-matrix-scenario-filter) already removes functionally non-combat officers from those seats, so the ban list is reserved for officers the matrix rates **functional** that you nonetheless want skipped.

**Behavior:**
- **Always-on, overrides the matrix.** A banned `(officer, seat, mode)` is excluded during optimization regardless of its matrix verdict (even `works`/`conditional`) — via [`officer_ban::is_banned`](../src/data/officer_ban.rs) inside [`is_eligible_for_optimization`](../src/data/officer_eligibility.rs) at generation, `apply_crew_constraints`, and `enforce_*`. **Optimization-only**: simulation still reports the true matrix verdict as an eligibility note.
- The captain seat is additionally pruned at pool-build time by [`is_captain_eligible`](../src/optimizer/crew_generator.rs) — mode-agnostic (banned in *either* mode ⇒ out of the captain pool across all builders, even pool builds with no resolved scenario). Bridge/below-decks bans apply per-mode through the predicate above.

This single CSV replaces the former `captain_ban_list.json` and the hard-coded `PVP_BELOW_DECKS_BANNED_SOURCE_IDS`.

---

## Officer pool construction

Before any strategy runs, [`build_officer_pools*`](../src/optimizer/crew_generator.rs) builds captain, bridge, and below-decks name pools.

| Filter | Scope | Source |
| --- | --- | --- |
| Empty names dropped | all pools | `build_officer_pools_inner` |
| Roster import | all pools | `profiles/{id}/roster.imported.json` unlocked ids only |
| Captain ability required | captain | `is_captain_eligible` (captain-slot ability + not banned) |
| Seat compatibility | bridge / BD | `can_fill_position` from officer `slot` field |
| Below-decks pool mode | below-decks | [`BelowDecksPoolMode`](../src/data/heuristics.rs): **strict/scored** = must have below-decks ability; **relaxed** = any legal BD seat |
| Scenario eligibility (matrix) | all seats | [`is_eligible_for_optimization`](../src/data/officer_eligibility.rs) — drop officers whose seat ability is `does_not_work` for the scenario; derived verdict for abilities with no matrix row (see below) |
| Below-decks ordering | below-decks | **curated priority** ([`below_decks_priority.txt`](../data/optimizer/below_decks_priority.txt)) first, then combat relevance rank + LCARS power tiebreak ([`sort_below_decks_by_rank_and_power`](../src/optimizer/crew_generator.rs)) |
| Search constraints | pools narrowed | [`narrow_officer_pools_for_constraints`](../src/optimizer/crew_generator.rs) — `captain_must_be`, exclude lists, officer groups |

Default API below-decks mode is **strict** ([`BelowDecksPoolMode::default`](../src/data/heuristics.rs)).

---

## Officer eligibility matrix (scenario filter)

The primary scenario-eligibility filter is **data-driven**, not hand-coded. It answers one question: *does this officer's seat ability actually function against the target?* — and prunes officers whose ability does nothing, across **all seats** (captain / bridge / below-decks).

**Source & generation.** The community cheat-sheet (`data/upstream/cheat-sheet/raw-officers-*.csv`, one row per ability) is normalized into [`data/officers/eligibility_matrix.json`](../data/officers/eligibility_matrix.json) by [`cargo run --bin import_officer_eligibility`](../src/bin/import_officer_eligibility.rs). The matrix is keyed by **`ability_id`** (CSV `AbilityID` == [`OfficerAbility.ability_id`](../src/data/officer.rs)); the officer is joined via `source_officer_id` → `data/officers/id_registry.json`. Output is deterministic (sorted), so re-running after a cheat-sheet refresh produces a clean diff.

**Verdicts.** Each ability carries a per-scenario verdict + reason for the 12 combat scenarios ([`EnemyType`](../src/combat/types.rs)):

| glyph | verdict | optimizer effect |
| --- | --- | --- |
| ✅ | `works` | eligible |
| ✴️ | `conditional` — works only if in-combat conditions are met (morale up, target burning, …) | **eligible** (the engine resolves the condition dynamically) |
| ➖ | `does_not_work` — non-combat/loot, wrong target class, PvP-only, … | **excluded** (this is the hard filter) |

**Scenario resolution.** The scenario comes from the optional `enemy_type` request field (snake_case `EnemyType`); when unset it is inferred from the target (PvP → `pvp_space`; group-armada hostile → `group_armadas`; outpost → `outpost_armadas`; else `red_moving_space`). See [`resolve_enemy_type`](../src/data/officer_eligibility.rs).

**Where applied.** [`is_eligible_for_optimization`](../src/data/officer_eligibility.rs) is the shared predicate. Pool construction prunes ineligible officers per seat before generation ([`build_officer_pools_from_registry`](../src/optimizer/crew_generator.rs)); [`apply_crew_constraints`](../src/optimizer/mod.rs) and [`enforce_candidate_legality_inner`](../src/optimizer/mod.rs) re-apply it to generated, seed, warm-start, and history crews so the rule is hard across exhaustive, sampled, tiered, and genetic strategies. In simulation it is interpretability-only: [`simulate_payload`](../src/server/api.rs) emits `eligibility_notes` + warnings and never rejects the player's crew.

**Corrections.** The importer replaces two sheet verdict families that contradict better evidence with the verdict derived from the ability's canonical conditions, and prints how many it changed: `invading_entities` cells excluded as `TargetNotArmada` (live Solo Squadron fights show these abilities firing), and `outpost_retaliation_attackers` cells excluded only as `SelfDefending` (the player is the defender there). The CSV is not edited.

**Coverage & derived verdicts.** An ability with no matrix row (officers newer than the sheet, including later catalog refreshes; no re-import needed) gets a verdict from [`derived_verdict_for_tags`](../src/data/officer_eligibility.rs). It evaluates the ability's compiled canonical conditions against what the engagement fixes (opponent kind, engagement tags, armada class, battle type, defending at outpost retaliation), jointly over all active tags. Target faction, hull class, level and tags, the player ship, the game context and in-fight states stay undecided. Only a definitely false condition gives `does_not_work`; all true gives `works`; otherwise `conditional`. The modifier is not considered. A below-decks seat with no matrix row also keeps the heuristic in [`src/data/heuristics.rs`](../src/data/heuristics.rs) (`EnemyPlayer` exclusion outside PvP, and `NON_COMBAT_BELOW_DECKS_MODIFIERS` loot/economy exclusion). `/api/eligibility` returns derived rows in the same shape as matrix rows. The [ban list](#ban-list-curation-opt-out) is applied separately and always. The importer prints the current matrix coverage to stderr.

**Refreshing.** When the upstream cheat-sheet updates, re-export its `RawOfficers` / `MasterOfficers` / `Officers Compact` sheets to `data/upstream/cheat-sheet/*-<version>.csv` (see that directory's `README.md`), point `DEFAULT_CSV_REL` in [`import_officer_eligibility.rs`](../src/bin/import_officer_eligibility.rs) at the new `raw-officers-*.csv`, and re-run `cargo run --bin import_officer_eligibility`. Output is sorted/deterministic, so the matrix diff is clean.

---

## Candidate generation (tiered, exhaustive, linear eval)

[`CrewGenerator`](../src/optimizer/crew_generator.rs) picks the crews from the pools. If all crews fit into `max_candidates`, the search gets all of them. Otherwise [`crew_draw.rs`](../src/optimizer/crew_draw.rs) draws that many. [Why every seat is drawn from its whole pool](CREW_OPTIMIZATION_METHODS.md#a-budget-must-reach-the-whole-pool).

| Heuristic | When | Detail |
| --- | --- | --- |
| Fight filter | all crews of a fight | officers whose abilities cannot act in the fight leave the pools ([`filter_officer_pools_for_scenario`](../src/optimizer/crew_generator.rs)) |
| Ranked draw | more crews than `max_candidates` | the scorer of the diversity beam ranks each pool for the fight; half of the draws go to the first sixteenth, and the last officer keeps a quarter of an even share |
| Learned BD draw | `learned_officer_scores` for this hostile and ship, not for linear eval | four out of five crews choose their below-decks officers in proportion to the scores ([`officer_learning.rs`](../src/optimizer/officer_learning.rs)) |
| Requested officers | search constraints | the officers that the request asks for go to the front of their pools; only crews that follow all rules count towards `max_candidates` |
| Warm-start prepend | all non-genetic paths | [`prepend_warm_start_dedupe`](../src/optimizer/mod.rs) — client / history crews first, deduped by stable hash |
| Crew constraints | post-generation | [`filter_candidates`](../src/optimizer/constraints.rs) |

---

## Below-decks priority & proven-crew seed (reachability guarantee)

For ships with many below-decks slots, a low `max_candidates` can leave a search without a winning crew even when one exists in the pool. Two mechanisms make sure that a strong below-decks lineup is tried:

- **Curated priority ordering.** [`data/optimizer/below_decks_priority.txt`](../data/optimizer/below_decks_priority.txt) lists community-proven below-decks officers, strongest first. [`sort_below_decks_by_rank_and_power`](../src/optimizer/crew_generator.rs) floats these to the front of the below-decks pool (above the combat-relevance/power tiers), and the proven crew below takes its officers from there. When a search ranks the pools for its fight, they get a bonus, so more crews have them. Officers not on the list keep the existing ordering; an unmatched or renamed entry is simply skipped (graceful — use the canonical catalog name).
- **Proven-crew warm-start.** [`curated_proven_warm_start_crew`](../src/server/api/execution.rs) builds one crew — strongest eligible captain + two bridge + the top curated below-decks officers, from the same `Relaxed`, scenario/roster/constraint-filtered pools used by legality enforcement — and prepends it to the warm-start set. It is then eligibility-validated and deduped like any client warm-start crew, and competes in the prefilter like every other crew. Returns nothing (no behavior change) when no legal crew can be formed (e.g. 0 below-decks slots, or too few eligible officers).

This is a **search-quality / reachability nudge only** — it changes candidate ordering and seeding, never combat math or officer eligibility. The optimizer still searches freely and ranks the seeded crew against all others.

---

## Heuristics seeds (`data/heuristics/*.txt`)

Parsed in [`src/data/heuristics.rs`](../src/data/heuristics.rs). Expanded before or merged into the main optimize path depending on flags.

| Filter | Applies to | Rule |
| --- | --- | --- |
| Name resolution | all seed officers | aliases → exact → unique substring |
| Bridge synergy filter | bridge officers in seeds | drop bridge unless [`bridge_synergy_strength`](../src/data/heuristics.rs) > `Neither` (same group and/or bridge-slot ability) |
| Below-decks combat filter | BD candidates in seeds | when strict (server default): drop economy modifiers ([`NON_COMBAT_BELOW_DECKS_MODIFIERS`](../src/data/heuristics.rs)); relaxed when `below_decks_pool_mode = relaxed` |
| Scenario effectiveness gates | all seats (matrix-covered officers) | Now provided by the **officer eligibility matrix** above — officers whose ability is `does_not_work` for the scenario (armada vs non-armada, loot vs combat, PvP-only, Borg-Cube-only, etc.) are pruned across all seats. Officers **absent from the cheat-sheet** (see *Coverage & fallback*, e.g. Mara Dalen vs non-armada) still rely on the heuristic fallback — treat non-matching abilities as **effectiveness = 0** when hand-picking those. |
| Below-decks expansion | BD list longer than ship slots | **ordered** (first k) or **exploration** (all C(n,k)) via `below_decks_strategy` |

**Server flags** ([`src/server/api/execution.rs`](../src/server/api/execution.rs)):

- **`heuristics_only`** — simulate seed crews only; skip main search.
- **`fast_discovery`** — merge expanded seeds into warm-start (cap 480); skip standalone all-seed MC when main strategy runs.
- **`heuristics_seeds`** — which `.txt` stems to load.

---

## Prefilter

**Purpose:** Put promising crews first, and keep only the top `keep` of them for the expensive Monte Carlo passes.

**Code:** [`prefilter_candidates`](../src/optimizer/mod.rs), scoring in [`matchup_priors::analytical_prefilter_rank_score`](../src/optimizer/matchup_priors.rs) and [`analytical::expected_damage`](../src/optimizer/analytical.rs).

**When crews have to go,** every crew first fights six times with the same seeds (`PREFILTER_FIGHTS`). The crews that do best for the objective of the request stay. Among crews that do equally well, the one that leaves the enemy less hull comes first, and then the one with the higher analytical score. The analytical score alone is not a safe cut: it only sees damage, and in three of five studied fights it ranked the winning crews between place 2,200 and 3,200 of 4,097. Four to sixteen fights per crew led to equally strong results in 22 PvE fights.

**The analytical score** orders the crews before that, and is the whole prefilter when all crews stay:

| Component | Effect |
| --- | --- |
| Expected damage | primary sort key |
| Static gate prior | bump crews whose LCARS conditions match ship/hostile/PvP context |
| Bridge synergy score | [`bridge_synergy_prefilter_score`](../src/data/heuristics.rs) |
| Warm-start / history overlap | crews overlapping reference crews sort higher |
| Learned pair prior | optional (`enable_learned_pair_prior`, default true) — rewards captain–bridge pairs seen in warm-start/history ([`learned_pair_prior_score`](../src/optimizer/matchup_priors.rs)) |

**Auto keep** when client omits `analytical_prefilter_keep`: [`analytical_prefilter_keep_auto`](../src/optimizer/mod.rs) — scales with candidate count, `max_candidates`, tiered top-K, and per-crew sim workload. Skipped for chain grind and genetic strategy.

**Chain grind:** prefilter disabled when `chain_grind` is set.

---

## Strategy auto-routing

When the client omits `strategy`, the server picks **tiered** vs **exhaustive** from effective candidate count ([`resolve_effective_optimize_strategy`](../src/server/api/execution.rs)):

- **Tiered** if `count_effective_optimize_candidates` ≥ 400 (`TIERED_AUTO_THRESHOLD`)
- **Exhaustive** otherwise

Genetic and explicit strategy requests bypass auto-routing. Response field `strategy_auto` indicates auto selection.

Explicit `strategy` values: `tiered`, `exhaustive`, `genetic`, and `linear_eval` — a single analytical ranking pass with no Monte Carlo and no prefilter ([`parse_strategy`](../src/server/api/requests.rs); see [`DESIGN.md`](DESIGN.md) §6.2.1).

---

## Tiered scout → confirm

[`src/optimizer/tiered.rs`](../src/optimizer/tiered.rs)

1. **Scout** — low sims per crew (default 500; workload-scaled down for huge pools).
2. **Adaptive scout** (default) — coarse pass then Wilson-interval refine on crews near the top-K cut.
3. **Confirm** — full `simulation_count` on top `tiered_top_k` (default 20; workload-scaled up).

Resolved defaults: [`tiered_scout_sims_for_workload`](../src/optimizer/tiered.rs), [`tiered_top_k_for_workload`](../src/optimizer/tiered.rs).

**Optimize history:** matching crews reuse stored scout/confirm rows ([`optimize_history::preconfirmed_for_candidates`](../src/data/optimize_history.rs)). Reuse requires the run's **reuse fingerprint** to match (engine, data catalogs, profile contents, resolved matchup — see [`optimize_fingerprint`](../src/data/optimize_fingerprint.rs)) *and* the stored run metadata to line up: sims, seed, candidate count, scout allocator, budget policy, chain mode, and the **requested** `tiered_confirm_budget_cap_mult`.

The requested cap, not the effective one: the learning-signal auto-tuner derives a cap from the stored entry's own Wilson intervals, so keying identity on the derived value made every entry reject itself on the next run and the cache never hit. Rows reused from an entry written under a different auto-derived cap keep the confirmation depth they were measured at; `recommendation_reason` discloses depth differences.

---

## Exhaustive two-phase (adaptive)

When exhaustive path sets `exhaustive_scout_sims` + `exhaustive_scout_top_keep`, [`run_exhaustive_scout_then_full_mc`](../src/optimizer/exhaustive_adaptive.rs) scouts all candidates then confirms top keep with variable full sims (ranking-aligned widths, same confirm allocator ideas as tiered).

---

## Genetic optimizer

[`src/optimizer/genetic.rs`](../src/optimizer/genetic.rs) — population evolution with optional warm-start seeding, adaptive mutation, constraint repair, offspring reduced scout budget, incremental elite fitness. Uses the same officer pools (including captain ban). Analytical prefilter is not applied on the GA path unless explicitly configured via `analytical_prefilter_keep`.

---

## Persisted learning and cache

| Mechanism | File / API | Use |
| --- | --- | --- |
| **Optimize history** | `profiles/{id}/optimize_history.json` | Skip tiered/exhaustive MC for matching crews; inject prior reference crews into analytical ranking |
| **Officer learning scores** | `profiles/{id}/officer_learning.json` | Every search for the balanced objective saves them, except linear eval. They bias below-decks sampling in the next tiered or exhaustive search of the same fight, so an identical request can return other crews |
| **Warm-start crews** | API `warm_start_crews` | Prepended deduped; legality enforced via [`enforce_candidate_legality_with_registry`](../src/optimizer/mod.rs) |
| **Novelty MMR** | API `novelty_lambda` + history anchors | [`apply_novelty_mmr_if_configured`](../src/optimizer/ranking.rs) — diversify final ranking |

Prior reference crews from history (not prepended as candidates): [`prior_reference_crews_for_matchup_priors`](../src/data/optimize_history.rs).

---

## Ranking

[`src/optimizer/ranking.rs`](../src/optimizer/ranking.rs) — default composite: win rate, hull remaining, round-1 kill rate (see module for weights). Chain grind can add secondary objectives ([`chain.rs`](../src/optimizer/chain.rs)).

---

## Related docs

- [`OPTIMIZATION_HEURISTICS.md`](OPTIMIZATION_HEURISTICS.md) — research backlog of additional search-space reductions and vulnerability heuristics **not** listed above.
- [`docs/DESIGN.md`](DESIGN.md) §6–7 — prefilter and synergy design notes.
