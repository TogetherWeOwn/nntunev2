#[path = "workspace_lints_check.rs"]
mod workspace_lints_check;

use std::io::Write;
use std::path::PathBuf;

fn main() {
    let manifest_dir = match std::env::var_os("CARGO_MANIFEST_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => std::process::exit(1),
    };
    let Some(repo_root) = manifest_dir.parent().and_then(|p| p.parent()) else {
        std::process::exit(1);
    };

    let result =
        workspace_lints_check::check_repo(repo_root, workspace_lints_check::DEFERRED_FOR_OPEN_PRS);
    let mut stdout = std::io::stdout().lock();
    let _ = writeln!(stdout, "cargo:rerun-if-env-changed=CI");
    let _ = writeln!(stdout, "cargo:rerun-if-changed=build.rs");
    let _ = writeln!(stdout, "cargo:rerun-if-changed=workspace_lints_check.rs");
    let _ = writeln!(stdout, "cargo:rerun-if-changed=toml_parser.rs");
    let in_ci = std::env::var("CI").is_ok_and(|v| {
        let trimmed = v.trim();
        !trimmed.is_empty() && trimmed != "0" && !trimmed.eq_ignore_ascii_case("false")
    });
    if in_ci {
        // Force a full repo scan in CI even on runners that reuse a warm target directory.
        let sentinel = repo_root.join(".ci-workspace-lints-always-rescan");
        let _ = writeln!(stdout, "cargo:rerun-if-changed={}", sentinel.display());
    } else {
        for top in ["crates", "containers", "workers", "tests"] {
            let dir = repo_root.join(top);
            if dir.is_dir() {
                let _ = writeln!(stdout, "cargo:rerun-if-changed={}", dir.display());
            }
        }
    }
    for path in &result.watched_paths {
        let _ = writeln!(stdout, "cargo:rerun-if-changed={}", path.display());
    }
    if !result.errors.is_empty() {
        let mut stderr = std::io::stderr().lock();
        let _ = writeln!(
            stderr,
            "workspace lint table enforcement failed ({} package(s)):",
            result.errors.len()
        );
        for err in &result.errors {
            let _ = writeln!(stderr, "  - {err}");
        }
        std::process::exit(1);
    }
}
