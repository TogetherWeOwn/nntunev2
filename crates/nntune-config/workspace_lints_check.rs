use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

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

fn strip_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' => return &line[..idx],
            _ => {}
        }
    }
    line
}

fn normalize_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for ch in raw.trim().chars() {
        if escaped {
            out.push(ch);
            escaped = false;
            continue;
        }
        if in_double {
            out.push(ch);
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            out.push(ch);
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => {
                in_double = true;
                out.push(ch);
            }
            '\'' => {
                in_single = true;
                out.push(ch);
            }
            c if c.is_whitespace() => {}
            c => out.push(c),
        }
    }
    out
}

fn parse_sections(text: &str) -> BTreeMap<String, BTreeMap<String, String>> {
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut current = String::new();
    let mut pending_key: Option<String> = None;
    let mut pending_val = String::new();
    let mut bracket_depth: i32 = 0;

    let flush = |sections: &mut BTreeMap<String, BTreeMap<String, String>>,
                 current: &str,
                 key: &mut Option<String>,
                 val: &mut String| {
        if let Some(k) = key.take() {
            sections
                .entry(current.to_string())
                .or_default()
                .insert(k, val.trim().to_string());
            val.clear();
        }
    };

    for raw_line in text.lines() {
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if pending_key.is_some() {
            pending_val.push(' ');
            pending_val.push_str(line);
            bracket_depth += bracket_delta(line);
            if bracket_depth <= 0 {
                bracket_depth = 0;
                flush(&mut sections, &current, &mut pending_key, &mut pending_val);
            }
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && !line.starts_with("[[") {
            current = line[1..line.len() - 1].trim().to_string();
            sections.entry(current.clone()).or_default();
            continue;
        }
        if line.starts_with("[[") && line.ends_with("]]") {
            current = line.to_string();
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim().to_string();
            let val = v.trim().to_string();
            let delta = bracket_delta(&val);
            if delta > 0 {
                pending_key = Some(key);
                pending_val = val;
                bracket_depth = delta;
            } else {
                sections
                    .entry(current.clone())
                    .or_default()
                    .insert(key, val);
            }
        }
    }
    flush(&mut sections, &current, &mut pending_key, &mut pending_val);
    sections
}

fn bracket_delta(s: &str) -> i32 {
    let mut depth = 0;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            _ => {}
        }
    }
    depth
}

fn parse_string_array(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_str = false;
    let mut cur = String::new();
    let mut escaped = false;
    for ch in raw.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if in_str {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                out.push(std::mem::take(&mut cur));
                in_str = false;
            } else {
                cur.push(ch);
            }
        } else if ch == '"' {
            in_str = true;
        }
    }
    out
}

fn is_skipped(rel: &str, name: &str) -> bool {
    SKIP_DIRS.contains(&name)
        || rel == ".github/fixtures"
        || rel.starts_with(".github/fixtures/")
        || rel == "apps/web/build"
        || rel.starts_with("apps/web/build/")
}

fn walk_manifests(
    repo_root: &Path,
    dir: &Path,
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
            if !is_skipped(&rel, &name) {
                walk_manifests(repo_root, &path, watched, manifests)?;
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

fn check_manifest(
    pkg_dir: &str,
    manifest_path: &Path,
    members: &BTreeSet<String>,
    expected_lints: &BTreeMap<String, BTreeMap<String, String>>,
    deferred: &BTreeSet<&str>,
) -> Result<(), String> {
    let text = fs::read_to_string(manifest_path)
        .map_err(|e| format!("read {}: {e}", manifest_path.display()))?;
    let sections = parse_sections(&text);
    let is_package = sections.contains_key("package")
        || sections
            .get("")
            .is_some_and(|root| root.keys().any(|k| k.starts_with("package.")));
    if !is_package {
        return Ok(());
    }
    let has_any_lints = sections
        .keys()
        .any(|k| k == "lints" || k.starts_with("lints."));
    if deferred.contains(pkg_dir) && !has_any_lints {
        return Ok(());
    }
    if members.contains(pkg_dir) {
        let ok = sections.get("lints").is_some_and(|t| {
            t.len() == 1 && t.get("workspace").map(String::as_str) == Some("true")
        }) && !sections.keys().any(|k| k.starts_with("lints."));
        if !ok {
            return Err(format!(
                "{pkg_dir}/Cargo.toml is a workspace member without `[lints] workspace = true`"
            ));
        }
        return Ok(());
    }

    let expected_sections: BTreeSet<String> = expected_lints
        .keys()
        .map(|suffix| format!("lints.{suffix}"))
        .collect();
    for section in sections.keys() {
        if (section == "lints" || section.starts_with("lints."))
            && !expected_sections.contains(section)
        {
            return Err(format!(
                "{pkg_dir}/Cargo.toml defines unexpected lint table [{section}] not in root [workspace.lints.*]"
            ));
        }
    }

    for (suffix, expected_table) in expected_lints {
        let section_name = format!("lints.{suffix}");
        let Some(actual_table) = sections.get(&section_name) else {
            return Err(format!(
                "{pkg_dir}/Cargo.toml is a standalone package missing [{section_name}] matching root [workspace.lints.{suffix}]"
            ));
        };
        for (lint, expected_val) in expected_table {
            let actual_val = actual_table.get(lint).map(|v| normalize_value(v));
            if actual_val.as_deref() != Some(expected_val.as_str()) {
                return Err(format!(
                    "{pkg_dir}/Cargo.toml [{section_name}] lint `{lint}` is {:?}, expected `{expected_val}` from root [workspace.lints.{suffix}]",
                    actual_val
                ));
            }
        }
        for lint in actual_table.keys() {
            if !expected_table.contains_key(lint) {
                return Err(format!(
                    "{pkg_dir}/Cargo.toml [{section_name}] defines extra lint `{lint}` not in root [workspace.lints.{suffix}]"
                ));
            }
        }
    }
    Ok(())
}

pub fn check_repo(repo_root: &Path, deferred: &[&str]) -> ScanResult {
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
    let root_sections = parse_sections(&root_text);
    let members: BTreeSet<String> = root_sections
        .get("workspace")
        .and_then(|w| w.get("members"))
        .map(|raw| parse_string_array(raw).into_iter().collect())
        .unwrap_or_default();

    let mut expected_lints: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (section, table) in &root_sections {
        if let Some(suffix) = section.strip_prefix("workspace.lints.") {
            let normalized = table
                .iter()
                .map(|(k, v)| (k.clone(), normalize_value(v)))
                .collect();
            expected_lints.insert(suffix.to_string(), normalized);
        }
    }
    if expected_lints.is_empty() {
        result
            .errors
            .push("root Cargo.toml has no [workspace.lints.*] tables".to_string());
        return result;
    }

    let mut manifests = Vec::new();
    if let Err(err) = walk_manifests(
        repo_root,
        repo_root,
        &mut result.watched_paths,
        &mut manifests,
    ) {
        result.errors.push(err);
        return result;
    }

    let deferred_set: BTreeSet<&str> = deferred.iter().copied().collect();
    let discovered_dirs: BTreeSet<String> = manifests.iter().map(|(d, _)| d.clone()).collect();
    for member in &members {
        if !discovered_dirs.contains(member) {
            result
                .errors
                .push(format!("workspace member {member}/Cargo.toml is missing"));
        }
    }

    for (pkg_dir, path) in manifests {
        if let Err(err) = check_manifest(&pkg_dir, &path, &members, &expected_lints, &deferred_set)
        {
            result.errors.push(err);
        }
    }
    result
}
