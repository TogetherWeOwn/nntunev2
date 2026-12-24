#[path = "../workspace_lints_check.rs"]
mod workspace_lints_check;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

const ROOT_TOML: &str = r#"[workspace]
members = ["crates/good"]
exclude = ["workers/standalone"]
resolver = "2"

[workspace.lints.rust]
unsafe_code = "warn"

[workspace.lints.clippy]
all = { level = "warn", priority = -1 }
unwrap_used = "warn"
"#;

const STANDALONE_LINTS: &str = r#"[lints.rust]
unsafe_code = "warn"

[lints.clippy]
all = { level = "warn", priority = -1 }
unwrap_used = "warn"
"#;

struct TempRepo(PathBuf);

impl TempRepo {
    fn new(label: &str) -> Self {
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nntune-workspace-lints-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp repo");
        Self(dir)
    }

    fn write(&self, rel: &str, body: &str) {
        let path = self.0.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(path, body).expect("write fixture file");
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempRepo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn rejects_workspace_member_and_standalone_without_table_while_skipping_fixtures() {
    let repo = TempRepo::new("lint-gate");
    repo.write("Cargo.toml", ROOT_TOML);
    repo.write(
        "crates/good/Cargo.toml",
        "[package]\nname = \"good\"\nversion = \"0.1.0\"\n\n[lints]\nworkspace = true\n",
    );
    repo.write(
        "workers/standalone/Cargo.toml",
        &format!("[package]\nname = \"standalone\"\nversion = \"0.1.0\"\n\n{STANDALONE_LINTS}"),
    );
    repo.write(
        ".github/fixtures/broken/Cargo.toml",
        "[package]\nname = \"broken\"\nversion = \"0.1.0\"\n",
    );
    assert!(
        workspace_lints_check::check_repo(repo.path(), &[])
            .errors
            .is_empty(),
        "valid repo with fixture package should pass"
    );

    repo.write(
        "crates/scratch/Cargo.toml",
        "[package]\nname = \"scratch\"\nversion = \"0.1.0\"\n",
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[]).errors;
    assert_eq!(
        errors.len(),
        1,
        "expected scratch standalone failure: {errors:?}"
    );
    assert!(errors[0].contains("crates/scratch/Cargo.toml"));

    repo.write(
        "Cargo.toml",
        &ROOT_TOML.replace(
            "members = [\"crates/good\"]",
            "members = [\"crates/good\", \"crates/scratch\"]",
        ),
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[]).errors;
    assert_eq!(
        errors.len(),
        1,
        "expected scratch member failure: {errors:?}"
    );
    assert!(errors[0].contains("crates/scratch/Cargo.toml is a workspace member without"));

    repo.write(
        "workers/standalone/Cargo.toml",
        "[package]\nname = \"standalone\"\nversion = \"0.1.0\"\n\n[lints.rust]\nunsafe_code = \"warn\"\n\n[lints.clippy]\nall = { level = \"warn\", priority = -1 }\nunwrap_used = \"allow\"\n",
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[]).errors;
    assert!(
        errors
            .iter()
            .any(|e| e.contains("workers/standalone/Cargo.toml") && e.contains("unwrap_used")),
        "weakened standalone lint must fail: {errors:?}"
    );

    repo.write(
        "workers/standalone/Cargo.toml",
        &format!(
            "[package]\nname = \"standalone\"\nversion = \"0.1.0\"\n\n{STANDALONE_LINTS}needless_return = \"allow\"\n"
        ),
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[]).errors;
    assert!(
        errors
            .iter()
            .any(|e| e.contains("workers/standalone/Cargo.toml") && e.contains("needless_return")),
        "extra standalone lint override must fail: {errors:?}"
    );

    repo.write(
        "workers/standalone/Cargo.toml",
        &format!(
            "[package]\nname = \"standalone\"\nversion = \"0.1.0\"\n\n{STANDALONE_LINTS}\n[lints.rustdoc]\nall = \"allow\"\n"
        ),
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[]).errors;
    assert!(
        errors
            .iter()
            .any(|e| e.contains("workers/standalone/Cargo.toml") && e.contains("[lints.rustdoc]")),
        "unexpected standalone lint table must fail: {errors:?}"
    );

    repo.write(
        "workers/standalone/Cargo.toml",
        &format!("[package]\nname = \"standalone\"\nversion = \"0.1.0\"\n\n{STANDALONE_LINTS}"),
    );
    repo.write(
        "build/dotted/Cargo.toml",
        "package.name = \"dotted\"\npackage.version = \"0.1.0\"\n",
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[]).errors;
    assert!(
        errors.iter().any(|e| e.contains("build/dotted/Cargo.toml")),
        "dotted-key package under build/ without lints must fail: {errors:?}"
    );
}

#[test]
fn real_repository_passes_lint_table_check() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root");
    let result =
        workspace_lints_check::check_repo(repo_root, workspace_lints_check::DEFERRED_FOR_OPEN_PRS);
    assert!(
        result.errors.is_empty(),
        "real repo failed lint table check: {:?}",
        result.errors
    );
}
