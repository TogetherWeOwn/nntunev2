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
    let _ = writeln!(stdout, "cargo:rerun-if-changed=build.rs");
    let _ = writeln!(stdout, "cargo:rerun-if-changed=workspace_lints_check.rs");
    for top in ["crates", "containers", "workers", "tests"] {
        let dir = repo_root.join(top);
        if dir.is_dir() {
            let _ = writeln!(stdout, "cargo:rerun-if-changed={}", dir.display());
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
