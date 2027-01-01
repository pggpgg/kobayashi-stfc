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
- **Feasibility verdict:** bans + eligibility alone bring full-catalog exhaustive search into reach
  only for the narrowest scenarios (assaults, mission bosses, outposts), in about one to four hours
  at 50 sims/crew. At realistic confirm depth even these take one to two days, armadas take weeks
  and the 10–26 B crews of every other scenario take months. There, tiered/genetic search and the
  per-profile **owned-roster** narrowing (already shipped, not measured here) remain the practical
  reducers.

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

**Exhaustive time** projects the final stage with the cost model of `/api/optimize/estimate`
([`time_estimate.rs`](../src/optimizer/time_estimate.rs)): the time to prepare every crew and to run
its `sims` fights, divided by the threads of the machine. A fight counts as 3 rounds, the median of
12 PvE matchups of different kinds; they range from 1 to 16 rounds, and the time grows with them. The
projection models *simulation* cost only and ignores the cost of enumerating billions of candidate
tuples in the first place. Treat it as a lower bound on wall-clock.

Caveats: this is the **full catalog** (no `roster.imported.json` filter), so it reflects the worst
case "owns everything"; a real roster is far smaller. Counts depend on the current officer catalog
and will drift as officers are added.

## Snapshot (2027-01-01, below-decks slots: 3, pool mode: strict, 10 threads)

Catalog at time of capture: 209 captain-capable, 300 bridge-capable, 93 below-decks officers →
**1.22 T** raw crews.

### Legal crews per stage — exhaustive time @ 50 sims/crew

| Scenario | Raw | + ban list | + eligibility | Reduction | Exhaustive time |
|---|--:|--:|--:|--:|--:|
| pvp_space | 1.22 T | 1.20 T | 12.65 B | 96.1× | 3.4 days |
| pvp_station | 1.22 T | 1.20 T | 13.59 B | 89.5× | 3.6 days |
| red_moving_space | 1.22 T | 1.20 T | 26.17 B | 46.5× | 7.0 days |
| waves | 1.22 T | 1.20 T | 15.31 B | 79.5× | 4.1 days |
| mission_bosses | 1.22 T | 1.20 T | 265.33 M | 4584.5× | 1.7 h |
| q_trial | 1.22 T | 1.20 T | 10.35 B | 117.5× | 2.8 days |
| solo_armadas | 1.22 T | 1.20 T | 3.86 B | 315.0× | 24.7 h |
| group_armadas | 1.22 T | 1.20 T | 3.66 B | 332.3× | 23.4 h |
| assaults | 1.22 T | 1.20 T | 195.55 M | 6220.2× | 75.0 min |
| invading_entities | 1.22 T | 1.20 T | 9.93 B | 122.5× | 2.6 days |
| outpost_armadas | 1.22 T | 1.20 T | 526.68 M | 2309.5× | 3.4 h |
| outpost_retaliation_attackers | 1.22 T | 1.20 T | 512.04 M | 2375.6× | 3.3 h |

At a realistic confirm depth of **1000 sims/crew**, the same final spaces project to: red_moving_space
119 days · waves 70 days · pvp_* ~60 days · q_trial and invading_entities ~46 days · solo/group armadas
~17 days · outpost_* ~2.3 days · mission_bosses 29 h · assaults 21 h.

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
