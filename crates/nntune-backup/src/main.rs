use std::ffi::OsStr;
use std::io::{BufReader, Write};

use nntune_backup::bundle;
use nntune_backup::drill::{self, DrillError};
use nntune_backup::verify::{self, Keyring};
use zeroize::Zeroizing;

const DEFAULT_FIXTURE_BYTES: usize = 3 * 65536 + 12345;
const MAX_FIXTURE_BYTES: usize = 16 * 1024 * 1024;
const KEK_PREFIX: &str = "BACKUP_DRILL_KEK_V";

fn usage() -> ! {
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "usage:");
    let _ = writeln!(
        stderr,
        "  backup-drill synthetic [--bytes N (max {MAX_FIXTURE_BYTES})] [--tool NAME]"
    );
    let _ = writeln!(
        stderr,
        "  backup-drill verify --rows <jsonl>   # KEKs via BACKUP_DRILL_KEK_V<version> (hex)"
    );
    std::process::exit(1);
}

fn keyring_from_env() -> Result<Keyring, &'static str> {
    let mut keys: std::collections::BTreeMap<u32, [u8; 32]> = std::collections::BTreeMap::new();
    for (name, value) in std::env::vars_os() {
        if !name.as_encoded_bytes().starts_with(KEK_PREFIX.as_bytes()) {
            continue;
        }
        let Some(version) = name
            .to_str()
            .and_then(|n| n[KEK_PREFIX.len()..].parse().ok())
        else {
            return clear_and_fail(&mut keys, "invalid KEK version");
        };
        if keys.contains_key(&version) {
            return clear_and_fail(&mut keys, "duplicate KEK version");
        }
        let Ok(value) = value.into_string().map(Zeroizing::new) else {
            return clear_and_fail(&mut keys, "invalid KEK value");
        };
        let value = value.trim();
        if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
            return clear_and_fail(&mut keys, "invalid KEK value");
        }
        let raw = Zeroizing::new(verify::decode_hex(value).expect("validated hex"));
        let mut arr = Zeroizing::new([0u8; 32]);
        arr.copy_from_slice(&raw);
        keys.insert(version, *arr);
    }
    if keys.is_empty() {
        return Err("no BACKUP_DRILL_KEK_V<version> in environment");
    }
    Ok(Keyring::new(keys))
}

fn clear_and_fail(
    keys: &mut std::collections::BTreeMap<u32, [u8; 32]>,
    msg: &'static str,
) -> Result<Keyring, &'static str> {
    use zeroize::Zeroize;
    for k in keys.values_mut() {
        k.zeroize();
    }
    Err(msg)
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    match args.next().as_deref().and_then(OsStr::to_str) {
        Some("synthetic") => {
            let mut bytes = None;
            let mut tool = None;
            while let Some(a) = args.next() {
                let value = args
                    .next()
                    .and_then(|v| v.into_string().ok())
                    .unwrap_or_else(|| usage());
                match a.to_str() {
                    Some("--bytes") if bytes.is_none() => {
                        bytes = Some(value.parse().unwrap_or_else(|_| usage()));
                    }
                    Some("--tool")
                        if tool.is_none() && !value.is_empty() && !value.starts_with("--") =>
                    {
                        tool = Some(value);
                    }
                    _ => usage(),
                }
            }
            let bytes = bytes.unwrap_or(DEFAULT_FIXTURE_BYTES);
            if bytes > MAX_FIXTURE_BYTES {
                usage();
            }
            let tool = tool.as_deref().unwrap_or("backup-drill");
            let plaintext: Vec<u8> = (0..bytes).map(|i| (i % 251) as u8).collect();
            match drill::run_synthetic_drill(&plaintext, tool) {
                Ok((ev, bundle_dir, _)) => {
                    let write_result = serde_json::to_string_pretty(&ev)
                        .map_err(std::io::Error::other)
                        .and_then(|json| write_stdout_line(&json));
                    if let Some(base) = bundle_dir.parent() {
                        let _ = std::fs::remove_dir_all(base);
                    }
                    if let Err(e) = write_result {
                        let _ = writeln!(std::io::stderr().lock(), "error: {e}");
                        std::process::exit(1);
                    }
                    if !ev.hash_match {
                        std::process::exit(2);
                    }
                }
                Err(DrillError::Bundle(bundle::BundleError::Io(_))) => {
                    let _ = writeln!(std::io::stderr().lock(), "error: io failure");
                    std::process::exit(1);
                }
                Err(e) => {
                    let _ = writeln!(std::io::stderr().lock(), "error: {e}");
                    std::process::exit(2);
                }
            }
        }
        Some("verify") => {
            if args.next().as_deref() != Some(OsStr::new("--rows")) {
                usage();
            }
            let rows = args.next().unwrap_or_else(|| usage());
            if args.next().is_some() {
                usage();
            }
            if !std::fs::symlink_metadata(&rows).is_ok_and(|m| m.is_file()) {
                rows_read_failure();
            }
            let file = std::fs::File::open(rows).unwrap_or_else(|_| rows_read_failure());
            let keyring = keyring_from_env().unwrap_or_else(|e| {
                let _ = writeln!(std::io::stderr().lock(), "error: {e}");
                std::process::exit(1);
            });
            let rep = verify::verify_reader(BufReader::new(file), &keyring, "backup-drill");
            drop(keyring);
            let rep = rep.unwrap_or_else(|_| rows_read_failure());
            let write_result = serde_json::to_string_pretty(&rep)
                .map_err(std::io::Error::other)
                .and_then(|json| write_stdout_line(&json));
            if let Err(e) = write_result {
                let _ = writeln!(std::io::stderr().lock(), "error: {e}");
                std::process::exit(1);
            }
            if rep.failed > 0 || rep.rows == 0 {
                std::process::exit(2);
            }
        }
        _ => usage(),
    }
}

fn write_stdout_line(line: &str) -> std::io::Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}")?;
    out.flush()
}

fn rows_read_failure() -> ! {
    let _ = writeln!(
        std::io::stderr().lock(),
        "error: invalid or unreadable rows export"
    );
    std::process::exit(1);
}
