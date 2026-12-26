# Scripts

Prefer **`cargo xtask --help`** from the repo root for a single discoverable entry point; each subcommand runs the same steps documented below. Under the hood this crate invokes the `node` / `python` / `cargo` commands in this file.

## Fixed-work simulator throughput

`compare_hot_path.py` compares separately frozen, uninstrumented release builds of
`hot_path_bench`. It requires exact workload and result parity, then retains all
samples from alternating paired blocks. Build manifests can verify compiler,
feature and source identities. Timeouts retain child output and failure metadata.
The [measurement report](../docs/performance/2026-10-26.md) gives commands, scopes
and the distinction between throughput gain and elapsed-time reduction. Run the
Python script tests with `python -m unittest discover -s scripts/test -p "test_*.py"`.

## Optimizer API contracts

Optimizer transport types are aliases of the bundled OpenAPI schemas. When Rust optimizer
DTOs change, export their schema graph, update the optimizer components, and regenerate
the frontend declarations (frontend dependencies must be installed):

```powershell
cargo run --bin export_optimizer_schemas > target/optimizer-schemas.json
node scripts/refresh_optimizer_openapi.mjs target/optimizer-schemas.json
npm run gen:api --prefix frontend
```

The updater preserves reviewed descriptions and validation bounds. It also reflects
response fields omitted by Serde separately from nullable request inputs. Review the
resulting OpenAPI diff and run `openapi_optimizer_wire_contract`, the existing OpenAPI
contract/parity tests, and frontend type checking. Client-only callbacks stay outside
the generated transport types.

## Source-verified research stat mapping

`extract_stfc_research_buff_semantics.mjs <cache.bin> <new-output.json>` extracts
selected static HP, weapon and critical BuffSpecs without player state. The
research importer requires the reviewed tracked manifest, preserves native raw
units and class gates, and quarantines unsupported native scope before any
historical map or text inference. A full `--from-upstream --limit 0` import also
regenerates the public project-name coverage/exclusion report. See
[RESEARCH_CLIENT_STAT_MAPPING.md](../docs/RESEARCH_CLIENT_STAT_MAPPING.md) for the
native proof, supported definitions, limitations and regeneration commands.

## Native Syndicate rewards

`extract_native_syndicate_rewards.mjs --static-cache <cache.bin> --check` verifies
the complete reviewed `LoyaltySpecs` reward catalog without player data. Omit
`--check` to regenerate `data/native_syndicate_rewards.json` from the pinned source.
Global rewards use Ops snapshots; building links retain their own ranks and gates.
Run `node --test scripts/test/native_syndicate_rewards.test.mjs` for parser tests.
`cargo run --bin syndicate_bonuses -- 45 61 --combat-only` prints a definition
report; it does not add another copy of active synced buffs. See the
[account bonus audit](../docs/ACCOUNT_COMBAT_BONUSES.md) for evidence and limits.

## Native officer base CoreStats

`extract_native_officer_core_stats.mjs --static-cache <cache.bin>` extracts the
reviewed OfficerSpecs and OfficerCoreStatSpecs groups into
`data/native_officer_core_stats.json`. It reads no player state. The optional
`--upstream-officers` directory supplies exact source-file bindings; `--check`
compares the deterministic generated catalog without writing it. Unknown cache
digests and malformed schema/UTF-8/ID data are rejected. Run
`node --test scripts/test/native_officer_core_stats.test.mjs` for extractor
regressions. The [data contract](../data/README.md#native-officer-base-corestats)
describes native rounding and conservative fallback after upstream changes.

## Snapshot-bound combat replay

`node scripts/replay_snapshot.mjs --help` lists the frozen-capture replay options.
The runner verifies capture and observation hashes, checks the selected ship,
crew and hostile, and launches an isolated server with a synthetic profile.
It compares measured mitigation intervals with current simulator predictions;
known discrepancies remain visible. It does not overwrite live profiles or
claim that a seeded fight reconstructs the game RNG. See
[snapshot replay validation](../docs/SNAPSHOT_REPLAY_VALIDATION.md) for input
requirements, privacy, report statuses and limitations.

## Inspect local STFC combat configuration

Read an explicitly selected `ServerRequestCache` protobuf response and extract
only static `BattleConfig`, `MitigationCapsSpecs`, and
`GlobalDamageReductionConfig` groups:

```powershell
node scripts/inspect_stfc_combat_config.mjs 'C:\path\to\cache.bin' --output target/combat-config.json
npm run test:scripts
```

The report includes source hashes and byte offsets. It omits other payloads,
never evaluates equation strings, and refuses to overwrite an existing output.
Cached values do not establish current server behavior. See
[the REA investigation](../docs/STFC_CLIENT_REVERSE_ENGINEERING.md) for schema
provenance, client analysis, and unresolved combat questions.

## Automated refresh (CI)

A **weekly** GitHub Action ([`.github/workflows/data-refresh.yml`](../.github/workflows/data-refresh.yml)) runs the v2 data pipeline with `Swatinem/rust-cache` and `cargo nextest`:

1. Snapshot all 6 combat-relevant summaries (`ship`, `hostile`, `research`, `officer`, `building`, `forbidden_tech`) and `data/pipeline_manifest.json`.
2. Fetch catalog summaries & translations concurrently (`node scripts/fetch_stfcspace_page_upstream.mjs --no-sample-ship --concurrency 6`) with retries, timeouts, conditional ETag caching, and atomic writes.
3. Compute content-aware summary drift (`node scripts/check_stfcspace_summary_drift.mjs --all-domains --compare-dir /tmp/before --json-out /tmp/drift.json --markdown-out /tmp/summary_drift.md`) — detecting added, removed, and **in-place stat-rebalanced** IDs.
4. Fetch entity details concurrently (`--concurrency 6`, ETag conditional cache): ships use `--full` on schedule (`--since-drift` otherwise), hostiles/research use missing-only + `--since-drift` (or `--full` on manual `full_fetch`), and officers/forbidden_tech use `--missing-only` so existing committed officer SHA-256 bindings stay untouched.
5. Normalize via the declarative DAG (`npm run data:refresh -- --stfcspace --write-manifest --continue-on-coverage-gap`) and update deterministic `data/pipeline_manifest.json`.
6. **Hard gate:** `cargo nextest run --profile ci` (core combat/schema tests) + `cargo run --bin validate_data` must pass or PR publication is blocked.
7. **Soft triage gate:** upstream coverage-baseline checks (`building_opaque_buff_baseline`, `hostile_ability_catalog_parity`, `validate_stfcspace_mapping.mjs`) are classified by `scripts/generate_refresh_triage.mjs`. When new upstream content introduces unmodeled buffs/abilities, the workflow opens a **Draft `[Needs Triage]` PR** with an actionable checklist, drift table, pipeline timings, and manifest digest diff instead of failing silently in Actions logs.

Run the [offline scrape report](report_stfcspace_coverage.mjs) after a refresh.

```bash
node scripts/report_stfcspace_coverage.mjs --strict --json-out target/scrape_coverage.json
```

The report compares unique summary IDs with readable, ID-matched detail files and
the ship registry, hostile index, research catalog, canonical officers, building index
and Forbidden/Chaos Tech catalog. Buildings use summaries directly. Research imports
only mapped combat nodes. A catalog match does not establish complete ability support.
The JSON includes all unmatched IDs and translation-only names. The Markdown output
shows samples. Use `--markdown-out PATH` to save it.

Use `--compare-ref HEAD` before committing a refresh to compare full officer and
Forbidden Tech buff descriptions with the previous catalog. The workflow uses this
option. For a committed refresh, specify its parent. Changed descriptions that
mention targets or ships trigger draft review and fail `--strict`. The report
lists each localization ID once per source and includes both texts in JSON.
Review these candidates manually. A wording change can be a terminology update.

The refresh workflow supplies `--catalog-fetch` with the catalog fetcher's JSON log
to include detail fetch counts from that run in the PR and Actions summary.
Missing or invalid details, stale fallbacks and missing catalog IDs outside the research
subset trigger draft triage and a nonzero exit with `--strict`. Extra cache files and
translation-only names are informational. The refresh artifact includes `scrape_coverage.json`.

**One open refresh at a time:** each run opens its own `automated/data-refresh-<run_id>` branch, so a run that produces a PR also comments on and closes any older still-open refresh PR (and deletes its branch). An older refresh is strictly superseded — same pipeline, older upstream snapshot — and leaving it open is misleading: its `Upstream summary drift` check compares *that* branch against live upstream, so it stays red purely for being stale, which reads as the refresh failing. A run that changes nothing closes nothing, since the existing PR is then still the valid pending refresh.

**CI drift gate:** every CI run includes job `upstream_drift` ([`.github/workflows/ci.yml`](../.github/workflows/ci.yml)), which reports when live data.stfc.space ship/hostile/research summaries diverge from committed caches. Drift blocks main and `automated/data-refresh-*` PRs; it is diagnostic on unrelated feature PRs while a dedicated refresh can be reviewed. Remediation: merge the weekly bot PR or refresh locally.

**Local check:**

```bash
cargo xtask check-upstream-drift
# or: node scripts/check_stfcspace_summary_drift.mjs --check
# all 6 combat domains with content-hash diff:
node scripts/check_stfcspace_summary_drift.mjs --check --all-domains --include-modified
```

**Manual run:** Actions → **Data refresh (stfc.space)** → *Run workflow*. Inputs:

| Input | Effect |
|-------|--------|
| `full_fetch` | Pass `--full` to ship, hostile, and research detail fetchers (uses ETag conditional cache). |
| `concurrency` | Bounded parallel HTTP workers (`1`–`16`, default `6`). |
| `dry_run` | Run fetch + normalize + tests but **skip** opening a PR. |

Scheduled runs use ships `--full` (with ETag `304 Not Modified` reuse) automatically; hostiles/research use missing-only + `--since-drift` unless **full_fetch** is enabled on manual dispatch.

## Single data-refresh entrypoint (v2 DAG + manifest)

From the **repo root**, run importers and normalizers in deterministic topological order:

```bash
# Default: CSV-based importers only (forbidden tech, syndicate if CSV present)
npm run data:refresh

# data.stfc.space pipeline (needs cache under data/upstream/data-stfc-space/ — see below)
npm run data:refresh -- --stfcspace --write-manifest

# Preview the resolved DAG plan without mutating disk
npm run data:refresh -- --stfcspace --dry-run

# Run a single subset of DAG stages (see --list-stages)
npm run data:refresh -- --stages stfcspace:buildings,verify:manifest --write-manifest

# Check or regenerate deterministic provenance manifest (data/pipeline_manifest.json)
cargo xtask pipeline-manifest --check
cargo xtask pipeline-manifest --write

# Everything above (long-running; needs upstream data on disk)
npm run data:refresh -- --all
```

Implementation: `scripts/data-refresh.mjs` (backed by `scripts/lib/pipeline_dag.mjs`, `scripts/lib/pipeline_manifest.mjs`, and `scripts/lib/stfcspace_http.mjs`). `cargo xtask check-generated` verifies both `data/ships_extended/` and `data/pipeline_manifest.json`. **Canonical order** (do not reorder without updating the DAG and this doc):

| Phase | Steps |
|-------|--------|
| **Core** (default) | `cargo run --bin import_forbidden_chaos` → `cargo run --bin import_syndicate_reputation` if `data/import/syndicate_reputation.csv` exists |
| **data.stfc.space** (`--stfcspace`) | Requires `summary-ship.json` + `translations-ships.json` under `data/upstream/data-stfc-space/`. Then: `python scripts/build_ship_registry.py` → `cargo run --bin normalize_data_stfc_space` → `cargo run --bin normalize_hostiles_stfc_space` (if `hostiles/*.json` present) → `python3 scripts/generate_full_hostile_ability_catalog.py` (same condition) → `node scripts/build_hull_id_registry.mjs` → `node scripts/import_stfcspace_buildings.mjs` (`--from-upstream` if `summary-building.json` exists, else live fetch) → `node scripts/import_stfcspace_research.mjs --from-upstream --limit 0` if `summary-research.json` + `research/*.json` exist |

**CI:** The integration test `tests/scenario_research_integration_tests.rs` requires a populated `data/research_catalog.json` when `CI=true` (GitHub Actions). If you work without that file, other tests still run; the scenario test skips unless you set `KOBAYASHI_REQUIRE_RESEARCH_CATALOG=1` to match CI.

Reviewed Quantum Slipstream rank curves are maintained separately from CSV
summary values. With a saved native static cache, run
`node scripts/apply_native_forbidden_health_curves.mjs <cache.bin> data/forbidden_chaos_tech.json data/native_forbidden_health_curves.json`.
The extractor reads only the reviewed static buff rows, checks their upstream
identity and tier unlocks, and retains native units. The CSV importer preserves
these verified curves. Combat requires the equipped item and owned rank; a
catalog summary value cannot replace missing equipment or rank context.
Temporal Conduit's Apex Barrier and Hull Breach chance curves come from
`data/upstream/data-stfc-space/forbidden_tech/258464522.json`. Use the native
tier unlocks and values through the highest playable level. The CSV rows keep
both reviewed curves through subsequent imports.

Reviewed native hostile records use a separate source supplement. Run
`node scripts/import_native_hostile_snapshot.mjs --cache <static-cache.bin> --write`
to extract the selected static hull, components and ability rows into
`data/native_hostile_static_snapshot.json`. The allowlist admits only the
verified level-62 V'ger Gorn Hunter. It does not read player groups or battle logs.
Raw component values, duplicate weapon slots, source hashes and unresolved buffs
remain explicit. This does not create a data.stfc.space API response.

Run `node scripts/import_native_hostile_snapshot.mjs --write` to regenerate the
normalized supplement from its public snapshot, or use `--check` for a read-only
drift check. The bulk hostile normalizer reapplies the supplement automatically;
`cargo xtask check-generated` checks it. `NODE` selects the Node executable when
it is unavailable on the default path.

Related docs: [data/README.md](../data/README.md), [docs/STFC_SPACE_DATA_STRATEGY.md](../docs/STFC_SPACE_DATA_STRATEGY.md), [data/import/README.md](../data/import/README.md).

---

## data.stfc.space: catalog vs per-id detail

Research import defaults to all nodes. `--limit N` (N > 0), `--rid ...`, and
`--dump-unmapped` inspect results without replacing the full catalog. Use
`--output PATH` to explicitly save a subset. Building imports reject empty
summaries and summaries missing current building IDs before changing outputs;
`--allow-removals` permits reviewed, intentional removals from a nonempty summary.
The opaque-buff allowlist seeder preserves existing entries and reasons and
refuses to overwrite an unreadable or malformed allowlist.

**Catalog (summaries + translations)** — refresh when you want the latest index and strings (run often):

```bash
python3 scripts/fetch_stfcspace_page_upstream.py
# or: node scripts/fetch_stfcspace_page_upstream.mjs
```

**Per-id JSON** — large; default is **missing-only** (skip if `data/upstream/data-stfc-space/.../{id}.json` exists). Use **`--full`** (or **`--force`**) to overwrite all cached ids from the summary.

If a full fetch fails for an ID whose cached JSON still parses and names that same ID, the fetch log records a stale-cache fallback and the refresh continues. A failed ID without a usable cache still stops the pipeline before normalization or publication.

| Script | Cache directory | Normalizer / next step |
|--------|-----------------|-------------------------|
| `node scripts/fetch_stfcspace_ships.mjs` | `ships/` | `python3 scripts/build_ship_registry.py` → `cargo run --bin normalize_data_stfc_space` |
| `node scripts/fetch_stfcspace_hostiles.mjs` | `hostiles/` | `cargo run --bin normalize_hostiles_stfc_space` |
| `node scripts/fetch_stfcspace_officers.mjs` | `officers/` | After refresh: `python3 scripts/normalize_officer_id_strings.py` syncs decimal ids + **`below_decks` slots** from these files into `officers.canonical.json`, then `cargo run --bin generate_lcars` rebuilds `officers.lcars.yaml` |
| `node scripts/fetch_stfcspace_research.mjs` | `research/` (tracked) | `node scripts/import_stfcspace_research.mjs --from-upstream --limit 0` |
| `node scripts/fetch_stfcspace_forbidden_tech.mjs` | `forbidden_tech/` | Manual / CSV workflows (see `data/README.md` § Forbidden tech) |

**Unknown mappings report:** `cargo run --bin report_unknown_mappings` lists canonical `conditions` tokens that do not map to LCARS yet, hostile `upstream_ship_type` values from `data/hostiles/index.json`, research mapping gaps (unmapped buff ids + suspect global scopes via `scripts/research_mapping_gaps.mjs`), building opaque `buff_*` actionable gaps (vs `data/buildings/opaque_buff_allowlist.json`), and forbidden-tech bonus routing gaps. See [docs/CANONICAL_CONDITIONS.md](../docs/CANONICAL_CONDITIONS.md) § Regenerate unknown-mappings report, [docs/building_gaps.md](../docs/building_gaps.md), [docs/research_unmapped_triage.md](../docs/research_unmapped_triage.md), and [data/README.md](../data/README.md) § Research).

**Building opaque buff gaps:** `node scripts/seed_building_opaque_allowlist.mjs` (`--write` to merge economy/meta entries; `--check` for CI after import). `cargo run --bin report_building_mapping_gaps` (actionable-only Markdown; also `docs/building_gaps.md`). Allowlist: `data/buildings/opaque_buff_allowlist.json`. Baseline: `data/buildings/mapping_gaps_baseline.json`. Regression: `cargo test --test building_opaque_buff_baseline`. Strict validate: `KOBAYASHI_REQUIRE_BUILDING_BONUS_MAPS=1` or `cargo run --bin validate_data -- --strict`.

**Research mapping gaps:** `node scripts/research_mapping_gaps.mjs` (or `--json` for CI/validate). Baseline for regression checks: `data/research/mapping_gaps_baseline.json`. Strict validate: `KOBAYASHI_REQUIRE_RESEARCH_MAPS=1` or `cargo run --bin validate_data -- --strict`.

**Owner-faction triage (human review):** `npm run triage:research:faction` (or `node scripts/triage_research_owner_faction.mjs`) joins `research/*.json`, `translations-research.json` (`research_project_name` / `research_project_description`), and `data/buildings/buff_id_to_semantics.json`, then buckets lines into likely player-hull vs vs-opponent wording. Use `--json` for machine-readable output; `--skip-economy` drops obvious component/repair/tritanium lines so combat candidates surface faster.

**Bulk faction gates on mappings** (experimental; heuristic — review diffs): `npm run gen:research:faction-patch` (same as `node scripts/gen_research_faction_buff_patch.mjs`) merges `attacker_faction` / `defender_faction` into `data/research/buff_id_to_stat.json` for lines emitted by triage (`--skip-economy`). Stats are resolved with the same resolver as `import_stfcspace_research.mjs`. Use `--dry-run` to inspect the patch JSON; `--force-all` regenerates mappings that already declare `attacker_faction`. After substantive mapping edits run `node scripts/import_stfcspace_research.mjs --from-upstream --limit 0` so `research_catalog.json` picks them up.

**Unmapped buff triage:** pipe `--dump-unmapped` JSON to `node scripts/triage_research_unmapped.mjs` (see [docs/research_unmapped_triage.md](../docs/research_unmapped_triage.md)).

**Hull/shield unmapped triage:** same pipe to `node scripts/triage_research_hull_shield_unmapped.mjs`. **Building buff patch:** `node scripts/gen_research_hull_shield_building_buff_patch.mjs` copies shared `hull_hp` / `shield_hp` buff ids from `data/buildings/buff_id_to_stat.json` into `data/research/buff_id_to_stat.json` when they appear in research upstream.

**Orchestrator** (same flags; **`--entities` required** — comma-separated subset):

```bash
npm run fetch:stfcspace:details -- --entities ships,hostiles --limit 50
npm run fetch:stfcspace:details -- --entities ships,hostiles,officers,research,forbidden_tech --full
```

Shared helpers: [scripts/lib/stfcspace_detail_fetch.mjs](lib/stfcspace_detail_fetch.mjs).

### Ability catalogs (ships + hostiles)

| Script | Output | Audit doc |
|--------|--------|-----------|
| `python3 scripts/generate_full_ship_ability_catalog.py` | `data/upstream/data-stfc-space/ship_ability_catalog.json` | [docs/SHIP_ABILITY_COMBAT_NOOP_AUDIT.md](../docs/SHIP_ABILITY_COMBAT_NOOP_AUDIT.md) |
| `python3 scripts/generate_full_hostile_ability_catalog.py` | `data/upstream/data-stfc-space/hostile_ability_catalog.json` | [docs/HOSTILE_ABILITY_COMBAT_NOOP_AUDIT.md](../docs/HOSTILE_ABILITY_COMBAT_NOOP_AUDIT.md) |

Both merge optional `*_catalog_overrides.json` after heuristics. Run after refreshing upstream `ships/` or `hostiles/` detail JSON. The **hostile** generator is wired into `npm run data:refresh -- --stfcspace` (right after the hostile normalizer), because `tests/hostile_ability_catalog_parity.rs` requires a catalog row for every upstream `ability[].id` — without it, any refresh that pulls in a new ability id fails `cargo test`. The ship generator is still manual.

---

## Post-sync verification

After pulling changes from another machine, run:

```bash
npm run verify
```

This mirrors [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) in order:

| Stage | Commands |
|-------|----------|
| **Rust** | `cargo fmt --all -- --check` → `cargo test` → `cargo build --release` → `cargo clippy --all-targets -- -D warnings` → `cargo audit` |
| **Frontend** | `npm ci` → `node ../scripts/audit-frontend.mjs` → `npm run lint` → `npm run typecheck` → `npm run test` → `npm run build` (all in `frontend/`) |
| **Python** | `python -m pip install -r tools/combat_engine/requirements-test.txt` → `python -m pytest tools/combat_engine/tests/ -v` |

**Prerequisites:** stable Rust with `rustfmt` and `clippy` (same as CI), [`cargo-audit`](https://github.com/rustsec/rustsec) on your PATH (`cargo install cargo-audit`), Node.js **20** (see CI), and Python **3.12** with `pip`. The script picks the first working interpreter among `python`, `python3`, and on Windows `py -3.12` / `py -3`, or use **`PYTHON`** to point at an executable (e.g. `PYTHON=C:\\Python312\\python.exe`). Test data: `data/officers/officers.canonical.json` and (recommended) `data/ships_extended/`, `data/hostiles/` indices.

If a tool is not installed locally, you can skip individual steps (not used in CI): `VERIFY_SKIP_CARGO_FMT=1`, `VERIFY_SKIP_CARGO_AUDIT=1`, or `VERIFY_SKIP_PYTHON=1`. If Python is missing entirely, the script exits with a short message instead of an obscure shell error.

After refreshing game data locally, run **`npm run data:refresh`** (with flags as needed), then **`npm run verify`**.
