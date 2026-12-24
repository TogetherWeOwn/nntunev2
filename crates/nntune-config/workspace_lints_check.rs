#[path = "toml_parser.rs"]
pub mod toml_parser;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use toml_parser::{parse_toml, TomlValue};

/// Existing packages whose lint-table enablement is blocked on open PRs.
/// Any newly added package fails the build unless it obeys the table.
pub const DEFERRED_FOR_OPEN_PRS: &[&str] = &[
    "crates/nntune-core",
    "crates/nntune-music-source",
    "crates/nntune-piece",
    "crates/nntune-player-engine",
    "workers/api",
    "workers/mb",
];

const SKIP_DIRS: &[&str] = &[".git", "target", "node_modules", ".svelte-kit"];

#[derive(Debug, Default)]
pub struct ScanResult {
    pub watched_paths: Vec<PathBuf>,
    pub errors: Vec<String>,
}

pub fn is_ci_env() -> bool {
    std::env::var("CI").is_ok_and(|v| {
        let trimmed = v.trim();
        !trimmed.is_empty() && trimmed != "0" && !trimmed.eq_ignore_ascii_case("false")
    })
}

fn is_skipped(rel: &str, name: &str, in_ci: bool) -> bool {
    SKIP_DIRS.contains(&name)
        || rel == ".github/fixtures"
        || rel.starts_with(".github/fixtures/")
        || rel == "apps/web/build"
        || rel.starts_with("apps/web/build/")
        || (!in_ci && (rel == ".claude/worktrees" || rel.starts_with(".claude/worktrees/")))
}

fn walk_manifests(
    repo_root: &Path,
    dir: &Path,
    in_ci: bool,
    watched: &mut Vec<PathBuf>,
    manifests: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("read {}: {e}", dir.display()))?;
    let mut children = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("read entry in {}: {e}", dir.display()))?;
        children.push(entry.path());
    }
    children.sort();
    for path in children {
        let rel_path = path
            .strip_prefix(repo_root)
            .map_err(|e| format!("strip prefix {}: {e}", path.display()))?;
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy())
            .unwrap_or_default();
        if path.is_dir() {
            if !is_skipped(&rel, &name, in_ci) {
                walk_manifests(repo_root, &path, in_ci, watched, manifests)?;
            }
        } else if name == "Cargo.toml" && rel != "Cargo.toml" {
            let pkg_dir = rel_path
                .parent()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            watched.push(path.clone());
            manifests.push((pkg_dir, path));
        }
    }
    Ok(())
}

type CanonicalLints = BTreeMap<String, BTreeMap<String, BTreeMap<String, TomlValue>>>;

fn canonicalize_lints(
    lints_table: &BTreeMap<String, TomlValue>,
    origin: &str,
) -> Result<CanonicalLints, String> {
    let mut out = BTreeMap::new();
    for (tool, tool_val) in lints_table {
        let Some(tool_map) = tool_val.as_table() else {
            return Err(format!("{origin}: [lints.{tool}] must be a table"));
        };
        let mut lint_entries = BTreeMap::new();
        for (lint_name, spec) in tool_map {
            let normalized = match spec {
                TomlValue::String(level) => {
                    let mut m = BTreeMap::new();
                    m.insert("level".to_string(), TomlValue::String(level.clone()));
                    m.insert("priority".to_string(), TomlValue::Integer(0));
                    m
                }
                TomlValue::Table(table) => {
                    if !table.get("level").is_some_and(|v| v.as_str().is_some()) {
                        return Err(format!(
                            "{origin}: [lints.{tool}].{lint_name} missing string `level`"
                        ));
                    }
                    let mut m = table.clone();
                    m.entry("priority".to_string())
                        .or_insert(TomlValue::Integer(0));
                    m
                }
                _ => {
                    return Err(format!(
                        "{origin}: [lints.{tool}].{lint_name} must be a string or table"
                    ));
                }
            };
            lint_entries.insert(lint_name.clone(), normalized);
        }
        out.insert(tool.clone(), lint_entries);
    }
    Ok(out)
}

fn is_workspace_true_lints(lints_table: &BTreeMap<String, TomlValue>) -> bool {
    lints_table.len() == 1
        && lints_table.get("workspace").and_then(TomlValue::as_bool) == Some(true)
}

fn is_package_manifest(doc: &BTreeMap<String, TomlValue>) -> bool {
    doc.contains_key("package") || doc.contains_key("project")
}

fn manifest_label(pkg_dir: &str) -> String {
    if pkg_dir.is_empty() {
        "Cargo.toml".to_string()
    } else {
        format!("{pkg_dir}/Cargo.toml")
    }
}

fn normalize_member_dir(raw: &str) -> String {
    let trimmed = raw
        .trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string();
    let trimmed = trimmed.strip_prefix("./").unwrap_or(&trimmed);
    if trimmed == "." {
        String::new()
    } else {
        trimmed.to_string()
    }
}

fn package_workspace_override<'a>(
    doc: &'a BTreeMap<String, TomlValue>,
    pkg_dir: &str,
) -> Result<Option<&'a str>, String> {
    let label = manifest_label(pkg_dir);
    for key in ["package", "project"] {
        let Some(pkg) = doc.get(key).and_then(TomlValue::as_table) else {
            continue;
        };
        if let Some(ws_val) = pkg.get("workspace") {
            let Some(raw) = ws_val.as_str() else {
                return Err(format!("{label} [{key}].workspace must be a string path"));
            };
            return Ok(Some(raw));
        }
    }
    Ok(None)
}

fn resolve_relative_dir(pkg_dir: &str, rel: &str) -> Result<String, String> {
    let label = manifest_label(pkg_dir);
    if rel.is_empty() || rel.starts_with('/') || rel.starts_with('\\') {
        return Err(format!(
            "{label} workspace path `{rel}` must be a non-empty relative path"
        ));
    }
    let mut parts: Vec<&str> = pkg_dir.split('/').filter(|s| !s.is_empty()).collect();
    for seg in rel.split(['/', '\\']) {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(format!(
                        "{label} workspace path `{rel}` escapes repository root"
                    ));
                }
            }
            other => parts.push(other),
        }
    }
    Ok(parts.join("/"))
}

fn find_enclosing_subworkspace_lints<'a>(
    pkg_dir: &str,
    parsed_docs: &'a BTreeMap<String, BTreeMap<String, TomlValue>>,
) -> Option<(String, Option<&'a BTreeMap<String, TomlValue>>)> {
    // Cargo resolves `[lints] workspace = true` against the manifest's own
    // `[workspace]` first, then the nearest ancestor `Cargo.toml` with `[workspace]`.
    let mut cur = pkg_dir;
    loop {
        if let Some(doc) = parsed_docs.get(cur) {
            if let Some(ws) = doc.get("workspace").and_then(TomlValue::as_table) {
                let lints = ws.get("lints").and_then(TomlValue::as_table);
                return Some((cur.to_string(), lints));
            }
        }
        let Some((parent, _)) = cur.rsplit_once('/') else {
            break;
        };
        cur = parent;
    }
    None
}

fn compare_lint_tables(
    pkg_dir: &str,
    actual: &CanonicalLints,
    expected: &CanonicalLints,
    source_label: &str,
) -> Result<(), String> {
    for tool in actual.keys() {
        if !expected.contains_key(tool) {
            return Err(format!(
                "{source_label} defines unexpected lint table [lints.{tool}] not in root [workspace.lints.*]"
            ));
        }
    }
    for (tool, expected_table) in expected {
        let Some(actual_table) = actual.get(tool) else {
            return Err(format!(
                "{pkg_dir}/Cargo.toml is a standalone package missing [lints.{tool}] matching root [workspace.lints.{tool}]"
            ));
        };
        for (lint, expected_val) in expected_table {
            let actual_val = actual_table.get(lint);
            if actual_val != Some(expected_val) {
                return Err(format!(
                    "{source_label} [lints.{tool}] lint `{lint}` is {actual_val:?}, expected `{expected_val:?}` from root [workspace.lints.{tool}]"
                ));
            }
        }
        for lint in actual_table.keys() {
            if !expected_table.contains_key(lint) {
                return Err(format!(
                    "{source_label} [lints.{tool}] defines extra lint `{lint}` not in root [workspace.lints.{tool}]"
                ));
            }
        }
    }
    Ok(())
}

fn check_manifest(
    pkg_dir: &str,
    doc: &BTreeMap<String, TomlValue>,
    parsed_docs: &BTreeMap<String, BTreeMap<String, TomlValue>>,
    members: &BTreeSet<String>,
    expected_lints: &CanonicalLints,
    deferred: &BTreeSet<&str>,
) -> Result<(), String> {
    let label = manifest_label(pkg_dir);
    if !is_package_manifest(doc) {
        if doc.contains_key("workspace") {
            return Ok(());
        }
        return Err(format!("{label} has neither [package] nor [workspace]"));
    }

    let lints_val = doc.get("lints");
    if deferred.contains(pkg_dir) && lints_val.is_none() {
        return Ok(());
    }

    let explicit_ws = match package_workspace_override(doc, pkg_dir)? {
        Some(rel) => Some(resolve_relative_dir(pkg_dir, rel)?),
        None => None,
    };

    if pkg_dir.is_empty() {
        if let Some(ref target_ws) = explicit_ws {
            if !target_ws.is_empty() {
                return Err(format!(
                    "{label} is a root package and cannot redirect package.workspace to `{target_ws}`"
                ));
            }
        }
    }

    if members.contains(pkg_dir) && explicit_ws.as_deref().is_none_or(str::is_empty) {
        let ok = lints_val
            .and_then(TomlValue::as_table)
            .is_some_and(is_workspace_true_lints);
        if !ok {
            return Err(format!(
                "{label} is a workspace member without `[lints] workspace = true`"
            ));
        }
        return Ok(());
    }

    let Some(lints_table) = lints_val.and_then(TomlValue::as_table) else {
        return Err(format!(
            "{pkg_dir}/Cargo.toml is a standalone package missing [lints] matching root [workspace.lints.*]"
        ));
    };

    if is_workspace_true_lints(lints_table) {
        let (ws_dir, ws_lints) = if let Some(ref target_ws) = explicit_ws {
            if target_ws.is_empty() {
                return Err(format!(
                    "{pkg_dir}/Cargo.toml sets package.workspace to repo root but is not listed in root [workspace].members"
                ));
            }
            let Some(ws_doc) = parsed_docs.get(target_ws) else {
                return Err(format!(
                    "{pkg_dir}/Cargo.toml sets package.workspace to missing manifest {target_ws}/Cargo.toml"
                ));
            };
            let Some(ws_table) = ws_doc.get("workspace").and_then(TomlValue::as_table) else {
                return Err(format!(
                    "{pkg_dir}/Cargo.toml sets package.workspace to {target_ws}/Cargo.toml which has no [workspace] table"
                ));
            };
            (
                target_ws.clone(),
                ws_table.get("lints").and_then(TomlValue::as_table),
            )
        } else {
            let Some(found) = find_enclosing_subworkspace_lints(pkg_dir, parsed_docs) else {
                return Err(format!(
                    "{pkg_dir}/Cargo.toml uses `[lints] workspace = true` without being in root [workspace].members or an enclosing sub-workspace"
                ));
            };
            found
        };
        let Some(ws_lints_table) = ws_lints else {
            return Err(format!(
                "{pkg_dir}/Cargo.toml inherits from {ws_dir}/Cargo.toml which is missing [workspace.lints]"
            ));
        };
        let source =
            format!("{ws_dir}/Cargo.toml [workspace.lints] (inherited by {pkg_dir}/Cargo.toml)");
        let canonical = canonicalize_lints(ws_lints_table, &source)?;
        return compare_lint_tables(pkg_dir, &canonical, expected_lints, &source);
    }

    let source = format!("{pkg_dir}/Cargo.toml");
    let canonical = canonicalize_lints(lints_table, &source)?;
    compare_lint_tables(pkg_dir, &canonical, expected_lints, &source)
}

pub fn check_repo(repo_root: &Path, deferred: &[&str], in_ci: bool) -> ScanResult {
    let mut result = ScanResult::default();
    let root_manifest = repo_root.join("Cargo.toml");
    result.watched_paths.push(root_manifest.clone());

    let root_text = match fs::read_to_string(&root_manifest) {
        Ok(text) => text,
        Err(e) => {
            result
                .errors
                .push(format!("read {}: {e}", root_manifest.display()));
            return result;
        }
    };
    let root_doc = match parse_toml(&root_text) {
        Ok(doc) => doc,
        Err(e) => {
            result.errors.push(format!("Cargo.toml: {e}"));
            return result;
        }
    };
    let Some(workspace_table) = root_doc.get("workspace").and_then(TomlValue::as_table) else {
        result
            .errors
            .push("root Cargo.toml has no [workspace] table".to_string());
        return result;
    };
    let mut members: BTreeSet<String> = workspace_table
        .get("members")
        .and_then(TomlValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(normalize_member_dir))
                .collect()
        })
        .unwrap_or_default();
    let root_is_package = is_package_manifest(&root_doc);
    if root_is_package {
        members.insert(String::new());
    }

    let Some(root_lints_table) = workspace_table.get("lints").and_then(TomlValue::as_table) else {
        result
            .errors
            .push("root Cargo.toml has no [workspace.lints] table".to_string());
        return result;
    };
    let expected_lints = match canonicalize_lints(root_lints_table, "Cargo.toml [workspace.lints]")
    {
        Ok(lints) if !lints.is_empty() => lints,
        Ok(_) => {
            result
                .errors
                .push("root Cargo.toml has empty [workspace.lints] table".to_string());
            return result;
        }
        Err(err) => {
            result.errors.push(err);
            return result;
        }
    };

    let mut manifests = Vec::new();
    if let Err(err) = walk_manifests(
        repo_root,
        repo_root,
        in_ci,
        &mut result.watched_paths,
        &mut manifests,
    ) {
        result.errors.push(err);
        return result;
    }

    let deferred_set: BTreeSet<&str> = deferred.iter().copied().collect();
    let discovered_dirs: BTreeSet<String> = manifests.iter().map(|(d, _)| d.clone()).collect();
    for member in &members {
        if member.is_empty() {
            if !root_is_package {
                result.errors.push(
                    "root Cargo.toml lists `.` in [workspace].members without declaring a root [package]"
                        .to_string(),
                );
            }
        } else if !discovered_dirs.contains(member) {
            result
                .errors
                .push(format!("workspace member {member}/Cargo.toml is missing"));
        }
    }

    let mut parsed_docs = BTreeMap::new();
    for (pkg_dir, path) in &manifests {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => {
                result.errors.push(format!("read {}: {e}", path.display()));
                continue;
            }
        };
        match parse_toml(&text) {
            Ok(doc) => {
                parsed_docs.insert(pkg_dir.clone(), doc);
            }
            Err(e) => {
                result.errors.push(format!("{pkg_dir}/Cargo.toml: {e}"));
            }
        }
    }

    if root_is_package {
        if let Err(err) = check_manifest(
            "",
            &root_doc,
            &parsed_docs,
            &members,
            &expected_lints,
            &deferred_set,
        ) {
            result.errors.push(err);
        }
    }

    for (pkg_dir, doc) in &parsed_docs {
        if let Err(err) = check_manifest(
            pkg_dir,
            doc,
            &parsed_docs,
            &members,
            &expected_lints,
            &deferred_set,
        ) {
            result.errors.push(err);
        }
    }
    result
}
