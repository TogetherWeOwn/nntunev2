const RUNTIME_RS: &str = include_str!("../src/runtime.rs");

const PINNED_DIAL: &str = "WorkerTransport::connect_pinned(&config)";
const UNPINNED_DIAL: &str = "WorkerTransport::connect(&config)";
const CLIENT_CONNECT: &str = "NntpClient::connect(transport, &config)";

fn runtime_code() -> String {
    RUNTIME_RS
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn fn_slice<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let fn_start = source
        .find(start)
        .unwrap_or_else(|| panic!("runtime.rs must define {start}"));
    let rest = &source[fn_start..];
    let fn_end = rest
        .find(end)
        .unwrap_or_else(|| panic!("runtime.rs must define {end} after {start}"));
    &rest[..fn_end]
}

fn assert_dial_site_wires_through_pinned(source: &str, site: &str, start: &str, end: &str) {
    let body = fn_slice(source, start, end);
    assert_eq!(
        body.matches(PINNED_DIAL).count(),
        1,
        "runtime.rs {site} dial site must dial exactly once through {PINNED_DIAL}"
    );
    assert!(
        !body.contains(UNPINNED_DIAL),
        "runtime.rs {site} dial site must not use the unpinned {UNPINNED_DIAL}"
    );
    let pinned_pos = body
        .find(PINNED_DIAL)
        .unwrap_or_else(|| panic!("runtime.rs {site} dial site must call {PINNED_DIAL}"));
    let client_pos = body.find(CLIENT_CONNECT).unwrap_or_else(|| {
        panic!("runtime.rs {site} dial site must hand its transport to {CLIENT_CONNECT}")
    });
    assert!(
        pinned_pos < client_pos,
        "runtime.rs {site} dial site must dial through connect_pinned before NntpClient::connect"
    );
}

#[test]
fn probe_dial_wires_through_connect_pinned() {
    assert_dial_site_wires_through_pinned(
        &runtime_code(),
        "probe",
        "async fn probe",
        "async fn body",
    );
}

#[test]
fn body_dial_wires_through_connect_pinned() {
    assert_dial_site_wires_through_pinned(
        &runtime_code(),
        "body",
        "async fn body",
        "async fn provider",
    );
}
