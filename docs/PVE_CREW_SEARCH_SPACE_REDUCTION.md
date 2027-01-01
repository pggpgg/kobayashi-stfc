# PvE crew-search-space reduction — measurement

Measures each search-space reduction's effect on candidate count and projected exhaustive-search
runtime. Regenerate any time the officer catalog, ban list, or eligibility matrix changes:

```bash
cargo build --release
RUST_LOG=error ./target/release/kobayashi search-space-report            # all 12 scenarios, 50 sims/crew
RUST_LOG=error ./target/release/kobayashi search-space-report --sims 1000 --enemy-type red_moving_space
RUST_LOG=error ./target/release/kobayashi search-space-report --json     # machine-readable
```

The numbers below are produced by that command; this doc is a snapshot for reference, not a
hand-maintained table.

## TL;DR

- The optimizer's two catalog-level filters cut the full-catalog PvE crew space by **46×**
  (broad `red_moving_space` hostiles) up to **~6,200×** (assaults).
- The cut is almost entirely the **eligibility matrix** (the per-ability "does this seat work vs this
  enemy?" gate, plus the below-decks heuristic). The **curation ban list** removes under 2% of the
  full-catalog space — it is a precision opt-out for weak-but-functional officers, not a bulk reducer.
- **Feasibility verdict:** for structured PvE scenarios (assaults, mission bosses, armadas, invasions,
  outposts) bans + eligibility alone bring full-catalog exhaustive search into reach — minutes to a
  couple of hours. For the broad `red_moving_space` catch-all (and PvP) the residual space is still
  13–26 B crews, too large to enumerate exhaustively at realistic confirm depth; there, tiered/genetic
  search and the per-profile **owned-roster** narrowing (already shipped, not measured here) remain
  the practical reducers.

## What is measured

For each combat scenario, officer pools are built with exactly the predicates the optimizer's pool
builder uses ([`build_officer_pools_from_registry`](../src/optimizer/crew_generator.rs)), applied as
three cumulative stages:

1. **raw (legality only)** — every officer that can physically occupy the seat (captain ability /
   bridge / below-decks-slot ability). Below-decks uses `strict` pool membership.
2. **+ ban list** — minus officers opted out per seat/mode in
   [`data/optimizer/officer_ban_list.csv`](../data/optimizer/officer_ban_list.csv).
3. **+ eligibility (matrix + heuristic)** — minus officers the eligibility matrix marks "does not
   work" for the scenario (with the below-decks heuristic fallback for coverage gaps). This is the
   production pool. Stage 3 also re-applies the ban check, so the stages are monotonic — each pool is
   a subset of the previous, and adjacent differences are the marginal effect of that filter.

**Legal crews** at each stage is `captains × C(bridge, 2) × C(below_decks, slots)` — an upper bound
that ignores the small loss from crews reusing one officer across seats (the optimizer's enumerator
prunes those). It is computed in closed form, so it never saturates the way the estimate endpoint's
2M-capped exact counter does, and stays comparable across stages.

**Exhaustive time** projects the final stage as `crews × sims × 4e-9 s` (the
`/api/optimize/estimate` cost model, [`EXHAUSTIVE_SEC_PER_CANDIDATE_SIM`](../src/optimizer/crew_generator.rs)).
It models *simulation* cost only on a typical multi-core machine and is optimistic — it ignores the
cost of enumerating billions of candidate tuples in the first place. Treat it as a lower bound on
wall-clock.

Caveats: this is the **full catalog** (no `roster.imported.json` filter), so it reflects the worst
case "owns everything"; a real roster is far smaller. Counts depend on the current officer catalog
and will drift as officers are added.

## Snapshot (2026-12-31, below-decks slots: 3, pool mode: strict)

Catalog at time of capture: 209 captain-capable, 300 bridge-capable, 93 below-decks officers →
**1.22 T** raw crews.

### Legal crews per stage — exhaustive time @ 50 sims/crew

| Scenario | Raw | + ban list | + eligibility | Reduction | Exhaustive time |
|---|--:|--:|--:|--:|--:|
| pvp_space | 1.22 T | 1.20 T | 12.65 B | 96.1× | 42.2 min |
| pvp_station | 1.22 T | 1.20 T | 13.59 B | 89.5× | 45.3 min |
| red_moving_space | 1.22 T | 1.20 T | 26.17 B | 46.5× | 87.2 min |
| waves | 1.22 T | 1.20 T | 15.31 B | 79.5× | 51.0 min |
| mission_bosses | 1.22 T | 1.20 T | 265.33 M | 4584.5× | 53.1 s |
| q_trial | 1.22 T | 1.20 T | 10.35 B | 117.5× | 34.5 min |
| solo_armadas | 1.22 T | 1.20 T | 3.86 B | 315.0× | 12.9 min |
| group_armadas | 1.22 T | 1.20 T | 3.66 B | 332.3× | 12.2 min |
| assaults | 1.22 T | 1.20 T | 195.55 M | 6220.2× | 39.1 s |
| invading_entities | 1.22 T | 1.20 T | 9.93 B | 122.5× | 33.1 min |
| outpost_armadas | 1.22 T | 1.20 T | 526.68 M | 2309.5× | 1.8 min |
| outpost_retaliation_attackers | 1.22 T | 1.20 T | 512.04 M | 2375.6× | 1.7 min |

At a realistic confirm depth of **1000 sims/crew**, the same final spaces project to: red_moving_space
29 h · waves 17 h · pvp_space 14 h · q_trial and invading_entities ~11 h · solo/group armadas ~4 h ·
outpost_* ~35 min · mission_bosses 18 min · assaults 13 min.

### Officer-pool sizes (raw → final)

| Scenario | Captains | Bridge | Below-decks |
|---|--:|--:|--:|
| pvp_space | 209 → 116 | 300 → 155 | 93 → 39 |
| pvp_station | 209 → 123 | 300 → 156 | 93 → 39 |
| red_moving_space | 209 → 105 | 300 → 165 | 93 → 49 |
| waves | 209 → 101 | 300 → 163 | 93 → 42 |
| mission_bosses | 209 → 82 | 300 → 108 | 93 → 16 |
| q_trial | 209 → 100 | 300 → 151 | 93 → 39 |
| solo_armadas | 209 → 95 | 300 → 142 | 93 → 30 |
| group_armadas | 209 → 94 | 300 → 139 | 93 → 30 |
| assaults | 209 → 75 | 300 → 97 | 93 → 16 |
| invading_entities | 209 → 99 | 300 → 143 | 93 → 40 |
| outpost_armadas | 209 → 80 | 300 → 100 | 93 → 21 |
| outpost_retaliation_attackers | 209 → 81 | 300 → 98 | 93 → 21 |

Per-seat cuts compound: `red_moving_space` shrinks each pool ~2× (captains), ~1.8× (bridge), ~1.9×
(below-decks), which multiply to the 46× crew-count reduction. Scenarios with aggressive eligibility
coverage (assaults, mission_bosses) trim below-decks from 93 to 16, and that factor on
`C(below, 3)` drives most of their thousand-fold reductions.

## Search-quality tradeoff

The reductions are *exclusions of officers whose seat ability does not function against the scenario*
(eligibility) or *deliberate curation opt-outs* (bans) — not statistical pruning of plausibly-good
crews. So the dominant cut (eligibility) should not drop winning crews: an officer the matrix marks
"does not work" contributes no scenario-relevant buff. The residual risk is matrix mislabels; those
are auditable per-ability in [`data/officers/eligibility_matrix.json`](../data/officers/eligibility_matrix.json)
and covered by the eligibility coverage tests. The ban list is the only place a *functional* officer
is removed; it is intentionally tiny (see [OPTIMIZATION_SPECIAL_HEURISTICS.md](OPTIMIZATION_SPECIAL_HEURISTICS.md)).
