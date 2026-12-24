#[path = "../workspace_lints_check.rs"]
mod workspace_lints_check;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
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

    fn remove(&self, rel: &str) {
        let path = self.0.join(rel);
        if path.is_dir() {
            let _ = fs::remove_dir_all(path);
        } else {
            let _ = fs::remove_file(path);
        }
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

fn cargo_metadata_packages(manifest: &Path) -> Vec<String> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--offline",
            "--format-version",
            "1",
            "--no-deps",
            "--manifest-path",
        ])
        .arg(manifest)
        .output()
        .expect("run cargo metadata");
    assert!(
        output.status.success(),
        "cargo metadata rejected {}: {}",
        manifest.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("parse cargo metadata JSON");
    parsed["packages"]
        .as_array()
        .expect("packages array")
        .iter()
        .map(|p| p["name"].as_str().expect("package name").to_string())
        .collect()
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
        workspace_lints_check::check_repo(repo.path(), &[], true)
            .errors
            .is_empty(),
        "valid repo with fixture package should pass"
    );

    repo.write(
        "crates/scratch/Cargo.toml",
        "[package]\nname = \"scratch\"\nversion = \"0.1.0\"\n",
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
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
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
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
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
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
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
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
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
    assert!(
        errors
            .iter()
            .any(|e| e.contains("workers/standalone/Cargo.toml") && e.contains("[lints.rustdoc]")),
        "unexpected standalone lint table must fail: {errors:?}"
    );

    repo.write(
        "workers/standalone/Cargo.toml",
        &format!(
            "lints.rustdoc.all = \"allow\"\n\n[package]\nname = \"standalone\"\nversion = \"0.1.0\"\n\n{STANDALONE_LINTS}"
        ),
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
    assert!(
        errors
            .iter()
            .any(|e| e.contains("workers/standalone/Cargo.toml") && e.contains("[lints.rustdoc]")),
        "top-level dotted extra lint table must fail: {errors:?}"
    );

    repo.write(
        "workers/standalone/Cargo.toml",
        &format!("[package]\nname = \"standalone\"\nversion = \"0.1.0\"\n\n{STANDALONE_LINTS}"),
    );
    repo.write(
        "build/dotted/Cargo.toml",
        "package.name = \"dotted\"\npackage.version = \"0.1.0\"\n",
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
    assert!(
        errors.iter().any(|e| e.contains("build/dotted/Cargo.toml")),
        "dotted-key package under build/ without lints must fail: {errors:?}"
    );
}

#[test]
fn catches_quoted_inline_dotted_and_legacy_package_forms_matching_cargo_metadata() {
    let repo = TempRepo::new("toml-forms");
    repo.write("Cargo.toml", ROOT_TOML);
    repo.write(
        "crates/good/Cargo.toml",
        "[package]\nname = \"good\"\nversion = \"0.1.0\"\n\n[lints]\nworkspace = true\n",
    );

    let package_forms = [
        (
            "quoted-double",
            "[\"package\"]\nname = \"lint-check-sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        ),
        (
            "quoted-single",
            "['package']\nname = 'lint-check-single'\nversion = '0.1.0'\nedition = '2021'\n[workspace]\n",
        ),
        (
            "inline-table",
            "package = { name = \"lint-check-inline\", version = \"0.1.0\", edition = \"2021\" }\n[workspace]\n",
        ),
        (
            "dotted-keys",
            "package.name = \"lint-check-dotted\"\npackage.version = \"0.1.0\"\npackage.edition = \"2021\"\n[workspace]\n",
        ),
        (
            "legacy-project",
            "[project]\nname = \"lint-check-project\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        ),
        (
            "quoted-project",
            "[\"project\"]\nname = \"lint-check-qproject\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        ),
    ];

    for (dir, manifest) in package_forms {
        let pkg_rel = format!("extra/{dir}");
        repo.write(&format!("{pkg_rel}/Cargo.toml"), manifest);
        repo.write(&format!("{pkg_rel}/src/lib.rs"), "");

        let cargo_pkgs =
            cargo_metadata_packages(&repo.path().join(format!("{pkg_rel}/Cargo.toml")));
        assert_eq!(cargo_pkgs.len(), 1, "cargo must accept {dir} as a package");

        let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
        assert!(
            errors
                .iter()
                .any(|e| e.contains(&format!("{pkg_rel}/Cargo.toml"))),
            "lint check must reject {dir} without lints: {errors:?}"
        );

        // Equivalent TOML lint spellings (inline table, quoted table, sub-table) must pass.
        let with_lints = format!(
            "{manifest}\n[\"lints\" . rust]\nunsafe_code = {{ level = \"warn\" }}\n\n[lints.clippy.all]\nlevel = \"warn\"\npriority = -1\n\n[lints . \"clippy\"]\n\"unwrap_used\" = {{ priority = 0, level = \"warn\" }}\n"
        );
        repo.write(&format!("{pkg_rel}/Cargo.toml"), &with_lints);
        let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
        assert!(
            errors.is_empty(),
            "lint check must accept equivalent TOML lint forms for {dir}: {errors:?}"
        );

        repo.remove(&pkg_rel);
    }
}

#[test]
fn handles_virtual_workspaces_and_subworkspace_inheritance() {
    let repo = TempRepo::new("virtual-ws");
    repo.write("Cargo.toml", ROOT_TOML);
    repo.write(
        "crates/good/Cargo.toml",
        "lints = { workspace = true }\n\n[package]\nname = \"good\"\nversion = \"0.1.0\"\n",
    );

    // Virtual workspaces (standard and quoted) carry no package and must pass.
    repo.write("subws/Cargo.toml", "[workspace]\nmembers = []\n");
    repo.write("quotedws/Cargo.toml", "[\"workspace\"]\nmembers = []\n");
    assert!(cargo_metadata_packages(&repo.path().join("subws/Cargo.toml")).is_empty());
    assert!(cargo_metadata_packages(&repo.path().join("quotedws/Cargo.toml")).is_empty());
    assert!(
        workspace_lints_check::check_repo(repo.path(), &[], true)
            .errors
            .is_empty(),
        "empty virtual workspaces should pass"
    );

    // Member inside a sub-workspace inheriting missing [workspace.lints] must fail.
    repo.write("subws/Cargo.toml", "[workspace]\nmembers = [\"child\"]\n");
    repo.write(
        "subws/child/Cargo.toml",
        "[package]\nname = \"child\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lints]\nworkspace = true\n",
    );
    repo.write("subws/child/src/lib.rs", "");
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
    assert!(
        errors
            .iter()
            .any(|e| e.contains("subws/child/Cargo.toml") && e.contains("subws/Cargo.toml")),
        "inheriting from sub-workspace without [workspace.lints] must fail: {errors:?}"
    );

    // Adding matching [workspace.lints] to the sub-workspace makes inheritance pass.
    repo.write(
        "subws/Cargo.toml",
        "[workspace]\nmembers = [\"child\"]\n\n[workspace.lints.rust]\nunsafe_code = \"warn\"\n\n[workspace.lints.clippy]\nall = { level = \"warn\", priority = -1 }\nunwrap_used = \"warn\"\n",
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
    assert!(
        errors.is_empty(),
        "matching sub-workspace [workspace.lints] should pass: {errors:?}"
    );

    // Malformed TOML fails closed instead of silently skipping.
    repo.write("broken/Cargo.toml", "[package\nname = \"oops\"\n");
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
    assert!(
        errors.iter().any(|e| e.contains("broken/Cargo.toml")),
        "malformed TOML must fail closed: {errors:?}"
    );
    repo.remove("broken");

    // Decoy compliant parent workspace cannot mask package.workspace / project.workspace pointing at a weak sibling workspace.
    for header in ["[package]", "[project]"] {
        repo.write(
            "crates/adv-decoy/Cargo.toml",
            "[workspace]\nmembers = []\nexclude = [\"sneaky\"]\n\n[workspace.lints.rust]\nunsafe_code = \"warn\"\n\n[workspace.lints.clippy]\nall = { level = \"warn\", priority = -1 }\nunwrap_used = \"warn\"\n",
        );
        repo.write(
            "crates/adv-weak/Cargo.toml",
            "[workspace]\nresolver = \"2\"\nmembers = [\"../adv-decoy/sneaky\"]\n\n[workspace.lints.clippy]\nunwrap_used = \"allow\"\n",
        );
        repo.write(
            "crates/adv-decoy/sneaky/Cargo.toml",
            &format!(
                "{header}\nname = \"sneaky\"\nversion = \"0.1.0\"\nedition = \"2021\"\nworkspace = \"../../adv-weak\"\n\n[lints]\nworkspace = true\n"
            ),
        );
        repo.write("crates/adv-decoy/sneaky/src/lib.rs", "");
        assert_eq!(
            cargo_metadata_packages(&repo.path().join("crates/adv-decoy/sneaky/Cargo.toml")),
            vec!["sneaky"]
        );
        let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
        assert!(
            errors
                .iter()
                .any(|e| e.contains("crates/adv-weak/Cargo.toml") && e.contains("sneaky")),
            "decoy parent must not mask {header}.workspace -> weak sibling: {errors:?}"
        );
        repo.remove("crates/adv-decoy");
        repo.remove("crates/adv-weak");
    }

    // Legitimate compliant sibling workspace via package.workspace must pass.
    repo.write(
        "crates/adv-sibws/Cargo.toml",
        "[workspace]\nresolver = \"2\"\nmembers = [\"../adv-sibpkg\"]\n\n[workspace.lints.rust]\nunsafe_code = \"warn\"\n\n[workspace.lints.clippy]\nall = { level = \"warn\", priority = -1 }\nunwrap_used = \"warn\"\n",
    );
    repo.write(
        "crates/adv-sibpkg/Cargo.toml",
        "[package]\nname = \"sibpkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\nworkspace = \"../adv-sibws\"\n\n[lints]\nworkspace = true\n",
    );
    repo.write("crates/adv-sibpkg/src/lib.rs", "");
    assert_eq!(
        cargo_metadata_packages(&repo.path().join("crates/adv-sibpkg/Cargo.toml")),
        vec!["sibpkg"]
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
    assert!(
        errors.is_empty(),
        "compliant sibling workspace must pass: {errors:?}"
    );
    repo.remove("crates/adv-sibws");
    repo.remove("crates/adv-sibpkg");

    // TOML 1.1 constructs accepted by Cargo 1.98 (\xHH escapes, newlines around `=` in inline tables, HH:MM local time).
    let toml11 = "[\"\\x70ackage\"]\nname = \"toml11-pkg\"\nversion = \"0.1.0\"\nedition = \"2021\"\ndescription = \"hello\\x20world\"\n\n[package.metadata]\nt = 12:34\n\n[workspace]\n";
    repo.write("crates/toml11/Cargo.toml", toml11);
    repo.write("crates/toml11/src/lib.rs", "");
    assert_eq!(
        cargo_metadata_packages(&repo.path().join("crates/toml11/Cargo.toml")),
        vec!["toml11-pkg"]
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
    assert!(
        errors
            .iter()
            .any(|e| e.contains("crates/toml11/Cargo.toml") && e.contains("missing [lints]")),
        "\\xHH quoted package without lints must fail on missing lints, not parse error: {errors:?}"
    );

    let toml11_ok = format!(
        "package = {{\n  name\n  =\n    \"toml11-ok\",\n  version = \"0.1.0\",\n  edition = \"2021\",\n  description = \"hello\\x20world\",\n  metadata = {{ t = 12:34 }},\n}}\n\n[workspace]\n\n{STANDALONE_LINTS}"
    );
    repo.write("crates/toml11/Cargo.toml", &toml11_ok);
    assert_eq!(
        cargo_metadata_packages(&repo.path().join("crates/toml11/Cargo.toml")),
        vec!["toml11-ok"]
    );
    let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
    assert!(
        errors.is_empty(),
        "compliant TOML 1.1 manifest must pass: {errors:?}"
    );
}

#[test]
fn validates_root_package_as_workspace_member_while_keeping_virtual_root_valid() {
    let repo = TempRepo::new("root-package");
    repo.write(
        "crates/good/Cargo.toml",
        "[package]\nname = \"good\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lints]\nworkspace = true\n",
    );
    repo.write("crates/good/src/lib.rs", "");

    // Virtual root workspace (no root [package]) stays valid.
    repo.write("Cargo.toml", ROOT_TOML);
    assert_eq!(
        cargo_metadata_packages(&repo.path().join("Cargo.toml")),
        vec!["good"]
    );
    assert!(
        workspace_lints_check::check_repo(repo.path(), &[], true)
            .errors
            .is_empty(),
        "virtual root workspace must pass"
    );

    // Root package with missing [lints] must fail across standard, quoted, and legacy forms.
    repo.write("src/lib.rs", "pub fn value() -> i32 { 42 }\n");
    for header in ["[package]", "[\"package\"]", "[project]"] {
        let root_missing = format!(
            "{ROOT_TOML}\n{header}\nname = \"root-sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"
        );
        repo.write("Cargo.toml", &root_missing);
        let pkgs = cargo_metadata_packages(&repo.path().join("Cargo.toml"));
        assert_eq!(pkgs.len(), 2, "cargo must see both root and child packages");

        let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
        assert_eq!(
            errors.len(),
            1,
            "missing root [lints] under {header} must fail: {errors:?}"
        );
        assert!(
            errors[0].starts_with("Cargo.toml is a workspace member without"),
            "unexpected error format for root package: {errors:?}"
        );
    }

    // Weakened or non-inherited root [lints] must fail.
    let weakened_variants = [
        "[lints.clippy]\ndbg_macro = \"allow\"\nunwrap_used = \"allow\"\n",
        "[lints]\nworkspace = false\n",
        STANDALONE_LINTS,
    ];
    for lint_block in weakened_variants {
        let root_weak = format!(
            "{ROOT_TOML}\n[package]\nname = \"root-sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n{lint_block}"
        );
        repo.write("Cargo.toml", &root_weak);
        let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
        assert_eq!(
            errors.len(),
            1,
            "weakened/non-inherited root lints must fail: {errors:?}"
        );
        assert!(
            errors[0].starts_with("Cargo.toml is a workspace member without"),
            "unexpected error for weakened root lints: {errors:?}"
        );
    }

    // Inherited root lints (`[lints] workspace = true` and inline `lints = { workspace = true }`),
    // both with and without `.` in `[workspace].members`, must pass.
    let inherited_variants = [
        format!(
            "{ROOT_TOML}\n[package]\nname = \"root-sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lints]\nworkspace = true\n"
        ),
        format!(
            "lints = {{ workspace = true }}\n\n{ROOT_TOML}\n[package]\nname = \"root-sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"
        ),
        format!(
            "{}\n[package]\nname = \"root-sample\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lints]\nworkspace = true\n",
            ROOT_TOML.replace(
                "members = [\"crates/good\"]",
                "members = [\".\", \"crates/good\"]"
            )
        ),
    ];
    for root_ok in inherited_variants {
        repo.write("Cargo.toml", &root_ok);
        let pkgs = cargo_metadata_packages(&repo.path().join("Cargo.toml"));
        assert_eq!(pkgs.len(), 2, "cargo must see both packages");
        let errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
        assert!(
            errors.is_empty(),
            "inherited root lints must pass: {errors:?}"
        );
    }
}

#[test]
fn skips_nested_claude_worktrees_locally_but_enforces_in_ci() {
    let repo = TempRepo::new("claude-worktrees");
    repo.write("Cargo.toml", ROOT_TOML);
    repo.write(
        "crates/good/Cargo.toml",
        "[package]\nname = \"good\"\nversion = \"0.1.0\"\n\n[lints]\nworkspace = true\n",
    );
    repo.write(".claude/worktrees/head/Cargo.toml", ROOT_TOML);
    repo.write(
        ".claude/worktrees/head/crates/nntune-core/Cargo.toml",
        "[package]\nname = \"nntune-core\"\nversion = \"0.1.0\"\n",
    );

    assert!(
        workspace_lints_check::check_repo(repo.path(), &[], false)
            .errors
            .is_empty(),
        "nested local .claude/worktrees checkout must not break local builds"
    );

    let ci_errors = workspace_lints_check::check_repo(repo.path(), &[], true).errors;
    assert!(
        ci_errors
            .iter()
            .any(|e| e.contains(".claude/worktrees/head/crates/nntune-core/Cargo.toml")),
        "CI must still reject packages committed under .claude/worktrees: {ci_errors:?}"
    );

    repo.write(
        ".claude/real-pkg/Cargo.toml",
        "[package]\nname = \"real-pkg\"\nversion = \"0.1.0\"\n",
    );
    for in_ci in [false, true] {
        let errors = workspace_lints_check::check_repo(repo.path(), &[], in_ci).errors;
        assert!(
            errors
                .iter()
                .any(|e| e.contains(".claude/real-pkg/Cargo.toml")),
            "packages outside .claude/worktrees must always fail (in_ci={in_ci}): {errors:?}"
        );
    }
}

#[test]
fn real_repository_passes_lint_table_check() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root");
    let result = workspace_lints_check::check_repo(
        repo_root,
        workspace_lints_check::DEFERRED_FOR_OPEN_PRS,
        workspace_lints_check::is_ci_env(),
    );
    assert!(
        result.errors.is_empty(),
        "real repo failed lint table check: {:?}",
        result.errors
    );
}
