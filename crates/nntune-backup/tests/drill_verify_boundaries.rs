use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use nntune_backup::{
    bundle::BundleError,
    drill::{self, DrillError, DrillEvidence, MIN_FIXTURE_BYTES},
    envelope::{seal_media_key, ENVELOPE_VERSION_V2},
    verify::VerifyReport,
};
use nntune_core::original_source::MAX_CIPHERTEXT_BYTES;

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("backup-{}-{label}", std::process::id()));
        fs::create_dir(&path).expect("create scratch dir");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn restore_requires_fresh_separate_destination() {
    let scratch = Scratch::new("restore");
    let source = scratch.0.join("backup");
    let (_, keyring) =
        drill::backup_fixture(&source, &vec![1; MIN_FIXTURE_BYTES as usize], "test").unwrap();
    let existing = scratch.0.join("existing");
    fs::create_dir(&existing).unwrap();
    let nested = source.join("nested");
    assert!(drill::restore_and_decrypt(&source, &existing, &keyring, "test").is_err());
    let overlap = BundleError::Io("restore directory overlaps backup".into());
    let result = drill::restore_and_decrypt(&source, &nested, &keyring, "test");
    assert_eq!(result, Err(DrillError::Bundle(overlap)));
    assert!(!nested.exists());
    assert_eq!(fs::read_dir(existing).unwrap().count(), 0);
    let restored = scratch.0.join("fresh");
    assert!(drill::restore_and_decrypt(&source, &restored, &keyring, "test").is_ok());
}

#[test]
fn cli_verify_refuses_oversized_invalid_or_symlinked_exports() {
    let scratch = Scratch::new("invalid-rows");
    let rows = scratch.0.join("rows.jsonl");
    let file = fs::File::create(&rows).unwrap();
    file.set_len(2 * MAX_CIPHERTEXT_BYTES as u64 + 16 * 1024 + 1)
        .unwrap();
    let error = b"error: invalid or unreadable rows export";
    assert_denied(verify_cli(&rows).output().unwrap(), error);
    fs::write(&rows, b"{}\n\xff").unwrap();
    assert_denied(verify_cli(&rows).output().unwrap(), error);
    #[cfg(unix)]
    {
        let link = scratch.0.join("link.jsonl");
        fs::write(&rows, b"{}\n").unwrap();
        std::os::unix::fs::symlink(&rows, &link).unwrap();
        assert_denied(verify_cli(&link).output().unwrap(), error);
    }
}

fn cli() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_backup-drill"));
    cmd.env_clear().env("BACKUP_DRILL_KEK_V7", "33".repeat(32));
    cmd
}

fn verify_cli(rows: &Path) -> Command {
    let mut cmd = cli();
    cmd.args(["verify", "--rows"]).arg(rows);
    cmd
}

fn assert_denied(output: Output, message: &[u8]) {
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.starts_with(message));
}

#[test]
fn cli_rejects_ambiguous_arguments_and_redacts_kek_errors() {
    for args in [
        &["synthetic", "--tool", "--bytes"][..],
        &["synthetic", "--bytes", "70001", "--bytes", "70002"],
        &["synthetic", "--bytes", "16777217"],
        &["verify", "--rows", "first", "--rows", "second"],
    ] {
        assert_denied(cli().args(args).output().unwrap(), b"usage:");
    }
    let scratch = Scratch::new("verify");
    let rows = scratch.0.join("rows.jsonl");
    fs::write(&rows, b" \n").unwrap();
    let mut verify = verify_cli(&rows);
    let output = verify.output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let report: VerifyReport = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!((report.rows, report.ok, report.failed), (1, 0, 1));

    let output = verify
        .env("BACKUP_DRILL_KEK_V07", "55".repeat(32))
        .output()
        .unwrap();
    assert_denied(output, b"error: duplicate KEK version\n");
    verify
        .env_remove("BACKUP_DRILL_KEK_V07")
        .env("BACKUP_DRILL_KEK_Vprivate", "fixture");
    let output = verify.output().unwrap();
    assert_denied(output, b"error: invalid KEK version\n");
}

fn hex_of(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn valid_verify_row_json() -> String {
    let env = seal_media_key(&[0x33; 32], 7, "u", "u:t", b"media-key").expect("seal");
    serde_json::json!({
        "user_id": "u",
        "row_key": "u:t",
        "envelope_version": ENVELOPE_VERSION_V2,
        "payload_format": 1,
        "kek_version": 7,
        "dek_wrapped_nonce_hex": hex_of(&env.dek_wrapped_nonce),
        "dek_wrapped_hex": hex_of(&env.dek_wrapped),
        "payload_nonce_hex": hex_of(&env.payload_nonce),
        "ciphertext_hex": hex_of(&env.ciphertext),
    })
    .to_string()
}

#[test]
fn cli_stdout_write_failure_exits_1_and_cleans_synthetic_temp_dir() {
    let dev_full = Path::new("/dev/full");
    if !dev_full.exists() {
        let _ = writeln!(
            std::io::stderr().lock(),
            "SKIP: /dev/full missing on this platform"
        );
        return;
    }
    let scratch = Scratch::new("stdout-devfull");
    let isolated_tmp = scratch.0.join("tmp");
    fs::create_dir(&isolated_tmp).expect("create isolated tmp");

    let ok_syn = cli()
        .env("TMPDIR", &isolated_tmp)
        .args(["synthetic", "--bytes", "70001"])
        .output()
        .expect("run synthetic normal");
    assert_eq!(ok_syn.status.code(), Some(0));
    let ev: DrillEvidence = serde_json::from_slice(&ok_syn.stdout).expect("parse drill evidence");
    assert!(ev.hash_match);
    assert_eq!(fs::read_dir(&isolated_tmp).expect("read tmp").count(), 0);

    let full_out = fs::OpenOptions::new()
        .write(true)
        .open(dev_full)
        .expect("open /dev/full");
    let fail_syn = cli()
        .env("TMPDIR", &isolated_tmp)
        .args(["synthetic", "--bytes", "70001"])
        .stdout(Stdio::from(full_out))
        .output()
        .expect("run synthetic to /dev/full");
    assert_eq!(fail_syn.status.code(), Some(1));
    assert!(!fail_syn.stderr.is_empty());
    assert_eq!(
        fs::read_dir(&isolated_tmp).expect("read tmp").count(),
        0,
        "synthetic drill temp dir must still be cleaned up on stdout I/O failure"
    );

    let valid_rows = scratch.0.join("valid.jsonl");
    fs::write(&valid_rows, format!("{}\n", valid_verify_row_json())).expect("write valid row");
    let ok_verify = verify_cli(&valid_rows).output().expect("run verify normal");
    assert_eq!(ok_verify.status.code(), Some(0));
    let rep: VerifyReport = serde_json::from_slice(&ok_verify.stdout).expect("parse verify report");
    assert_eq!((rep.rows, rep.ok, rep.failed), (1, 1, 0));

    let full_out = fs::OpenOptions::new()
        .write(true)
        .open(dev_full)
        .expect("open /dev/full");
    let fail_verify_ok = verify_cli(&valid_rows)
        .stdout(Stdio::from(full_out))
        .output()
        .expect("run verify valid to /dev/full");
    assert_eq!(fail_verify_ok.status.code(), Some(1));
    assert!(!fail_verify_ok.stderr.is_empty());

    let bad_rows = scratch.0.join("bad.jsonl");
    fs::write(&bad_rows, b" \n").expect("write bad row");
    let full_out = fs::OpenOptions::new()
        .write(true)
        .open(dev_full)
        .expect("open /dev/full");
    let fail_verify_bad = verify_cli(&bad_rows)
        .stdout(Stdio::from(full_out))
        .output()
        .expect("run verify bad to /dev/full");
    assert_eq!(fail_verify_bad.status.code(), Some(1));
    assert!(!fail_verify_bad.stderr.is_empty());
}
