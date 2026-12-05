//! Regression gate for the cross-method optimizer benchmark (roadmap §1.4).
//!
//! Runs `optimizer_method_bench` with the configuration recorded in the baseline file, reads the
//! `stability` records it emits, and compares them to committed per-method expectations.
//!
//! Three rules, all on search quality rather than speed — timings on shared CI runners move for
//! reasons that have nothing to do with the optimizer:
//!
//! 1. **Recall floor** — a method may not lose more than `recall_drop` of its mean reference
//!    top-K recall.
//! 2. **Regret ceiling** — a method's mean ranking-score regret vs the reference sweep may not
//!    grow by more than `score_regret_increase`.
//! 3. **Control ordering** — every search method must stay at least as good as the stratified
//!    random control, within `control_margin`. This is roadmap principle 2: a lane that cannot
//!    beat random is not earning its complexity.
//!
//! Score regret rather than win-rate regret is the primary signal because PvE win rates saturate:
//! in most matchups every legal crew wins or every legal crew loses, and only hull remaining and
//! round-1 kills separate them.
//!
//! All three rules are applied **per case**, against that case's own baseline entry — numbers from
//! different matchups are never comparable and are never pooled. A gate that quietly covers less
//! than it claims is the failure this guards against, so a configured case that produces no
//! `stability` rows, or that has no baseline entry to score against, is an error rather than a
//! skip.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Bumped when the baseline file's shape changes. v2 made the gate multi-case: `config.case`
/// became `config.cases`, and `methods` gained an outer case key.
const BASELINE_SCHEMA_VERSION: u8 = 2;

/// The stratified random baseline every other lane is measured against.
const CONTROL_METHOD: &str = "random_stratified";

/// Bench invocation the baseline was measured with. Re-running with a different configuration
/// would compare numbers that were never comparable, so this travels with the baseline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchConfig {
    /// Every case the gate runs and scores independently. One matchup cannot show that an
    /// optimizer change generalizes, so a lane must hold its ground on all of them.
    pub cases: Vec<String>,
    pub methods: Vec<String>,
    pub budget_mode: String,
    pub trial_budget: u64,
    pub seed_panel: Vec<u64>,
    pub reference_sims: usize,
    pub reference_max_crews: usize,
    pub recall_top_k: usize,
    #[serde(default)]
    pub prefilter_keep: Vec<usize>,
    pub profile: String,
    /// Optional subset of non-control methods subject to strict `control_ordering` (beating
    /// `random_stratified` within `control_margin`). When empty (default), every non-control
    /// method is checked. Legacy lanes omitted from this list remain strictly gated by their own
    /// `recall_floor` and `regret_ceiling` baselines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub control_gated_methods: Vec<String>,
    /// case -> methods the gate runs on that case but does not score there. For a lane that sits
    /// on the win/lose cliff in a case that is useful for the other lanes: its regret there is
    /// which side of the cliff each seed landed on, not search quality. An ungated method gets no
    /// baseline entry for that case and no recall, regret or control-ordering rule; the run still
    /// records it, and its winner still joins the shared confirmation pass. A denylist rather than
    /// an allowlist, so a newly added lane is gated everywhere until someone measures otherwise.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ungated_methods: BTreeMap<String, Vec<String>>,
}

impl BenchConfig {
    fn is_ungated(&self, case: &str, method: &str) -> bool {
        self.ungated_methods
            .get(case)
            .is_some_and(|methods| methods.iter().any(|m| m == method))
    }

    /// Refuse an `ungated_methods` entry that would silently gate less than it appears to: a case
    /// or method the run does not include (a typo exempts nothing and hides the intent), or a case
    /// with every method exempted, which would run and score nothing.
    fn validate(&self) -> Result<()> {
        for (case, methods) in &self.ungated_methods {
            if !self.cases.contains(case) {
                bail!(
                    "config.ungated_methods names case {case:?}, which config.cases does not run"
                );
            }
            for method in methods {
                if !self.methods.contains(method) {
                    bail!(
                        "config.ungated_methods[{case:?}] names method {method:?}, which config.methods does not run"
                    );
                }
            }
            if self.methods.iter().all(|m| methods.contains(m)) {
                bail!("config.ungated_methods[{case:?}] exempts every method; the case would gate nothing");
            }
        }
        Ok(())
    }

    fn to_args(&self) -> Vec<String> {
        let mut args = vec![
            "--profile".into(),
            self.profile.clone(),
            "--case".into(),
            self.cases.join(","),
            "--methods".into(),
            self.methods.join(","),
            "--budget-mode".into(),
            self.budget_mode.clone(),
            "--trial-budget".into(),
            self.trial_budget.to_string(),
            "--seed-panel".into(),
            self.seed_panel
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(","),
            "--reference-sweep".into(),
            "--reference-sims".into(),
            self.reference_sims.to_string(),
            "--reference-max-crews".into(),
            self.reference_max_crews.to_string(),
            "--recall-top-k".into(),
            self.recall_top_k.to_string(),
        ];
        if !self.prefilter_keep.is_empty() {
            args.push("--prefilter-keep".into());
            args.push(
                self.prefilter_keep
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(","),
            );
        }
        args
    }
}

/// How far a method may drift before the gate fails. Deliberately loose: these are Monte Carlo
/// measurements over a handful of seeds, and a gate that fires on noise gets ignored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tolerances {
    pub recall_drop: f64,
    pub score_regret_increase: f64,
    pub control_margin: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MethodBaseline {
    pub top_k_recall_mean: Option<f64>,
    pub score_regret_mean: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Baseline {
    pub schema_version: u8,
    pub note: String,
    pub config: BenchConfig,
    pub tolerances: Tolerances,
    /// case label -> method -> expectations. Numbers from different cases are never comparable,
    /// so they are never pooled: each case is gated against its own measurements.
    pub methods: BTreeMap<String, BTreeMap<String, MethodBaseline>>,
}

/// One `stability` record from the bench output, reduced to the fields the gate reads.
#[derive(Debug, Clone, Deserialize)]
struct StabilityRow {
    record_kind: String,
    case: String,
    method: String,
    seeds: usize,
    top_k_recall_mean: Option<f64>,
    score_regret_mean: Option<f64>,
}

#[derive(Debug, Clone)]
struct Failure {
    case: String,
    method: String,
    rule: &'static str,
    detail: String,
}

pub struct RunArgs {
    pub repo: PathBuf,
    pub baseline: PathBuf,
    pub input: Option<PathBuf>,
    pub jsonl_out: Option<PathBuf>,
    pub write_baseline: bool,
    pub markdown_out: Option<PathBuf>,
}

pub fn run(args: RunArgs) -> Result<()> {
    let baseline = read_baseline(&args.baseline)?;
    baseline.config.validate()?;
    let jsonl = match &args.input {
        Some(path) => std::fs::read_to_string(path)
            .with_context(|| format!("read bench output {}", path.display()))?,
        None => run_bench(&args.repo, &baseline.config)?,
    };
    if let Some(path) = &args.jsonl_out {
        std::fs::write(path, &jsonl)
            .with_context(|| format!("write bench output {}", path.display()))?;
        eprintln!("Wrote {}", path.display());
    }
    let observed = parse_stability(&jsonl, &baseline.config.cases)?;
    // A case that produced no rows is a silently narrowed gate, which is the failure mode this
    // whole change exists to close — refuse rather than score whatever did run.
    for case in &baseline.config.cases {
        if !observed.contains_key(case) {
            bail!("no stability records for case {case:?} in the bench output");
        }
    }

    if args.write_baseline {
        let updated = Baseline {
            methods: expectations_from(&baseline.config, &observed),
            ..baseline
        };
        let text = serde_json::to_string_pretty(&updated)? + "\n";
        std::fs::write(&args.baseline, text)
            .with_context(|| format!("write baseline {}", args.baseline.display()))?;
        eprintln!(
            "Wrote {} with {} case(s).",
            args.baseline.display(),
            updated.methods.len()
        );
        return Ok(());
    }

    let failures = compare(&baseline, &observed);
    let report = markdown_report(&baseline, &observed, &failures);
    print!("{report}");
    if let Some(path) = &args.markdown_out {
        std::fs::write(path, &report)
            .with_context(|| format!("write markdown {}", path.display()))?;
        eprintln!("Wrote {}", path.display());
    }
    if !failures.is_empty() {
        bail!(
            "optimizer method bench gate failed: {} rule violation(s)",
            failures.len()
        );
    }
    Ok(())
}

/// The per-case expectations `--write-baseline` records: every observed method except those the
/// case exempts in `config.ungated_methods`.
fn expectations_from(
    config: &BenchConfig,
    observed: &ObservedByCase,
) -> BTreeMap<String, BTreeMap<String, MethodBaseline>> {
    observed
        .iter()
        .map(|(case, rows)| {
            let methods = rows
                .iter()
                .filter(|(method, _)| !config.is_ungated(case, method))
                .map(|(method, row)| {
                    (
                        method.clone(),
                        MethodBaseline {
                            top_k_recall_mean: row.top_k_recall_mean,
                            score_regret_mean: row.score_regret_mean,
                        },
                    )
                })
                .collect();
            (case.clone(), methods)
        })
        .collect()
}

fn read_baseline(path: &Path) -> Result<Baseline> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("read baseline {}", path.display()))?;
    let baseline: Baseline = serde_json::from_str(&text)
        .with_context(|| format!("parse baseline {}", path.display()))?;
    if baseline.schema_version != BASELINE_SCHEMA_VERSION {
        bail!(
            "baseline {} has schema_version {}, expected {}",
            path.display(),
            baseline.schema_version,
            BASELINE_SCHEMA_VERSION
        );
    }
    Ok(baseline)
}

fn run_bench(repo: &Path, config: &BenchConfig) -> Result<String> {
    let mut args: Vec<String> = vec![
        "run".into(),
        "--release".into(),
        "--bin".into(),
        "optimizer_method_bench".into(),
        "--".into(),
    ];
    args.extend(config.to_args());
    eprintln!("+ cargo {}", args.join(" "));
    let output = Command::new("cargo")
        .args(&args)
        .current_dir(repo)
        .output()
        .context("failed to spawn `cargo run --bin optimizer_method_bench`")?;
    if !output.status.success() {
        bail!(
            "optimizer_method_bench exited with {:?}\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Group the run's stability rows by case, keeping only the cases the baseline asked for.
type ObservedByCase = BTreeMap<String, BTreeMap<String, StabilityRow>>;

fn parse_stability(jsonl: &str, cases: &[String]) -> Result<ObservedByCase> {
    let mut out: ObservedByCase = BTreeMap::new();
    for line in jsonl.lines() {
        let line = line.trim();
        if line.is_empty() || !line.starts_with('{') {
            continue;
        }
        // Lane and reference records share the stream; only stability rows deserialize cleanly
        // into StabilityRow, and non-stability kinds are skipped by tag.
        let Ok(row) = serde_json::from_str::<StabilityRow>(line) else {
            continue;
        };
        if row.record_kind != "stability" || !cases.contains(&row.case) {
            continue;
        }
        out.entry(row.case.clone())
            .or_default()
            .insert(row.method.clone(), row);
    }
    Ok(out)
}

fn compare(baseline: &Baseline, observed: &ObservedByCase) -> Vec<Failure> {
    let mut failures = Vec::new();
    // A case added to `config.cases` without a corresponding `methods` entry would otherwise run
    // and be scored against nothing — a gate that looks wider than it is. Fail instead.
    for case in &baseline.config.cases {
        if !baseline.methods.contains_key(case) {
            failures.push(Failure {
                case: case.clone(),
                method: "*".to_string(),
                rule: "unbaselined case",
                detail:
                    "config.cases lists this case but the baseline has no expectations for it; \
                         run `cargo xtask optimizer-bench-check --write-baseline`"
                        .to_string(),
            });
        }
    }
    for (case, expected_methods) in &baseline.methods {
        let empty = BTreeMap::new();
        let rows = observed.get(case).unwrap_or(&empty);
        failures.extend(compare_case(baseline, case, expected_methods, rows));
    }
    failures
}

fn compare_case(
    baseline: &Baseline,
    case: &str,
    expected_methods: &BTreeMap<String, MethodBaseline>,
    observed: &BTreeMap<String, StabilityRow>,
) -> Vec<Failure> {
    let mut failures = Vec::new();
    for (method, expected) in expected_methods {
        // A hand-edited baseline can still carry an entry for an exempted lane; the exemption wins.
        if baseline.config.is_ungated(case, method) {
            continue;
        }
        let Some(row) = observed.get(method) else {
            failures.push(Failure {
                case: case.to_string(),
                method: method.clone(),
                rule: "missing",
                detail: "baseline expects this method but the run produced no stability record"
                    .to_string(),
            });
            continue;
        };
        if let Some(expected_recall) = expected.top_k_recall_mean {
            let floor = expected_recall - baseline.tolerances.recall_drop;
            if row.top_k_recall_mean.is_none_or(|actual| actual < floor) {
                failures.push(Failure {
                    case: case.to_string(),
                    method: method.clone(),
                    rule: "recall floor",
                    detail: match row.top_k_recall_mean {
                        Some(actual) => format!(
                            "recall {actual:.3} below floor {floor:.3} (baseline {expected_recall:.3})"
                        ),
                        None => format!("recall missing (baseline {expected_recall:.3})"),
                    },
                });
            }
        }
        if let Some(expected_regret) = expected.score_regret_mean {
            let ceiling = expected_regret + baseline.tolerances.score_regret_increase;
            if row.score_regret_mean.is_none_or(|actual| actual > ceiling) {
                failures.push(Failure {
                    case: case.to_string(),
                    method: method.clone(),
                    rule: "regret ceiling",
                    detail: match row.score_regret_mean {
                        Some(actual) => format!(
                            "score regret {actual:.5} above ceiling {ceiling:.5} (baseline {expected_regret:.5})"
                        ),
                        None => format!("score regret missing (baseline {expected_regret:.5})"),
                    },
                });
            }
        }
    }
    if let Some(control_row) = observed.get(CONTROL_METHOD) {
        let Some(control) = control_row.score_regret_mean else {
            failures.push(Failure {
                case: case.to_string(),
                method: CONTROL_METHOD.to_string(),
                rule: "control ordering",
                detail: "random control score regret missing".to_string(),
            });
            return failures;
        };
        for (method, row) in observed {
            if method == CONTROL_METHOD || baseline.config.is_ungated(case, method) {
                continue;
            }
            if !baseline.config.control_gated_methods.is_empty()
                && !baseline
                    .config
                    .control_gated_methods
                    .iter()
                    .any(|m| m == method)
            {
                continue;
            }
            let Some(actual) = row.score_regret_mean else {
                continue;
            };
            let limit = control + baseline.tolerances.control_margin;
            if actual > limit {
                failures.push(Failure {
                    case: case.to_string(),
                    method: method.clone(),
                    rule: "control ordering",
                    detail: format!(
                        "score regret {actual:.5} worse than the random control {control:.5} (+{:.5} allowed)",
                        baseline.tolerances.control_margin
                    ),
                });
            }
        }
    }
    failures
}

fn fmt_opt(value: Option<f64>, places: usize) -> String {
    value.map_or_else(|| "—".to_string(), |v| format!("{v:.places$}"))
}

fn markdown_report(baseline: &Baseline, observed: &ObservedByCase, failures: &[Failure]) -> String {
    let mut s = String::new();
    s.push_str("## Optimizer method bench\n\n");
    s.push_str(&format!(
        "{} mode, {} trials/lane, seeds {:?}, reference {} sims × ≤{} crews, recall@{}.\n",
        baseline.config.budget_mode,
        baseline.config.trial_budget,
        baseline.config.seed_panel,
        baseline.config.reference_sims,
        baseline.config.reference_max_crews,
        baseline.config.recall_top_k,
    ));
    for (case, rows) in observed {
        let expected_methods = baseline.methods.get(case).cloned().unwrap_or_default();
        s.push_str(&format!("\n### Case `{case}`\n\n"));
        s.push_str("| method | seeds | recall@K | baseline | score regret | baseline | |\n");
        s.push_str("|---|---:|---:|---:|---:|---:|:--:|\n");
        for (method, row) in rows {
            let expected = expected_methods.get(method).cloned().unwrap_or_default();
            let ok = !failures
                .iter()
                .any(|f| &f.method == method && &f.case == case);
            let status = if baseline.config.is_ungated(case, method) {
                "not gated"
            } else if ok {
                "✅"
            } else {
                "❌"
            };
            s.push_str(&format!(
                "| `{}` | {} | {} | {} | {} | {} | {} |\n",
                method,
                row.seeds,
                fmt_opt(row.top_k_recall_mean, 3),
                fmt_opt(expected.top_k_recall_mean, 3),
                fmt_opt(row.score_regret_mean, 5),
                fmt_opt(expected.score_regret_mean, 5),
                status,
            ));
        }
    }
    s.push_str(&format!(
        "\nTolerances: recall may drop {:.3}, score regret may rise {:.5}, and {} must stay within {:.5} of the `{}` control.\n",
        baseline.tolerances.recall_drop,
        baseline.tolerances.score_regret_increase,
        if baseline.config.control_gated_methods.is_empty() {
            "every lane".to_string()
        } else {
            baseline
                .config
                .control_gated_methods
                .iter()
                .map(|m| format!("`{m}`"))
                .collect::<Vec<_>>()
                .join(", ")
        },
        baseline.tolerances.control_margin,
        CONTROL_METHOD,
    ));
    if failures.is_empty() {
        s.push_str("\nAll rules passed.\n");
    } else {
        s.push_str("\n**Failures**\n\n");
        for f in failures {
            s.push_str(&format!(
                "- `{}` / `{}` — {}: {}\n",
                f.case, f.method, f.rule, f.detail
            ));
        }
    }
    s.push_str("\n_Workflow: `optimizer-method-bench.yml`. Refresh with `cargo xtask optimizer-bench-check --write-baseline`._\n");
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn baseline() -> Baseline {
        Baseline {
            schema_version: BASELINE_SCHEMA_VERSION,
            note: "test".into(),
            config: BenchConfig {
                cases: vec!["case_a".into()],
                methods: vec!["tiered".into(), CONTROL_METHOD.into()],
                budget_mode: "equal-trials".into(),
                trial_budget: 40_000,
                seed_panel: vec![7, 11],
                reference_sims: 400,
                reference_max_crews: 800,
                recall_top_k: 10,
                prefilter_keep: vec![],
                profile: "demo".into(),
                control_gated_methods: vec![],
                ungated_methods: BTreeMap::new(),
            },
            tolerances: Tolerances {
                recall_drop: 0.2,
                score_regret_increase: 0.01,
                control_margin: 0.005,
            },
            methods: BTreeMap::from([(
                "case_a".to_string(),
                BTreeMap::from([(
                    "tiered".to_string(),
                    MethodBaseline {
                        top_k_recall_mean: Some(0.5),
                        score_regret_mean: Some(0.002),
                    },
                )]),
            )]),
        }
    }

    fn row(method: &str, recall: Option<f64>, regret: Option<f64>) -> StabilityRow {
        StabilityRow {
            record_kind: "stability".into(),
            case: "case_a".into(),
            method: method.into(),
            seeds: 2,
            top_k_recall_mean: recall,
            score_regret_mean: regret,
        }
    }

    /// Wrap a single case's rows the way `parse_stability` returns them.
    fn observed_for(case: &str, rows: BTreeMap<String, StabilityRow>) -> ObservedByCase {
        BTreeMap::from([(case.to_string(), rows)])
    }

    #[test]
    fn matching_run_passes() {
        let observed = observed_for(
            "case_a",
            BTreeMap::from([
                ("tiered".to_string(), row("tiered", Some(0.5), Some(0.002))),
                (
                    CONTROL_METHOD.to_string(),
                    row(CONTROL_METHOD, Some(0.1), Some(0.010)),
                ),
            ]),
        );
        assert!(compare(&baseline(), &observed).is_empty());
    }

    #[test]
    fn recall_within_tolerance_passes_but_below_it_fails() {
        let ok = observed_for(
            "case_a",
            BTreeMap::from([("tiered".to_string(), row("tiered", Some(0.31), Some(0.002)))]),
        );
        assert!(compare(&baseline(), &ok).is_empty());
        let bad = observed_for(
            "case_a",
            BTreeMap::from([("tiered".to_string(), row("tiered", Some(0.29), Some(0.002)))]),
        );
        let failures = compare(&baseline(), &bad);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].rule, "recall floor");
    }

    #[test]
    fn regret_growth_beyond_tolerance_fails() {
        let bad = observed_for(
            "case_a",
            BTreeMap::from([("tiered".to_string(), row("tiered", Some(0.5), Some(0.02)))]),
        );
        let failures = compare(&baseline(), &bad);
        assert!(failures.iter().any(|f| f.rule == "regret ceiling"));
    }

    #[test]
    fn missing_observed_metrics_fail_configured_rules() {
        let observed = observed_for(
            "case_a",
            BTreeMap::from([
                ("tiered".to_string(), row("tiered", None, None)),
                (CONTROL_METHOD.to_string(), row(CONTROL_METHOD, None, None)),
            ]),
        );
        let failures = compare(&baseline(), &observed);
        assert!(
            failures.iter().any(|f| f.rule == "recall floor"),
            "{failures:?}"
        );
        assert!(
            failures.iter().any(|f| f.rule == "regret ceiling"),
            "{failures:?}"
        );
        assert!(
            failures.iter().any(|f| f.rule == "control ordering"),
            "{failures:?}"
        );
    }

    #[test]
    fn a_lane_worse_than_the_random_control_fails() {
        let observed = observed_for(
            "case_a",
            BTreeMap::from([
                ("tiered".to_string(), row("tiered", Some(0.5), Some(0.009))),
                (
                    CONTROL_METHOD.to_string(),
                    row(CONTROL_METHOD, Some(0.1), Some(0.001)),
                ),
            ]),
        );
        let failures = compare(&baseline(), &observed);
        assert!(
            failures.iter().any(|f| f.rule == "control ordering"),
            "{failures:?}"
        );
    }

    #[test]
    fn a_configured_case_with_no_baseline_entry_fails() {
        let mut b = baseline();
        b.config.cases.push("case_b".into());
        let observed = observed_for(
            "case_a",
            BTreeMap::from([("tiered".to_string(), row("tiered", Some(0.5), Some(0.002)))]),
        );
        let failures = compare(&b, &observed);
        assert!(
            failures
                .iter()
                .any(|f| f.rule == "unbaselined case" && f.case == "case_b"),
            "{failures:?}"
        );
    }

    #[test]
    fn a_method_the_baseline_expects_but_the_run_skipped_fails() {
        let failures = compare(&baseline(), &ObservedByCase::new());
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].rule, "missing");
    }

    #[test]
    fn parse_skips_lane_and_reference_records() {
        let jsonl = concat!(
            r#"{"record_kind":"lane","case":"case_a","method":"tiered","seed":7}"#,
            "\n",
            r#"{"record_kind":"reference","case":"case_a","seed":7}"#,
            "\n",
            r#"{"record_kind":"stability","case":"case_a","method":"tiered","seeds":2,"top_k_recall_mean":0.45,"score_regret_mean":0.003}"#,
            "\n",
            r#"{"record_kind":"stability","case":"other","method":"tiered","seeds":2,"top_k_recall_mean":0.9,"score_regret_mean":0.0}"#,
            "\n",
        );
        let parsed = parse_stability(jsonl, &["case_a".to_string()]).expect("parse");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed["case_a"]["tiered"].top_k_recall_mean, Some(0.45));
    }

    #[test]
    fn control_gated_methods_scopes_control_ordering_while_keeping_regret_ceilings() {
        let mut b = baseline();
        b.config.control_gated_methods = vec!["portfolio".into()];
        b.methods.get_mut("case_a").unwrap().insert(
            "portfolio".into(),
            MethodBaseline {
                top_k_recall_mean: Some(0.0),
                score_regret_mean: Some(0.0),
            },
        );
        // Legacy `tiered` matches its own baseline (0.002) even though `random_stratified` is 0.0;
        // `portfolio` satisfies both its own ceiling and control ordering.
        let ok = observed_for(
            "case_a",
            BTreeMap::from([
                ("tiered".to_string(), row("tiered", Some(0.5), Some(0.002))),
                (
                    "portfolio".to_string(),
                    row("portfolio", Some(0.0), Some(0.0)),
                ),
                (
                    CONTROL_METHOD.to_string(),
                    row(CONTROL_METHOD, Some(0.0), Some(0.001)),
                ),
            ]),
        );
        assert!(compare(&b, &ok).is_empty());

        // If `portfolio` falls behind control, control ordering still catches it.
        let bad_portfolio = observed_for(
            "case_a",
            BTreeMap::from([
                ("tiered".to_string(), row("tiered", Some(0.5), Some(0.002))),
                (
                    "portfolio".to_string(),
                    row("portfolio", Some(0.0), Some(0.01)),
                ),
                (
                    CONTROL_METHOD.to_string(),
                    row(CONTROL_METHOD, Some(0.0), Some(0.001)),
                ),
            ]),
        );
        let failures = compare(&b, &bad_portfolio);
        assert!(
            failures
                .iter()
                .any(|f| f.method == "portfolio" && f.rule == "control ordering"),
            "{failures:?}"
        );
    }

    /// `tiered` sits on the cliff in `case_a`, so the config exempts it there.
    fn baseline_with_tiered_ungated() -> Baseline {
        let mut b = baseline();
        b.config.methods.push("portfolio".into());
        b.config
            .ungated_methods
            .insert("case_a".into(), vec!["tiered".into()]);
        b.methods.get_mut("case_a").unwrap().insert(
            "portfolio".into(),
            MethodBaseline {
                top_k_recall_mean: Some(0.0),
                score_regret_mean: Some(0.01),
            },
        );
        b
    }

    #[test]
    fn an_ungated_method_is_never_scored_even_with_a_stale_baseline_entry() {
        // The fixture still carries a `tiered` entry, as a hand-edited baseline might; a cliff-sized
        // regret and a recall collapse must not fire for it, and it must not fail control ordering.
        let b = baseline_with_tiered_ungated();
        let observed = observed_for(
            "case_a",
            BTreeMap::from([
                ("tiered".to_string(), row("tiered", Some(0.0), Some(0.9))),
                (
                    "portfolio".to_string(),
                    row("portfolio", Some(0.0), Some(0.01)),
                ),
                (
                    CONTROL_METHOD.to_string(),
                    row(CONTROL_METHOD, Some(0.0), Some(0.5)),
                ),
            ]),
        );
        assert!(compare(&b, &observed).is_empty());
        let report = markdown_report(&b, &observed, &[]);
        assert!(report.contains("| `tiered` | 2 | 0.000 | 0.500 | 0.90000 | 0.00200 | not gated |"));

        // The gated lane in the same case is still held to its ceiling (0.01 + 0.01).
        let worse = observed_for(
            "case_a",
            BTreeMap::from([
                ("tiered".to_string(), row("tiered", Some(0.0), Some(0.9))),
                (
                    "portfolio".to_string(),
                    row("portfolio", Some(0.0), Some(0.03)),
                ),
                (
                    CONTROL_METHOD.to_string(),
                    row(CONTROL_METHOD, Some(0.0), Some(0.5)),
                ),
            ]),
        );
        let failures = compare(&b, &worse);
        assert_eq!(failures.len(), 1, "{failures:?}");
        assert_eq!(failures[0].method, "portfolio");
        assert_eq!(failures[0].rule, "regret ceiling");
    }

    #[test]
    fn write_baseline_records_no_expectations_for_ungated_methods() {
        let b = baseline_with_tiered_ungated();
        let observed = observed_for(
            "case_a",
            BTreeMap::from([
                ("tiered".to_string(), row("tiered", Some(0.1), Some(0.7))),
                (
                    "portfolio".to_string(),
                    row("portfolio", Some(0.0), Some(0.03)),
                ),
                (
                    CONTROL_METHOD.to_string(),
                    row(CONTROL_METHOD, Some(0.0), Some(0.4)),
                ),
            ]),
        );
        let written = expectations_from(&b.config, &observed);
        let case_a = &written["case_a"];
        assert!(!case_a.contains_key("tiered"));
        assert_eq!(case_a["portfolio"].score_regret_mean, Some(0.03));
        assert_eq!(case_a[CONTROL_METHOD].score_regret_mean, Some(0.4));
    }

    #[test]
    fn ungated_methods_must_name_a_configured_case_and_method_and_leave_one_gated() {
        assert!(baseline_with_tiered_ungated().config.validate().is_ok());

        let mut typo_case = baseline().config;
        typo_case
            .ungated_methods
            .insert("case_b".into(), vec!["tiered".into()]);
        assert!(typo_case.validate().is_err());

        let mut typo_method = baseline().config;
        typo_method
            .ungated_methods
            .insert("case_a".into(), vec!["teired".into()]);
        assert!(typo_method.validate().is_err());

        let mut everything = baseline().config;
        everything.ungated_methods.insert(
            "case_a".into(),
            vec!["tiered".into(), CONTROL_METHOD.into()],
        );
        assert!(everything.validate().is_err());
    }
}
