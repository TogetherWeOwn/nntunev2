use std::collections::BTreeMap;

#[path = "../src/api_error.rs"]
mod mb_error;

const DOCS: &str = include_str!("../../../docs/api-errors.md");
const API_SRC: &str = include_str!("../../api/src/api_error.rs");
const INGEST_SRC: &str = include_str!("../../ingest/src/api_error.rs");
const MB_SRC: &str = include_str!("../src/api_error.rs");
const STREAM_SRC: &str = include_str!("../../stream/src/api_error.rs");

const KNOWN_WORKERS: [&str; 4] = ["api", "ingest", "mb", "stream"];

#[derive(Debug, Clone, PartialEq, Eq)]
struct DocRow {
    code: String,
    status: u16,
    retryable: bool,
    owners: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Declaration {
    worker: &'static str,
    code: String,
    status: u16,
    retryable: bool,
}

fn parse_docs_table(doc: &str) -> Vec<DocRow> {
    let mut rows = Vec::new();
    for line in doc.lines().filter(|l| l.starts_with("| `")) {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        assert!(cells.len() >= 6, "registry row keeps 6+ cells: {line}");
        let code = cells[1].trim_matches('`').to_string();
        let status: u16 = cells[2]
            .parse()
            .unwrap_or_else(|_| panic!("registry status parses for {code}"));
        let retryable: bool = cells[3]
            .parse()
            .unwrap_or_else(|_| panic!("registry retryable parses for {code}"));
        let owners: Vec<String> = cells[4].split(',').map(|o| o.trim().to_string()).collect();
        rows.push(DocRow {
            code,
            status,
            retryable,
            owners,
        });
    }
    rows
}

fn parse_registry(src: &str, worker: &'static str) -> Vec<Declaration> {
    let start = src
        .find("pub const REGISTRY")
        .unwrap_or_else(|| panic!("{worker} api_error.rs declares REGISTRY"));
    let block = &src[start..];
    let end = block
        .find("];")
        .unwrap_or_else(|| panic!("{worker} REGISTRY slice terminates"));
    let block = &block[..end];
    let mut entries = Vec::new();
    let mut rest = block;
    while let Some(at) = rest.find("code:") {
        let after = &rest[at + "code:".len()..];
        let open = after
            .find('"')
            .unwrap_or_else(|| panic!("{worker} registry code opens quote"));
        let close = after[open + 1..]
            .find('"')
            .unwrap_or_else(|| panic!("{worker} registry code closes quote"))
            + open
            + 1;
        let code = after[open + 1..close].to_string();
        let tail = &after[close + 1..];
        let status_at = tail
            .find("status:")
            .unwrap_or_else(|| panic!("{worker} registry status for {code}"));
        let digits: String = tail[status_at + "status:".len()..]
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let status: u16 = digits
            .parse()
            .unwrap_or_else(|_| panic!("{worker} registry status parses for {code}"));
        let retry_at = tail
            .find("retryable:")
            .unwrap_or_else(|| panic!("{worker} registry retryable for {code}"));
        let value = tail[retry_at + "retryable:".len()..].trim_start();
        let retryable = if value.starts_with("true") {
            true
        } else if value.starts_with("false") {
            false
        } else {
            panic!("{worker} registry retryable parses for {code}");
        };
        entries.push(Declaration {
            worker,
            code,
            status,
            retryable,
        });
        rest = &value[4..];
    }
    entries
}

fn check_consistency(rows: &[DocRow], decls: &[Declaration]) -> Vec<String> {
    let mut errors = Vec::new();
    for row in rows {
        for owner in &row.owners {
            if !KNOWN_WORKERS.contains(&owner.as_str()) {
                errors.push(format!(
                    "code {:?}: docs names unknown owning worker {:?}; registries exist only for api, ingest, mb, stream (repair has none)",
                    row.code, owner
                ));
            }
        }
    }
    for row in rows {
        let declarers: Vec<&Declaration> = decls.iter().filter(|d| d.code == row.code).collect();
        let mut declaring_workers: Vec<&str> = declarers.iter().map(|d| d.worker).collect();
        declaring_workers.sort_unstable();
        declaring_workers.dedup();
        let mut owners: Vec<&str> = row.owners.iter().map(String::as_str).collect();
        owners.sort_unstable();
        if declaring_workers != owners {
            errors.push(format!(
                "code {:?}: docs owning workers {:?} != declaring workers {:?}",
                row.code, owners, declaring_workers
            ));
        }
        for d in &declarers {
            if d.status != row.status || d.retryable != row.retryable {
                errors.push(format!(
                    "code {:?}: worker {:?} declares status={} retryable={} but docs/api-errors.md pins status={} retryable={}",
                    row.code, d.worker, d.status, d.retryable, row.status, row.retryable
                ));
            }
        }
    }
    let mut by_code: BTreeMap<&str, Vec<&Declaration>> = BTreeMap::new();
    for d in decls {
        by_code.entry(d.code.as_str()).or_default().push(d);
    }
    for (code, group) in &by_code {
        let mut seen: Vec<(u16, bool)> = Vec::new();
        for d in group {
            let flags = (d.status, d.retryable);
            if !seen.contains(&flags) {
                seen.push(flags);
            }
        }
        if seen.len() > 1 {
            let detail: Vec<String> = group
                .iter()
                .map(|d| {
                    format!(
                        "worker {:?} declares status={} retryable={}",
                        d.worker, d.status, d.retryable
                    )
                })
                .collect();
            errors.push(format!(
                "code {code:?}: conflicting duplicate declarations: {}",
                detail.join("; ")
            ));
        }
    }
    for d in decls {
        if !rows.iter().any(|r| r.code == d.code) {
            errors.push(format!(
                "code {:?}: declared by worker {:?} but missing from docs/api-errors.md registry",
                d.code, d.worker
            ));
        }
    }
    errors
}

fn live_tables() -> (Vec<DocRow>, Vec<Declaration>) {
    let rows = parse_docs_table(DOCS);
    let mut decls = Vec::new();
    for (worker, src) in [
        ("api", API_SRC),
        ("ingest", INGEST_SRC),
        ("mb", MB_SRC),
        ("stream", STREAM_SRC),
    ] {
        decls.extend(parse_registry(src, worker));
    }
    (rows, decls)
}

fn doc_row(code: &str, status: u16, retryable: bool, owners: &[&str]) -> DocRow {
    DocRow {
        code: code.to_string(),
        status,
        retryable,
        owners: owners.iter().map(|o| o.to_string()).collect(),
    }
}

fn decl(worker: &'static str, code: &str, status: u16, retryable: bool) -> Declaration {
    Declaration {
        worker,
        code: code.to_string(),
        status,
        retryable,
    }
}

#[test]
fn docs_registry_matches_all_worker_registries() {
    let (rows, decls) = live_tables();
    assert_eq!(rows.len(), 27, "docs registry row count");
    for (worker, expected) in [("api", 21), ("ingest", 10), ("mb", 5), ("stream", 14)] {
        let count = decls.iter().filter(|d| d.worker == worker).count();
        assert_eq!(count, expected, "{worker} REGISTRY entry count");
    }
    let errors = check_consistency(&rows, &decls);
    assert!(
        errors.is_empty(),
        "cross-worker api-errors drift:\n{}",
        errors.join("\n")
    );
}

#[test]
fn mb_wire_mapping_redacts_server_and_foreign_errors() {
    const DETAIL: &str = "synthetic detail with \"quotes\", \\ and a newline\n";
    for row in parse_docs_table(DOCS) {
        let mapped = match row.code.as_str() {
            "invalid_request" => mb_error::ApiError::invalid_request(DETAIL),
            "not_found" => mb_error::ApiError::not_found(DETAIL),
            "service_unavailable" => mb_error::ApiError::service_unavailable(),
            _ => mb_error::ApiError::by_code(&row.code, DETAIL),
        };
        let (code, status, retryable, message) = if row.owners.iter().any(|owner| owner == "mb") {
            (
                row.code.as_str(),
                row.status,
                row.retryable,
                if row.status >= 500 {
                    "unexpected error"
                } else {
                    DETAIL
                },
            )
        } else {
            ("internal_error", 500, true, "unexpected error")
        };
        assert_eq!(mapped.status, status, "{}", row.code);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&mapped.body_json()).unwrap(),
            serde_json::json!({"code": code, "message": message, "retryable": retryable}),
            "{}",
            row.code
        );
    }
}

#[test]
fn conflicting_duplicate_status_fails_naming_both_workers() {
    let rows = vec![doc_row(
        "plan_limit_exceeded",
        402,
        false,
        &["api", "stream"],
    )];
    let decls = vec![
        decl("api", "plan_limit_exceeded", 402, false),
        decl("stream", "plan_limit_exceeded", 429, false),
    ];
    let errors = check_consistency(&rows, &decls);
    assert!(!errors.is_empty(), "conflicting duplicate status must fail");
    assert!(
        errors
            .iter()
            .any(|e| e.contains("conflicting duplicate declarations")
                && e.contains("worker \"api\"")
                && e.contains("worker \"stream\"")),
        "conflict must name both modules, got: {}",
        errors.join("\n")
    );
}

#[test]
fn conflicting_duplicate_retryable_fails_naming_both_workers() {
    let rows = vec![doc_row("rate_limited", 429, true, &["api", "stream"])];
    let decls = vec![
        decl("api", "rate_limited", 429, true),
        decl("stream", "rate_limited", 429, false),
    ];
    let errors = check_consistency(&rows, &decls);
    assert!(
        !errors.is_empty(),
        "conflicting duplicate retryable must fail"
    );
    assert!(
        errors
            .iter()
            .any(|e| e.contains("conflicting duplicate declarations")
                && e.contains("worker \"api\"")
                && e.contains("worker \"stream\"")),
        "conflict must name both modules, got: {}",
        errors.join("\n")
    );
}

#[test]
fn docs_owner_set_must_match_declarers_exactly() {
    let rows = vec![doc_row("conflict", 409, false, &["api"])];
    let decls = vec![
        decl("api", "conflict", 409, false),
        decl("ingest", "conflict", 409, false),
    ];
    let errors = check_consistency(&rows, &decls);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("conflict") && e.contains("api") && e.contains("ingest")),
        "owner mismatch must name the code and both sides, got: {}",
        errors.join("\n")
    );
}

#[test]
fn declared_code_missing_from_docs_fails() {
    let rows = vec![doc_row("not_found", 404, false, &["mb"])];
    let decls = vec![
        decl("mb", "not_found", 404, false),
        decl("mb", "stale_code", 400, false),
    ];
    let errors = check_consistency(&rows, &decls);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("stale_code") && e.contains("mb")),
        "undocumented declaration must name code and worker, got: {}",
        errors.join("\n")
    );
}

#[test]
fn docs_row_with_no_declarer_fails() {
    let rows = vec![
        doc_row("not_found", 404, false, &["mb"]),
        doc_row("orphan_code", 400, false, &["mb"]),
    ];
    let decls = vec![decl("mb", "not_found", 404, false)];
    let errors = check_consistency(&rows, &decls);
    assert!(
        errors.iter().any(|e| e.contains("orphan_code")),
        "docs row with no declarer must fail, got: {}",
        errors.join("\n")
    );
}
