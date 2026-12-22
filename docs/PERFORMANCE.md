# Measuring simulator and optimizer performance

Use a release build and the same inputs for both revisions. Keep the demo profile,
data catalogs, seed, strategy, worker count and search budget fixed. Confirm both
IDs in the catalog. An unresolved ID can select synthetic combatants in a benchmark.

## Choose a measurement

| Question | Tool |
| --- | --- |
| Did individual fights change? | Compare `hot_path_bench --parity` output from both builds. Check all seeds and traced events before timing. |
| Did the combat loop get faster? | Run [the paired benchmark](performance/2026-10-26.md) with two frozen release executables. Use executed rounds, not the configured limit. |
| Did the search get faster? | Compare `duration_ms` and `scenario.optimizer_funnel.phase_durations_ms` for the same [optimizer request](AUTOMATION.md#use-the-http-api). Compare the ranked rows, trial counts and warnings too. |
| Did a strategy find better crews? | Use the [optimizer method benchmark](../src/bin/optimizer_method_bench.rs) with equal budgets and its reference controls. |

For chains, a trial can stop before the last kill. Report the target and the
number of trials separately. A trial count alone does not give a fight count.
Keep allocation diagnostics out of timing runs. See [benchmark tools](../scripts/README.md).

## Reproduce a long chain search

Send this body to `POST /api/optimize` with `X-Profile-Id: demo` and six Rayon
workers. Run each release executable in its own process with the same catalogs.

```json
{
  "ship": "enterprise_nx_01", "ship_tier": 12, "ship_level": 60,
  "hostile": "1284290168", "strategy": "exhaustive", "seed": 41501,
  "max_candidates": 1200, "sims": 18000,
  "chain": { "enabled": true, "kills_target": 6, "secondary": "max_expected_loot" }
}
```

Two local Windows runs at `0006133c2` took 380.5 and 385.9 seconds. Reusing
combat setup and resetting trial state took 46.3 and 46.1 seconds on the same
machine. The times include the HTTP response and exclude server startup.
Each run returned the same 1,201 ranked crews, including one warm start, with
18,000 trials per crew. Compare the full rows and warnings. Earlier builds can
give identical catalogs different reuse fingerprints because the support buff
map had no fixed order.

This workload repeats short fights many times. The gain depends on how much
time goes into combat setup. Single-fight searches already reused setup and
showed little change in a smaller control.

## Runtime controls

- `KOBAYASHI_RAYON_THREADS` sets the worker count. Unset or zero uses all logical CPUs.
  See [runtime controls](../AGENTS.md#runtime-and-cpu-controls) for admission limits.
- `KOBAYASHI_PERF_LOG=1` logs the time for optimizer stages to stderr.
- `KOBAYASHI_FULLMC_EARLY_STOP=0` disables progressive elimination on the
  balanced exhaustive path. This path enables it by default. Elimination can
  reduce the number of trials for crews outside the leaders.
- `KOBAYASHI_GENETIC_EARLY_STOP=1` enables progressive elimination for genetic
  evaluation. The default is off. See [genetic search](../src/optimizer/genetic.rs)
  and [Monte Carlo controls](../src/optimizer/monte_carlo/simulation.rs).
- To measure fixed work, use the same early-stop settings and check
  `trials_run` on each row. Adaptive phases can have their own stopping rules.

## Criterion regression gate

The [benchmark workflow](../.github/workflows/benchmark-regression.yml) sets
`CI=true` and `KOBAYASHI_RAYON_THREADS=2`. It runs these commands on Ubuntu.

```sh
cargo bench --bench simulator --bench monte_carlo_parallel -- --noplot
cargo xtask bench-check
```

The [checker](../xtask/src/bench_check.rs) compares the benchmark IDs and
medians with [the committed baseline](../benchmark_results.log). A median
more than 10% slower fails the comparison. On failure, the workflow compares
the branch against `main` on the same runner. Use the
[baseline refresh workflow](../.github/workflows/bench-refresh-baseline.yml)
to update the baseline. Keep local numbers out of that file.

The [earlier measurements](https://github.com/pggpgg/kobayashi-stfc/blob/0006133c29c4fc9eb4af7e38e1f8939a838c73eb/docs/PERFORMANCE.md)
predate the current combat loop. They include the historical scaling, cache
and early-stop experiments. The [October report](performance/2026-10-26.md)
retains its raw measurements and workload definitions.
