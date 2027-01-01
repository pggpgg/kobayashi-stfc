# STFC officers cheat sheet (upstream CSV)

These files are exports of a **community-curated “cheat sheet”** spreadsheet for *Star Trek Fleet Command*. The sheet uses a **standardized vocabulary** to describe officer abilities and **which hostile / enemy types** each effect applies to.

When used carefully as a reference (not as automatic ground truth for in-game behavior), they can **speed up officer ability modeling** and improve **simulator accuracy** by surfacing intended wording, conditions, and scope before those mechanics are encoded in LCARS or code.

## Files in this directory


| File                            | Role                                                                                                                                                                                          |
| ------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `raw-officers-m90-17rc.csv`     | **Source / machine-oriented export** — complete data in the form most suitable for scripts, diffing, and automated ingestion. Treat this as the primary tabular source when building tooling. |


Version suffixes in the filenames (e.g. `m90-17rc`) refer to the spreadsheet **milestone / release** the export was taken from; replace or add files when the community sheet updates.

## Relationship to Kobayashi

Officer combat definitions in this repo live in the canonical catalog (`data/officers/officers.canonical.json`); the runtime builds the LCARS model from it in-process. These CSVs are **upstream reference material**; they do not drive combat until values are validated and translated into the canonical catalog (or documented assumptions). The raw export does feed the optimizer's scenario-eligibility filter: `cargo run --bin import_officer_eligibility` normalizes it into `data/officers/eligibility_matrix.json`. The importer corrects two verdict families without editing the CSV; see `docs/OPTIMIZATION_SPECIAL_HEURISTICS.md`.