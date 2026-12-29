//! Run the calibration drift scoreboard and optionally write `docs/CALIBRATION_SCOREBOARD.md`.
//!
//! Invoked directly or via `cargo xtask calibration-scoreboard`.

use std::path::{Path, PathBuf};

use clap::Parser;

#[derive(Parser)]
#[command(name = "calibration_scoreboard")]
struct Cli {
    /// Write Markdown scoreboard (default path: docs/CALIBRATION_SCOREBOARD.md when flag is present without value)
    #[arg(
        long,
        num_args = 0..=1,
        default_missing_value = "docs/CALIBRATION_SCOREBOARD.md"
    )]
    write: Option<PathBuf>,

    /// Suppress stdout text report
    #[arg(long)]
    quiet: bool,
}

fn repo_root() -> Result<PathBuf, String> {
    let start = std::env::current_dir().map_err(|e| format!("read current_dir: {e}"))?;
    for dir in start.ancestors() {
        let cargo = dir.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&cargo) {
            if text.lines().any(|l| l.trim() == "name = \"kobayashi\"") {
                return Ok(dir.to_path_buf());
            }
        }
    }
    Err(format!(
        "not inside the Kobayashi repository (no ancestor Cargo.toml with name = \"kobayashi\").\ncwd: {}",
        start.display()
    ))
}

fn run(cli: Cli, repo: &Path) -> Result<(), String> {
    let output = kobayashi::calibration::run_calibration_scoreboard(repo)?;
    if !cli.quiet {
        print!("{}", output.text_report());
    }
    if let Some(path) = cli.write {
        let md_path = if path.as_os_str().is_empty() {
            repo.join("docs/CALIBRATION_SCOREBOARD.md")
        } else if path.is_absolute() {
            path
        } else {
            repo.join(path)
        };
        if let Some(parent) = md_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create scoreboard parent {}: {e}", parent.display()))?;
        }
        std::fs::write(&md_path, output.markdown_report())
            .map_err(|e| format!("write scoreboard {}: {e}", md_path.display()))?;
        eprintln!("Wrote {}", md_path.display());
    }
    if !output.composite.drift_all_ok() {
        return Err(format!(
            "drift calibration failed: {} fixture(s) out of band",
            output.composite.drift_fixtures_failed
        ));
    }
    Ok(())
}

fn main() {
    let cli = Cli::parse();
    let repo = match repo_root() {
        Ok(r) => r,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    if let Err(e) = run(cli, &repo) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
