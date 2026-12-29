//! Embeds optional git revision into the binary for `/api/health` (see `health_payload`).

use std::path::{Path, PathBuf};

fn emit_git_rerun_hints() {
    let dot_git = Path::new(".git");
    if dot_git.is_dir() {
        let head = dot_git.join("HEAD");
        if head.exists() {
            println!("cargo:rerun-if-changed={}", head.display());
        }
        let refs_heads = dot_git.join("refs/heads");
        if refs_heads.exists() {
            println!("cargo:rerun-if-changed={}", refs_heads.display());
        }
        return;
    }

    // Linked git worktrees store a `.git` file (`gitdir: <path>`) instead of a directory.
    // Emitting non-existent `.git/HEAD` would force Cargo to re-run build.rs on every build.
    if dot_git.is_file() {
        if let Ok(content) = std::fs::read_to_string(dot_git) {
            if let Some(raw_dir) = content
                .lines()
                .find_map(|l| l.trim().strip_prefix("gitdir:"))
            {
                let raw_path = PathBuf::from(raw_dir.trim());
                let gitdir = if raw_path.is_absolute() {
                    raw_path
                } else {
                    Path::new(".").join(raw_path)
                };
                let head = gitdir.join("HEAD");
                if head.exists() {
                    println!("cargo:rerun-if-changed={}", head.display());
                }
                let commondir_file = gitdir.join("commondir");
                let refs_heads = if let Ok(common) = std::fs::read_to_string(&commondir_file) {
                    gitdir.join(common.trim()).join("refs/heads")
                } else {
                    gitdir.join("refs/heads")
                };
                if refs_heads.exists() {
                    println!("cargo:rerun-if-changed={}", refs_heads.display());
                }
            }
        }
    }
}

fn main() {
    let sha = std::process::Command::new("git")
        .args(["rev-parse", "--short=12", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_default();

    println!("cargo:rustc-env=KOBAYASHI_GIT_SHA_SHORT={sha}");
    emit_git_rerun_hints();
}
