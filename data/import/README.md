# Spreadsheet / CSV import

Place CSV files here and run the corresponding importer.

## Officer roster (your owned officers)

Import which officers you own so the optimizer only suggests crew you have.

- **Folder:** Put roster **sources** next to the profile they belong to, e.g. **`profiles/demo/my_roster.txt`** (bundled sample) or **`profiles/<profile_id>/my_roster.txt`** for your own profile.
- **Command:** `kobayashi import profiles/demo/my_roster.txt` — or, with the same profile selected as for `--profile`, a **bare filename** resolves under that profile directory: `kobayashi import my_roster.txt` → `profiles/<effective_profile>/my_roster.txt`.
- **Format:** One line per officer, comma-separated: `name,tier,level`. Optional first line header `name,tier,level` is ignored.
  - **Name** is required. Apostrophes in names (e.g. D'Vana) are fine. If a name contains a comma, put it in double quotes (e.g. `"Kirk, James",3,45`).
  - **Tier** and **level** are optional. You can write tier as `T3`, `Tier 2`, or `2`; level as `lvl 20`, `LVL20`, or `20`.
  - **Failsafe:** If you give only the name, the importer assumes max tier and max level. If you give name and tier, it assumes max level for that tier.
- **Example:**

  ```text
  name,tier,level
  Kirk,3,45
  Spock,T2,lvl 20
  McCoy
  "Kirk, James",1,30
  ```

- The app writes **`profiles/<profile>/roster.imported.json`** (the same file the Community Mod merges into). For Spocks.club JSON export, use a `.json` file: `kobayashi import export.json`.

## Forbidden / Chaos tech

- **File:** `forbidden_chaos_tech.csv`
- **Command:** `cargo run --bin import_forbidden_chaos`
- **Output:** `data/forbidden_chaos_tech.json`

**Columns (header row optional):** name, tech_type, tier, fid, stat, value, operator

- `name`: tech name (e.g. "Ablative Armor"); matched to upstream translations to fill missing `fid` when possible
- `tech_type`: "forbidden" or "chaos"
- `tier`: numeric tier (optional; used with level/tier scaling when enabled)
- `fid`: game id for sync (`profiles/.../forbidden_tech.imported.json`); optional if upstream name match works
- `stat`: stat key (e.g. weapon_damage, armor, pierce, shield_mitigation, hull_hp)
- `value`: numeric value (e.g. 0.15 for +15%)
- `operator`: "add" or "multiply" (default add)

Multiple rows with the same name are merged into one record with multiple bonuses.

**S31 Torpedo Pods (`fid` 473132032):** When [`../upstream/data-stfc-space/forbidden_tech/473132032.json`](../upstream/data-stfc-space/forbidden_tech/473132032.json) is present, rebaseline the six `S31 Torpedo Pods` rows from that file: for each non-empty `buffs[].buffs[]` with `value_is_percentage: true`, take `values[level - 1].value` (1-based tech level) and write `value` as **decimal** (e.g. `8` → `0.08`). The current CSV matches **level 46** (`values[45]`) for loca `56568`–`56571` mapped to `armor` / `shield_mitigation` / `dodge` (same %), `hull_hp`, `pierce`, and `weapon_damage`. Upstream copy still describes Battleship; Kobayashi applies generic combat keys.

**Chaos tech (`tech_type: chaos`):** [`../../scripts/build_chaos_tech_csv_rows.mjs`](../../scripts/build_chaos_tech_csv_rows.mjs) prints CSV rows (stdout). Stat mapping and value normalization live in [`../../scripts/lib/forbidden_tech_csv_shared.mjs`](../../scripts/lib/forbidden_tech_csv_shared.mjs) (shared with the forbidden-tech builder). By default the script **fetches** `https://data.stfc.space/forbidden_tech/{id}.json`. Use **`--local`** to read only `data/upstream/data-stfc-space/forbidden_tech/{id}.json` (offline, reproducible diffs). Optional manual fixes: [`chaos_tech_buff_overrides.json`](chaos_tech_buff_overrides.json) (`by_buff_id` / `by_loca_id` → `stat`). **Review workflow:** regenerate chaos lines (`--local`), `sort` stdout vs `grep ',chaos,' forbidden_chaos_tech.csv | sort`, merge the chaos block (keep the forbidden block unchanged), then `cargo run --bin import_forbidden_chaos`.

**Forbidden tech (`tech_type: forbidden`):** [`../../scripts/build_forbidden_tech_csv_rows.mjs`](../../scripts/build_forbidden_tech_csv_rows.mjs) reads cached `data/upstream/data-stfc-space/forbidden_tech/{id}.json` (same shared heuristics; use `--missing-only` to append only fids not yet in `data/forbidden_chaos_tech.json`). **Coverage audit:** [`../../scripts/report_forbidden_chaos_fid_coverage.mjs`](../../scripts/report_forbidden_chaos_fid_coverage.mjs) lists summary ids missing from the catalog; add `--strict` to exit non-zero when any upstream summary row is absent (optional CI gate).

### Squadron Forbidden Tech

The 2026-12-24 stfc.space snapshot supplies two items. The CSV records their final values.
`cargo run --locked --bin import_forbidden_chaos` rebuilds the reviewed curves from the cached
details at each import. The curves use the first 30 or 60 levels, without the repeated padding.
Check [the buff bindings](../../src/data/forbidden_chaos.rs) and
[the target conditions](../../src/data/profile/forbidden_tech_special.rs) when the source changes.

| Item and source | Combat scope | Detail values and unlock tiers |
| --- | --- | --- |
| [Protomorphosis T-Cell - Stage I](../upstream/data-stfc-space/forbidden_tech/3441389908.json) | Polaron Solo Squadrons | T1 base damage +1.2 to +5.0. Uncommon Squadron Credits are outside combat. |
| [[PRO] Klingon Mind Scanner](../upstream/data-stfc-space/forbidden_tech/3902065675.json) | Polaron Solo and Raid Squadrons | T1 flat Infusion Capacitors 3,000–25,000, T3 damage +5 to +80, T6 critical chance +0.02 to +0.50, T8 base critical damage +0.5 to +5. |

Both require an equipped item and a Federation, Klingon, or Romulan ship or the U.S.S. Vengeance.
The target must be an NPC of one of those three factions with the appropriate Squadron tag.
The simulator applies the damage fraction to the weapon pool before Inertial Diverters remove
standard damage. This permits Infusion to use the increased base. The damage modifier alone
does not bypass Diverters.

The same snapshot extends three existing [PRO] Infusion Modulator bonuses
(translations 96314–96316) to FKR Squadrons. Preserve battle types 2, 5 and 6 for
ordinary FKR hostiles. For other encounters require a Polaron Solo or Raid
Squadron tag. Officer descriptions 96001, 96002, 96003, 96005 and 96007 use
the same target change. Only Solo targets have playable records in this snapshot.

The [localized descriptions](../upstream/data-stfc-space/translations-forbidden_tech.json)
conflict with the numeric data. T-Cell text says 10–100% and Scanner text lists tiers 2, 5
and 7 for the last three bonuses. The model uses the detail tier groups and raw fractions,
consistent with the Scanner's 500–8,000% damage range. These are source-based assumptions
pending combat-log verification. The snapshot contains only translations for T-Cell Stages II
and III and the Raid targets. The T-Cell credit bonus also disagrees between
the description (0.5–25%) and buff 741810887 (raw 0.75–5). Loot estimates
exclude this bonus pending evidence of its units and stacking.

The LF-normalized SHA-256 digests are
`fd72854657afd99b170e234674f6f1be17fe73c52fd2a35d2dcc86635b05d51a` for T-Cell and
`690912c5596215ce4966dd1ae333958283bfa896f3f6413760a14c99c76cec13` for the Scanner.

### Forbidden tech scaling

- `KOBAYASHI_FT_LEVEL_TIER_SCALING=1` enables approximate scaling for legacy bonuses. Reviewed curves always use the synced tier and level.

## Syndicate reputation

- **CSV file:** `data/import/syndicate_reputation.csv` — or pass an **.xlsx path** (e.g. export of the spreadsheet).
- **Command:** `cargo run --bin import_syndicate_reputation` (uses CSV) or `cargo run --bin import_syndicate_reputation -- "path/to/Syndicate Progression.xlsx"`.
- **Output:** `data/syndicate_reputation.json` (and registry updated).

**CSV columns (header row optional):** level, stat, value, operator

- `level`: Syndicate level (1–80+)
- `stat`: stat key (e.g. weapon_damage, armor, shield_hp)
- `value`: numeric value (e.g. 0.05 for +5%)
- `operator`: "add" or "multiply" (default add)

**XLSX:** The importer reads the **Level By Level Comparison** sheet. Headers use carry-forward for merged cells so each column gets a unique label (Section > Subsection > Bracket, e.g. `Officer_Stats_>_Officer_Attack_>_51-60`). Rows are Syndicate levels; player level brackets are 10-19 … 61-70. The mapping from spreadsheet columns to engine stat keys follows the **"Syndicate bonuses Descriptions"** sheet (one column → one stat; no double-counting). Use `cargo run --bin syndicate_bonuses -- <syndicate_level> <ops_level> --combat-only` to print cumulative combat bonuses.

**Source:** [Syndicate Progression (M80)](https://docs.google.com/spreadsheets/d/1A7HOLqeQUANpQyZUTW__Wrq4MGna4Yl-7S28Gq4SOLw/) by USSSilvis et al. — download as .xlsx and pass the file path, or export the sheet to CSV (one row per level per bonus: level, stat, value, operator).
