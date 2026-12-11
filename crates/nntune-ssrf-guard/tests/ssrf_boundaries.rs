use std::net::{IpAddr, Ipv4Addr};

use nntune_ssrf_guard::{ip_is_forbidden, v4_is_forbidden};

#[test]
fn ipv4_special_use_ranges_are_inclusive() {
    for (first, last) in [
        ([0, 0, 0, 0], [0, 255, 255, 255]),
        ([10, 0, 0, 0], [10, 255, 255, 255]),
        ([100, 64, 0, 0], [100, 127, 255, 255]),
        ([127, 0, 0, 0], [127, 255, 255, 255]),
        ([169, 254, 0, 0], [169, 254, 255, 255]),
        ([172, 16, 0, 0], [172, 31, 255, 255]),
        ([192, 0, 0, 0], [192, 0, 0, 255]),
        ([192, 88, 99, 0], [192, 88, 99, 255]),
        ([192, 168, 0, 0], [192, 168, 255, 255]),
        ([198, 18, 0, 0], [198, 19, 255, 255]),
        ([224, 0, 0, 0], [239, 255, 255, 255]),
        ([240, 0, 0, 0], [255, 255, 255, 255]),
    ] {
        for octets in [first, last] {
            let ip = Ipv4Addr::from(octets);
            assert!(ip_is_forbidden(&IpAddr::V4(ip)), "{ip}");
            assert!(v4_is_forbidden(&octets), "{ip}");
        }
    }
    for octets in [
        [100, 63, 255, 255],
        [100, 128, 0, 0],
        [169, 253, 255, 255],
        [169, 255, 0, 0],
        [172, 15, 255, 255],
        [172, 32, 0, 0],
        [192, 88, 98, 255],
        [192, 88, 100, 0],
        [223, 255, 255, 255],
    ] {
        let ip = Ipv4Addr::from(octets);
        assert!(!ip_is_forbidden(&IpAddr::V4(ip)), "{ip}");
    }
}

#[test]
fn ipv6_nonpublic_and_transition_addresses_stay_blocked() {
    let mapped = Ipv4Addr::new(10, 0, 0, 1).to_ipv6_mapped();
    assert!(ip_is_forbidden(&IpAddr::V6(mapped)));
    for raw in [
        "::",
        "::1",
        "::ffff:8.8.8.8",
        "::ffff:0:808:808",
        "::8.8.8.8",
        "64:ff9b:1::808:808",
        "2002:808:808::1",
        "3fff:fff:ffff:ffff:ffff:ffff:ffff:ffff",
        "fc00::",
        "fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        "fe80::",
        "febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        "fec0::1",
        "ff02::1",
    ] {
        assert!(ip_is_forbidden(&raw.parse().unwrap()), "{raw}");
    }
    assert!(!ip_is_forbidden(&"2001:4860:4860::8888".parse().unwrap()));
}

#[test]
fn the_forbidden_predicate_has_one_owner() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut dirs: Vec<_> = ["workers", "crates"]
        .iter()
        .flat_map(|top| std::fs::read_dir(repo.join(top)).unwrap())
        .map(|entry| entry.unwrap().path().join("src"))
        .collect();
    let mut owners = Vec::new();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.map(Result::unwrap) {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                let text = std::fs::read_to_string(&path).unwrap();
                if text.contains("fn ip_is_forbidden(") || text.contains("fn v4_is_forbidden(") {
                    owners.push(path);
                }
            }
        }
    }
    assert_eq!(owners, [repo.join("crates/nntune-ssrf-guard/src/lib.rs")]);
}
