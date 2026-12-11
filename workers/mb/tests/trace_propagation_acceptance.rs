use nntune_logging::{fields_from_json, Level, LogRecord, Worker, TRACE_HEADER};

const TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";
const FIXTURE_MILLIS: u64 = 1_792_094_400_123;

#[test]
fn mb_lookup_completion_renders_the_mb_envelope() {
    let record = LogRecord::new(
        Worker::Mb,
        Level::Info,
        TRACE,
        "mb.lookup.completed",
        fields_from_json(
            serde_json::json!({"kind": "artist", "status_code": 200, "cache": "edge"}),
        )
        .unwrap(),
        FIXTURE_MILLIS,
    )
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&record.to_json_line()).unwrap();
    let object = parsed.as_object().unwrap();
    assert_eq!(
        object.len(),
        6,
        "mb records carry exactly the six shared fields"
    );
    assert_eq!(object["worker"], "mb");
    assert_eq!(object["trace_id"], TRACE);
    assert_eq!(object["event"], "mb.lookup.completed");
    assert_eq!(object["ts"], "2026-10-15T20:00:00.123Z");
}

#[test]
fn trace_echo_rides_the_same_header_name() {
    assert_eq!(TRACE_HEADER, "x-trace-id");
    let source = include_str!("../src/lib.rs");
    let production = source
        .split_once("#[cfg(test)]")
        .expect("test module must exist")
        .0;
    let echo = production
        .split_once("fn with_trace(")
        .expect("with_trace must exist")
        .1
        .split_once("\n    }\n")
        .expect("with_trace must close")
        .0;
    assert!(
        echo.contains(".append(nntune_logging::TRACE_HEADER, trace_id)"),
        "with_trace must echo the trace on the shared x-trace-id header"
    );
    let inbound = production
        .split_once("fn inbound_trace_id(")
        .expect("inbound_trace_id must exist")
        .1
        .split_once("\n    }\n")
        .expect("inbound_trace_id must close")
        .0;
    assert!(
        inbound.contains("resolve_trace_id(header.as_deref())"),
        "inbound_trace_id must resolve the inbound header value, not mint unconditionally"
    );
}

#[test]
fn edge_copies_and_search_logs_carry_nothing_from_one_request() {
    let source = include_str!("../src/lib.rs");
    let serve = source
        .split_once("async fn serve(")
        .expect("serve must exist")
        .1
        .split_once("\n    }\n")
        .expect("serve must close")
        .0;
    assert!(
        serve.contains("let edge_copy = render(&api)?;")
            && serve.matches("with_trace(").count() == 1,
        "a cached trace would replay one request's ID to later clients"
    );
    let kind_label = source
        .split_once("let kind_label =")
        .expect("kind_label must exist")
        .1
        .split_once("};")
        .expect("kind_label must close")
        .0;
    assert!(
        kind_label.contains("Kind::parse("),
        "the raw `type` query value never reaches a log line"
    );
}
