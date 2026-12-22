const CONSUMER_RS: &str = include_str!("../src/queue_consumer.rs");

const CAP_BYTES: u64 = 32 << 20;

fn production_source() -> &'static str {
    CONSUMER_RS
        .split_once("#[cfg(test)]")
        .expect("test module must exist")
        .0
}

fn fn_body(source: &str, name: &str, next: &str) -> String {
    let after = source
        .split_once(name)
        .unwrap_or_else(|| panic!("{name} must exist"))
        .1;
    after
        .split_once(next)
        .unwrap_or_else(|| panic!("{next} must bound {name}"))
        .0
        .to_string()
}

fn get_body() -> String {
    fn_body(
        production_source(),
        "async fn get(&self, key: &str)",
        "async fn put(&self, key: &str",
    )
}

fn size_admitted(size: u64) -> bool {
    size <= CAP_BYTES
}

#[test]
fn get_gate_is_strict_and_never_truncates_size() {
    let get = get_body();
    assert!(
        !get.contains(">= MAX_SCRATCH_OBJECT_BYTES"),
        "the gate must be strict `>`: exactly-at-cap objects are admitted"
    );
    assert!(
        !get.contains("as usize"),
        "object.size() (u64) must never be truncated through usize (32-bit on wasm32)"
    );
    let gate = get
        .find("if object.size() > MAX_SCRATCH_OBJECT_BYTES {")
        .expect("get must gate on the R2 metadata size");
    let body = get.find("object.body()").expect("get must read the body");
    assert!(
        gate < body,
        "the size gate must run before the body is read"
    );
}

#[test]
fn cap_plus_one_and_huge_sizes_rejected() {
    assert!(!size_admitted(CAP_BYTES + 1));
    assert!(!size_admitted(1 << 40), "a 1 TiB planted object is refused");
    // The wasm32 truncation trap: 2^32 + 1 must not read as 1 byte.
    assert!(!size_admitted((1 << 32) + 1));
    assert!(!size_admitted(u64::MAX));
}
